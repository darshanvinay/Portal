//! Portal's networking: pairing, connections and online status.
//!
//! Two paired devices share one connection. The device with the smaller ID
//! always starts it, so both never call each other at once.

mod nearby;
mod tabs;
mod transfer;

use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, atomic::AtomicU64},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey,
    endpoint::{
        BindOpts, Connection, QuicTransportConfig, RecvStream, SendStream, VarInt, presets,
    },
};
use subtle::ConstantTimeEq;
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc, oneshot},
    task::AbortHandle,
    time::{sleep, timeout},
};

use crate::{
    code,
    mailbox::{Owner, Server},
    protocol::{
        FILE_ALPN, MAX_TEXT, Message, NEAR_ALPN, PAIR_ALPN, PairRequest, PairResponse, SYNC_ALPN,
        clean_name, read_frame, write_frame,
    },
    ticket::{self, PairingTicket},
    trust::{Peer, SavedTabs, TrustStore},
    workspace::Workspace,
};

pub use nearby::Nearby;
pub use transfer::{Transfer, TransferState};

/// How long a pairing link works.
pub const LINK_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How long the user has to approve a device.
const APPROVAL_TIME: Duration = Duration::from_secs(120);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(20);
/// A device that has been silent this long is offline. iroh sends a heartbeat
/// every few seconds, so this allows for a couple of lost ones.
const SILENCE_LIMIT: Duration = Duration::from_secs(15);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);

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
    /// The folder for received files.
    pub downloads: PathBuf,
    pub network: Network,
    /// The server for the online copy of the open tabs, if there is one.
    pub mailbox_url: Option<String>,
}

pub enum Event {
    /// A device wants to pair. Reply `true` to trust it.
    PairRequest {
        name: String,
        /// For the user to compare with the one on the other device. Nothing if
        /// the device used this one's pairing link.
        code: Option<String>,
        reply: oneshot::Sender<bool>,
    },
    /// A device was added or removed, or went online or offline.
    PeersChanged,
    /// The list of nearby devices changed.
    NearbyChanged,
    Clipboard {
        from: String,
        text: String,
    },
    Workspace {
        from: String,
        workspace: Workspace,
    },
    /// Another device's open tabs changed.
    TabsChanged,
    /// A transfer started, moved on or ended.
    Transfer(Transfer),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerStatus {
    pub peer: Peer,
    pub online: bool,
}

#[derive(Clone)]
pub struct Node(Arc<Inner>);

struct Inner {
    /// Lets the window call in from any thread, also ones that Tokio doesn't run.
    runtime: Handle,
    endpoint: Endpoint,
    name: String,
    trust: TrustStore,
    events: mpsc::UnboundedSender<Event>,
    offer: Mutex<Option<Offer>>,
    lookout: Mutex<Option<nearby::Lookout>>,
    sessions: Mutex<HashMap<EndpointId, Session>>,
    dialers: Mutex<HashMap<EndpointId, AbortHandle>>,
    open_tabs: Mutex<tabs::OpenTabs>,
    mailbox: Option<Server>,
    /// The tasks that keep the online copies up to date.
    tab_tasks: Mutex<Vec<AbortHandle>>,
    /// Wakes the task that writes the online copy.
    upload: Notify,
    /// Wakes the task that reads the online copies of other devices.
    download: Notify,
    downloads: PathBuf,
    transfers: Mutex<HashMap<u64, transfer::Running>>,
    next_transfer: AtomicU64,
}

/// The pairing link that is currently valid.
struct Offer {
    secret: [u8; 16],
    expires: Instant,
    /// Dropping it empties the mailbox that holds the link, if there is one.
    _posted: Option<oneshot::Sender<()>>,
}

/// A live connection to a paired device.
struct Session {
    conn: Connection,
    outbox: mpsc::Sender<Message>,
}

impl Node {
    pub async fn start(config: Config) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let trust = TrustStore::open(&config.trust_db)?;
        let endpoint = open_endpoint(&config, &trust).await?;

        let (events, receiver) = mpsc::unbounded_channel();
        let node = Self(Arc::new(Inner {
            runtime: Handle::current(),
            endpoint,
            name: clean_name(&config.name),
            trust,
            events,
            offer: Mutex::default(),
            lookout: Mutex::default(),
            sessions: Mutex::default(),
            dialers: Mutex::default(),
            open_tabs: Mutex::default(),
            mailbox: config.mailbox_url.as_deref().map(Server::new).transpose()?,
            tab_tasks: Mutex::default(),
            upload: Notify::new(),
            download: Notify::new(),
            downloads: config.downloads,
            transfers: Mutex::default(),
            next_transfer: AtomicU64::new(1),
        }));
        node.start_tabs()?;
        tokio::spawn(node.clone().accept_loop());
        for peer in node.0.trust.all()? {
            node.keep_connected(peer.id);
            // If this device isn't the caller, the other one may not have
            // noticed the restart yet, so greet it once.
            if node.id() > peer.id {
                let node = node.clone();
                tokio::spawn(async move { node.dial(peer.id).await });
            }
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
            _posted: None,
        });
        Ok(PairingTicket {
            addr: self.0.endpoint.addr(),
            secret,
        }
        .to_link())
    }

    /// Creates a short code that leads to a new pairing link. Any earlier link or
    /// code stops working.
    pub async fn create_code(&self) -> Result<String> {
        let server = self.0.mailbox.clone().context("codes are turned off")?;
        let code = code::generate()?;
        let (owner, link) = tokio::join!(mailbox_of(code.clone()), self.create_link());
        let (owner, link) = (owner?, link?);

        let (posted, done) = oneshot::channel::<()>();
        if let Some(offer) = lock(&self.0.offer).as_mut() {
            offer._posted = Some(posted);
        }
        let time = now().unsigned_abs();
        if let Err(e) = server.write(&owner, time, &Some(link)).await {
            self.cancel_link();
            return Err(e.context("could not create a code. Check your internet connection"));
        }
        tokio::spawn(async move {
            // Ends early if the link is used, cancelled or replaced.
            let _ = timeout(LINK_LIFETIME, done).await;
            if let Err(e) = server.write(&owner, time + 1, &None::<String>).await {
                tracing::debug!("could not clear a used code: {e:#}");
            }
        });
        Ok(code)
    }

    /// Pairs with the device that shows `text`, which is a code or a link.
    /// Returns that device's name once its user has approved.
    pub async fn pair(&self, text: &str) -> Result<String> {
        if text.trim_start().starts_with(ticket::PREFIX) {
            return self.pair_by_link(text).await;
        }
        let server = self.0.mailbox.as_ref().context("codes are turned off")?;
        let owner = mailbox_of(text.into()).await?;
        let link = server
            .read::<Option<String>>(&owner.address(), 0)
            .await
            .context("could not look up the code. Check your internet connection")?
            .and_then(|(_, link)| link)
            .context("that code is wrong, or it has expired or was already used")?;
        self.pair_by_link(&link).await
    }

    pub fn cancel_link(&self) {
        *lock(&self.0.offer) = None;
    }

    async fn pair_by_link(&self, link: &str) -> Result<String> {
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
        self.cancel_transfers_with(id);
        self.change_mailbox()?;
        self.emit(Event::PeersChanged);
        Ok(())
    }

    /// Sends text to every online device, and returns how many that was.
    /// Offline devices miss it: old text should not replace a clipboard later.
    pub fn send_clipboard(&self, text: &str) -> usize {
        if text.len() > MAX_TEXT {
            return 0;
        }
        lock(&self.0.sessions)
            .values()
            .filter(|s| {
                let message = Message::Clipboard { text: text.into() };
                s.outbox.try_send(message).is_ok()
            })
            .count()
    }

    /// Sends browser tabs to one device.
    pub fn send_workspace(&self, id: EndpointId, workspace: Workspace) -> Result<()> {
        workspace.check()?;
        lock(&self.0.sessions)
            .get(&id)
            .and_then(|s| s.outbox.try_send(Message::Workspace { workspace }).ok())
            .context("that device is offline")
    }

    pub async fn shutdown(&self) {
        self.stop_nearby();
        for (_, dialer) in lock(&self.0.dialers).drain() {
            dialer.abort();
        }
        tokio::join!(self.stop_transfers(), self.finish_upload());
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
                    NEAR_ALPN => node.answer_nearby(&conn).await,
                    PAIR_ALPN => node.answer_pairing(&conn).await,
                    SYNC_ALPN => node.answer_sync(&conn).await,
                    FILE_ALPN => node.answer_files(&conn).await,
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
            name: name.clone(),
            code: None,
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

    // --- Connections between paired devices ---

    /// Keeps a connection open to a paired device, if it is this device's job.
    fn keep_connected(&self, id: EndpointId) {
        if self.id() >= id {
            return;
        }
        let node = self.clone();
        let task = tokio::spawn(async move {
            let mut delay = Duration::from_secs(1);
            loop {
                match node.dial(id).await {
                    Ok(()) => delay = Duration::from_secs(1),
                    Err(e) => {
                        tracing::debug!("could not connect to {}: {e:#}", id.fmt_short());
                        delay = (delay * 2).min(MAX_RETRY_DELAY);
                    }
                }
                sleep(delay).await;
            }
        });
        if let Some(old) = lock(&self.0.dialers).insert(id, task.abort_handle()) {
            old.abort();
        }
    }

    /// Connects, then runs until the connection ends. Returns an error only if
    /// the devices never got as far as greeting each other.
    async fn dial(&self, id: EndpointId) -> Result<()> {
        let peer = self.0.trust.get(id)?.context("no longer paired")?;
        let conn = timeout(
            NETWORK_TIMEOUT,
            self.0.endpoint.connect(peer.addr, SYNC_ALPN),
        )
        .await??;
        let (send, recv, hello) = timeout(NETWORK_TIMEOUT, async {
            let (mut send, mut recv) = conn.open_bi().await?;
            write_frame(&mut send, &self.hello()).await?;
            let hello = read_frame(&mut recv).await?;
            anyhow::Ok((send, recv, hello))
        })
        .await??;
        self.run_session(&conn, send, recv, hello).await
    }

    async fn answer_sync(&self, conn: &Connection) -> Result<()> {
        // The check that keeps strangers out.
        ensure!(
            self.0.trust.get(conn.remote_id())?.is_some(),
            "not a paired device"
        );
        let (send, recv, hello) = timeout(NETWORK_TIMEOUT, async {
            let (mut send, mut recv) = conn.accept_bi().await?;
            let hello = read_frame(&mut recv).await?;
            write_frame(&mut send, &self.hello()).await?;
            anyhow::Ok((send, recv, hello))
        })
        .await??;
        self.run_session(conn, send, recv, hello).await
    }

    fn hello(&self) -> Message {
        Message::Hello {
            name: self.0.name.clone(),
            addr: self.0.endpoint.addr(),
        }
    }

    async fn run_session(
        &self,
        conn: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
        hello: Message,
    ) -> Result<()> {
        let id = conn.remote_id();
        let Message::Hello { name, addr } = hello else {
            bail!("expected a greeting");
        };
        let name = clean_name(&name);
        let addr = EndpointAddr::from_parts(id, addr.addrs);

        let (outbox, mut queue) = mpsc::channel(16);
        {
            let mut sessions = lock(&self.0.sessions);
            // Checked while holding the lock, so that `remove` can't run between
            // the check and the insert and leave a removed device connected.
            ensure!(self.0.trust.get(id)?.is_some(), "no longer paired");
            let address = self.0.trust.own_mailbox()?.address();
            let _ = outbox.try_send(Message::Mailbox { address });
            if let Some(message) = self.tabs_message()? {
                let _ = outbox.try_send(message);
            }
            let session = Session {
                conn: conn.clone(),
                outbox,
            };
            if let Some(old) = sessions.insert(id, session) {
                old.conn.close(CLOSE_DONE, b"replaced");
            }
        }
        self.0.trust.seen(id, &name, &addr, now())?;
        self.emit(Event::PeersChanged);

        let write = async {
            while let Some(message) = queue.recv().await {
                write_frame(&mut send, &message).await?;
            }
            anyhow::Ok(())
        };
        let read = async {
            loop {
                match read_frame(&mut recv).await? {
                    Message::Clipboard { text } if text.len() <= MAX_TEXT => {
                        self.emit(Event::Clipboard {
                            from: name.clone(),
                            text,
                        });
                    }
                    Message::Workspace { workspace } if workspace.check().is_ok() => {
                        self.emit(Event::Workspace {
                            from: name.clone(),
                            workspace,
                        });
                    }
                    Message::OpenTabs {
                        workspace,
                        age,
                        version,
                    } if workspace.as_ref().is_none_or(|w| w.check().is_ok()) => {
                        let changed = now().saturating_sub_unsigned(age);
                        self.0
                            .trust
                            .save_tabs(id, workspace.as_ref(), changed, version)?;
                        self.emit(Event::TabsChanged);
                    }
                    Message::Mailbox { address } => self.0.trust.save_mailbox(id, &address)?,
                    _ => {}
                }
            }
            #[allow(unreachable_code)]
            anyhow::Ok(())
        };
        // Each half runs until the connection breaks, so whichever stops first
        // ends the session.
        let result: Result<()> = tokio::select! { r = write => r, r = read => r };
        if let Err(e) = result {
            tracing::debug!("session with {} ended: {e:#}", id.fmt_short());
        }
        conn.close(CLOSE_DONE, b"ended");

        {
            let mut sessions = lock(&self.0.sessions);
            // A newer connection may have replaced this one.
            if sessions
                .get(&id)
                .is_some_and(|s| s.conn.stable_id() == conn.stable_id())
            {
                sessions.remove(&id);
            }
        }
        self.0.trust.seen(id, &name, &addr, now())?;
        self.emit(Event::PeersChanged);
        // From now on that device needs the online copy.
        self.0.upload.notify_one();
        Ok(())
    }
}

async fn open_endpoint(config: &Config, trust: &TrustStore) -> Result<Endpoint> {
    let transport = QuicTransportConfig::builder()
        .max_idle_timeout(Some(SILENCE_LIMIT.try_into()?))
        .build();
    let configure = |builder: iroh::endpoint::Builder| {
        builder
            .secret_key(config.key.clone())
            .alpns(vec![
                PAIR_ALPN.to_vec(),
                NEAR_ALPN.to_vec(),
                SYNC_ALPN.to_vec(),
                FILE_ALPN.to_vec(),
            ])
            .transport_config(transport.clone())
    };
    if let Network::Only(addr) = config.network {
        let builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr(addr)?;
        return configure(builder)
            .bind()
            .await
            .context("could not open a network connection");
    }

    // Reuse the last port, so that devices on the same network can find this
    // one again after a restart, even without internet access.
    if let Some(port) = trust.port()? {
        let builder = Endpoint::builder(presets::N0)
            .bind_addr((Ipv4Addr::UNSPECIFIED, port))?
            // Some computers have IPv6 turned off.
            .bind_addr_with_opts(
                (Ipv6Addr::UNSPECIFIED, port),
                BindOpts::default().set_is_required(false),
            )?;
        match configure(builder).bind().await {
            Ok(endpoint) => return Ok(endpoint),
            Err(e) => tracing::info!("port {port} is unavailable, using another: {e:#}"),
        }
    }
    let endpoint = configure(Endpoint::builder(presets::N0))
        .bind()
        .await
        .context("could not open a network connection")?;
    if let Some(addr) = endpoint.bound_sockets().iter().find(|a| a.is_ipv4()) {
        trust.set_port(addr.port())?;
    }
    Ok(endpoint)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("lock poisoned")
}

/// Off the main threads, because it takes a moment.
async fn mailbox_of(code: String) -> Result<Owner> {
    tokio::task::spawn_blocking(move || code::owner(&code)).await?
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
