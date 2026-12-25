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
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("lock poisoned")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
