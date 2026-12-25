//! Portal's networking: pairing, connections and online status.
//!
//! Two paired devices share one connection. The device with the smaller ID
//! always starts it, so both never call each other at once.

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey,
    endpoint::{Connection, RecvStream, SendStream, VarInt, presets},
};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{mpsc, oneshot},
    task::AbortHandle,
    time::{sleep, timeout},
};

use crate::{
    protocol::{
        MAX_TEXT, Message, PAIR_ALPN, PairRequest, PairResponse, SYNC_ALPN, clean_name, read_frame,
        write_frame,
    },
    ticket::PairingTicket,
    trust::{Peer, TrustStore},
};

/// How long a pairing link works.
pub const LINK_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How long the user has to approve a device.
const APPROVAL_TIME: Duration = Duration::from_secs(120);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

const CLOSE_DONE: VarInt = VarInt::from_u32(0);
const CLOSE_REFUSED: VarInt = VarInt::from_u32(1);

pub enum Network {
    /// Works across networks, using iroh's lookup service and relays.
    Internet,
    /// Uses only this address. For tests.
    Only(SocketAddr),
}

pub struct Config {
    pub key: SecretKey,
    pub name: String,
    /// The file that holds the device list.
    pub trust_db: PathBuf,
    pub network: Network,
}

pub enum Event {
    /// A device used the current pairing link. Reply `true` to trust it.
    PairRequest {
        id: EndpointId,
        name: String,
        reply: oneshot::Sender<bool>,
    },
    /// A device was added or removed, or went online or offline.
    PeersChanged,
    Clipboard {
        from: String,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerStatus {
    pub peer: Peer,
    pub online: bool,
}

#[derive(Clone)]
pub struct Node(Arc<Inner>);

struct Inner {
    endpoint: Endpoint,
    name: String,
    trust: TrustStore,
    events: mpsc::UnboundedSender<Event>,
    offer: Mutex<Option<Offer>>,
    sessions: Mutex<HashMap<EndpointId, Session>>,
    dialers: Mutex<HashMap<EndpointId, AbortHandle>>,
}

/// The pairing link that is currently valid.
struct Offer {
    secret: [u8; 16],
    expires: Instant,
}

/// A live connection to a paired device.
struct Session {
    conn: Connection,
    outbox: mpsc::Sender<Message>,
}

impl Node {
    pub async fn start(config: Config) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let builder = match config.network {
            Network::Internet => Endpoint::builder(presets::N0),
            Network::Only(addr) => Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr(addr)?,
        };
        let endpoint = builder
            .secret_key(config.key)
            .alpns(vec![PAIR_ALPN.to_vec(), SYNC_ALPN.to_vec()])
            .bind()
            .await
            .context("could not open a network connection")?;

        let (events, receiver) = mpsc::unbounded_channel();
        let node = Self(Arc::new(Inner {
            endpoint,
            name: clean_name(&config.name),
            trust: TrustStore::open(&config.trust_db)?,
            events,
            offer: Mutex::default(),
            sessions: Mutex::default(),
            dialers: Mutex::default(),
        }));
        tokio::spawn(node.clone().accept_loop());
        for peer in node.0.trust.all()? {
            node.keep_connected(peer.id);
        }
        Ok((node, receiver))
    }

    pub fn id(&self) -> EndpointId {
        self.0.endpoint.id()
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn peers(&self) -> Result<Vec<PeerStatus>> {
        let peers = self.0.trust.all()?;
        let sessions = lock(&self.0.sessions);
        Ok(peers
            .into_iter()
            .map(|peer| PeerStatus {
                online: sessions.contains_key(&peer.id),
                peer,
            })
            .collect())
    }

    /// Creates a pairing link. Any earlier link stops working.
    pub async fn create_link(&self) -> Result<String> {
        // Waiting for a relay makes the link work from other networks. Without
        // internet access, the link still works on this network.
        let _ = timeout(Duration::from_secs(5), self.0.endpoint.online()).await;
        let mut secret = [0; 16];
        getrandom::fill(&mut secret).map_err(|e| anyhow!("no secure random numbers: {e}"))?;
        *lock(&self.0.offer) = Some(Offer {
            secret,
            expires: Instant::now() + LINK_LIFETIME,
        });
        Ok(PairingTicket {
            addr: self.0.endpoint.addr(),
            secret,
        }
        .to_link())
    }

    pub fn cancel_link(&self) {
        *lock(&self.0.offer) = None;
    }

    /// Pairs with the device that made `link`. Returns that device's name once
    /// its user has approved.
    pub async fn pair(&self, link: &str) -> Result<String> {
        let ticket = PairingTicket::from_link(link)?;
        let id = ticket.addr.id;
        ensure!(id != self.id(), "this link was made on this device");

        let conn = timeout(
            NETWORK_TIMEOUT,
            self.0.endpoint.connect(ticket.addr.clone(), PAIR_ALPN),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .context("could not reach the other device. Check that Portal is open on it")?;

        let exchange = async {
            let (mut send, mut recv) = conn.open_bi().await?;
            let request = PairRequest {
                secret: ticket.secret,
                name: self.0.name.clone(),
                addr: self.0.endpoint.addr(),
            };
            write_frame(&mut send, &request).await?;
            read_frame::<PairResponse>(&mut recv).await
        };
        let response = timeout(APPROVAL_TIME + NETWORK_TIMEOUT, exchange)
            .await
            .context("the other device did not answer")?
            .context("this link has expired or was already used")?;
        conn.close(CLOSE_DONE, b"done");

        match response {
            PairResponse::Accepted { name } => {
                let name = clean_name(&name);
                self.trust(id, &name, &ticket.addr)?;
                Ok(name)
            }
            PairResponse::Rejected => bail!("the other device declined"),
        }
    }

    /// Stops trusting a device and disconnects it at once.
    pub fn remove(&self, id: EndpointId) -> Result<()> {
        self.0.trust.remove(id)?;
        if let Some(dialer) = lock(&self.0.dialers).remove(&id) {
            dialer.abort();
        }
        if let Some(session) = lock(&self.0.sessions).remove(&id) {
            session.conn.close(CLOSE_REFUSED, b"removed");
        }
        self.emit(Event::PeersChanged);
        Ok(())
    }

    pub async fn shutdown(&self) {
        for (_, dialer) in lock(&self.0.dialers).drain() {
            dialer.abort();
        }
        self.0.endpoint.close().await;
    }

    fn emit(&self, event: Event) {
        // This fails only while the app is closing.
        let _ = self.0.events.send(event);
    }

    fn trust(&self, id: EndpointId, name: &str, addr: &EndpointAddr) -> Result<()> {
        self.0.trust.add(id, name, addr)?;
        self.keep_connected(id);
        self.emit(Event::PeersChanged);
        Ok(())
    }

    async fn accept_loop(self) {
        while let Some(incoming) = self.0.endpoint.accept().await {
            let node = self.clone();
            tokio::spawn(async move {
                let conn = match timeout(NETWORK_TIMEOUT, async { incoming.await }).await {
                    Ok(Ok(conn)) => conn,
                    _ => return,
                };
                let result = match conn.alpn() {
                    PAIR_ALPN => node.answer_pairing(&conn).await,
                    SYNC_ALPN => node.answer_sync(&conn).await,
                    _ => Ok(()),
                };
                if let Err(e) = result {
                    tracing::debug!("incoming connection ended: {e:#}");
                }
                conn.close(CLOSE_REFUSED, b"closed");
            });
        }
    }

    // --- Pairing ---

    async fn answer_pairing(&self, conn: &Connection) -> Result<()> {
        ensure!(lock(&self.0.offer).is_some(), "no pairing link is active");
        let id = conn.remote_id();
        let (mut send, request) = timeout(NETWORK_TIMEOUT, async {
            let (send, mut recv) = conn.accept_bi().await?;
            anyhow::Ok((send, read_frame::<PairRequest>(&mut recv).await?))
        })
        .await??;
        ensure!(self.use_offer(&request.secret), "wrong or expired secret");

        let name = clean_name(&request.name);
        let (reply, answer) = oneshot::channel();
        self.emit(Event::PairRequest {
            id,
            name: name.clone(),
            reply,
        });
        let approved = matches!(timeout(APPROVAL_TIME, answer).await, Ok(Ok(true)));

        let response = if approved {
            // Use the ID that the connection proved, not the one in the message.
            let addr = EndpointAddr::from_parts(id, request.addr.addrs);
            self.trust(id, &name, &addr)?;
            PairResponse::Accepted {
                name: self.0.name.clone(),
            }
        } else {
            PairResponse::Rejected
        };
        write_frame(&mut send, &response).await?;
        send.finish()?;
        // Let the other side read the answer before the connection closes.
        let _ = timeout(NETWORK_TIMEOUT, conn.closed()).await;
        Ok(())
    }

    /// Checks a secret against the current link, which then stops working.
    fn use_offer(&self, secret: &[u8; 16]) -> bool {
        let mut offer = lock(&self.0.offer);
        let valid = offer
            .as_ref()
            .is_some_and(|o| Instant::now() < o.expires && bool::from(o.secret.ct_eq(secret)));
        if valid {
            *offer = None;
        }
        valid
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("lock poisoned")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
