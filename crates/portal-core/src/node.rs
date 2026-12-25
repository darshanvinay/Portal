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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("lock poisoned")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
