//! Runs two or three complete devices on this computer and connects them.

use std::{net::UdpSocket, time::Duration};

use iroh::{SecretKey, endpoint::presets};
use portal_core::{
    node::{Config, Event, Network, Node},
    protocol::SYNC_ALPN,
    workspace::{Tab, Window, Workspace},
};
use tempfile::TempDir;
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

struct Device {
    node: Node,
    events: UnboundedReceiver<Event>,
    key: SecretKey,
    name: &'static str,
    port: u16,
    dir: TempDir,
}

impl Device {
    async fn new(name: &'static str) -> Self {
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let key = SecretKey::generate();
        let dir = TempDir::new().unwrap();
        let (node, events) = start(&key, name, port, &dir).await;
        Self {
            node,
            events,
            key,
            name,
            port,
            dir,
        }
    }

    async fn restart(&mut self) {
        self.node.shutdown().await;
        // The old node must be dropped before its port can be used again.
        let spare = Device::new("spare").await;
        (self.node, self.events) = (spare.node, spare.events);
        (self.node, self.events) = start(&self.key, self.name, self.port, &self.dir).await;
    }

    /// Waits for the first event that `pick` accepts.
    async fn wait<T>(&mut self, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        timeout(Duration::from_secs(40), async {
            loop {
                if let Some(value) = pick(self.events.recv().await.unwrap()) {
                    return value;
                }
            }
        })
        .await
        .expect("the expected event never came")
    }

    async fn wait_until_online(&self, expected: bool) {
        timeout(Duration::from_secs(40), async {
            while self.node.peers().unwrap().iter().any(|p| p.online) != expected {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("online status never changed");
    }

    async fn received_text(&mut self) -> String {
        self.wait(|e| match e {
            Event::Clipboard { text, .. } => Some(text),
            _ => None,
        })
        .await
    }

    async fn answer_pairing(&mut self, approve: bool) {
        let reply = self
            .wait(|e| match e {
                Event::PairRequest { reply, .. } => Some(reply),
                _ => None,
            })
            .await;
        reply.send(approve).unwrap();
    }
}

async fn start(
    key: &SecretKey,
    name: &str,
    port: u16,
    dir: &TempDir,
) -> (Node, UnboundedReceiver<Event>) {
    let mut tries = 0;
    loop {
        let config = Config {
            key: key.clone(),
            name: name.into(),
            trust_db: dir.path().join("portal.db"),
            network: Network::Only(([127, 0, 0, 1], port).into()),
        };
        match Node::start(config).await {
            Ok(started) => return started,
            // The port can stay busy for a moment after a restart.
            Err(_) if tries < 50 => tries += 1,
            Err(e) => panic!("{e:#}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn paired() -> (Device, Device) {
    let mut mac = Device::new("Mac").await;
    let pc = Device::new("PC").await;
    let link = mac.node.create_link().await.unwrap();
    let (name, ()) = tokio::join!(pc.node.pair(&link), mac.answer_pairing(true));
    assert_eq!(name.unwrap(), "Mac");
    mac.wait_until_online(true).await;
    pc.wait_until_online(true).await;
    (mac, pc)
}

#[tokio::test(flavor = "multi_thread")]
async fn text_goes_both_ways_and_survives_restarts() {
    let (mut mac, mut pc) = paired().await;
    assert_eq!(mac.node.send_clipboard("from mac"), 1);
    assert_eq!(pc.received_text().await, "from mac");
    // Worst case for JSON: every byte becomes six.
    let big = "\u{1}".repeat(1024 * 1024);
    assert_eq!(pc.node.send_clipboard(&big), 1);
    assert_eq!(mac.received_text().await, big);
    assert_eq!(pc.node.send_clipboard(&(big + "x")), 0);

    let tabs = Workspace {
        windows: vec![Window {
            tabs: vec![Tab {
                url: "https://example.com/".into(),
                ..Tab::default()
            }],
            groups: vec![],
        }],
    };
    mac.node.send_workspace(pc.node.id(), tabs.clone()).unwrap();
    let received = pc
        .wait(|e| match e {
            Event::Workspace { workspace, .. } => Some(workspace),
            _ => None,
        })
        .await;
    assert_eq!(received, tabs);

    // One of the two is the caller, so restart each in turn.
    mac.restart().await;
    mac.wait_until_online(true).await;
    pc.wait_until_online(true).await;
    pc.restart().await;
    pc.wait_until_online(true).await;
    mac.wait_until_online(true).await;
    // The far side may hold the old connection briefly, so retry the send.
    let text = timeout(Duration::from_secs(40), async {
        loop {
            mac.node.send_clipboard("again");
            if let Ok(text) = timeout(Duration::from_secs(1), pc.received_text()).await {
                return text;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(text, "again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_works_once_and_only_with_approval() {
    let mut mac = Device::new("Mac").await;
    let pc = Device::new("PC").await;
    let other = Device::new("Other").await;

    let link = mac.node.create_link().await.unwrap();
    let (declined, ()) = tokio::join!(pc.node.pair(&link), mac.answer_pairing(false));
    assert!(declined.unwrap_err().to_string().contains("declined"));
    assert!(mac.node.peers().unwrap().is_empty());
    assert!(pc.node.peers().unwrap().is_empty());

    assert!(other.node.pair(&link).await.is_err(), "the link was used");

    let old = mac.node.create_link().await.unwrap();
    let _new = mac.node.create_link().await.unwrap();
    assert!(
        other.node.pair(&old).await.is_err(),
        "the link was replaced"
    );
    assert!(mac.node.peers().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_and_removed_devices_are_refused() {
    let (mac, pc) = paired().await;

    // A stranger who knows the Mac's address and speaks the protocol.
    let stranger = iroh::Endpoint::bind(presets::Minimal).await.unwrap();
    let addr =
        iroh::EndpointAddr::new(mac.node.id()).with_ip_addr(([127, 0, 0, 1], mac.port).into());
    if let Ok(conn) = stranger.connect(addr, SYNC_ALPN).await {
        let closed = timeout(Duration::from_secs(10), conn.closed()).await;
        assert!(closed.is_ok(), "the stranger must be disconnected");
    }
    assert_eq!(mac.node.peers().unwrap().len(), 1);

    mac.node.remove(pc.node.id()).unwrap();
    assert!(mac.node.peers().unwrap().is_empty());
    pc.wait_until_online(false).await;
    // The PC still trusts the Mac and may keep calling, but must not get in.
    tokio::time::sleep(Duration::from_secs(4)).await;
    pc.wait_until_online(false).await;
    assert_eq!(mac.node.send_clipboard("secret"), 0);
}
