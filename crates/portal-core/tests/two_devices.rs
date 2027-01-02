//! Runs two or three complete devices on this computer and connects them.

use std::{fs, net::UdpSocket, path::PathBuf, time::Duration};

use iroh::{SecretKey, endpoint::presets};
use portal_core::{
    node::{Config, Event, Network, Node, Transfer, TransferState},
    protocol::SYNC_ALPN,
    workspace::{Tab, Window, Workspace},
};
use tempfile::TempDir;
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

mod mailbox_server;

struct Device {
    node: Node,
    events: UnboundedReceiver<Event>,
    key: SecretKey,
    name: &'static str,
    port: u16,
    dir: TempDir,
    mailbox: Option<String>,
}

impl Device {
    async fn new(name: &'static str) -> Self {
        Self::with_mailbox(name, None).await
    }

    async fn with_mailbox(name: &'static str, mailbox: Option<String>) -> Self {
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let key = SecretKey::generate();
        let dir = TempDir::new().unwrap();
        let (node, events) = start(&key, name, port, &dir, &mailbox).await;
        Self {
            node,
            events,
            key,
            name,
            port,
            dir,
            mailbox,
        }
    }

    async fn restart(&mut self) {
        self.node.shutdown().await;
        // The old node must be dropped before its port can be used again.
        let spare = Device::new("spare").await;
        (self.node, self.events) = (spare.node, spare.events);
        (self.node, self.events) =
            start(&self.key, self.name, self.port, &self.dir, &self.mailbox).await;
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

    fn downloads(&self) -> PathBuf {
        self.dir.path().join("Downloads")
    }

    /// Everything in the download folder, hidden files included.
    fn downloaded(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.downloads())
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    async fn nothing_left_behind(&self) {
        timeout(Duration::from_secs(5), async {
            while !self.downloaded().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("unfinished files were left behind");
    }

    async fn transfer(&mut self, pick: impl Fn(&Transfer) -> bool) -> Transfer {
        self.wait(|e| match e {
            Event::Transfer(t) if pick(&t) => Some(t),
            _ => None,
        })
        .await
    }

    async fn transfer_ends(&mut self) -> Transfer {
        self.transfer(|t| !matches!(t.state, TransferState::Starting | TransferState::Moving))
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
    mailbox: &Option<String>,
) -> (Node, UnboundedReceiver<Event>) {
    let mut tries = 0;
    loop {
        let config = Config {
            key: key.clone(),
            name: name.into(),
            trust_db: dir.path().join("portal.db"),
            downloads: dir.path().join("Downloads"),
            network: Network::Only(([127, 0, 0, 1], port).into()),
            mailbox_url: mailbox.clone(),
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
    pair(Device::new("Mac").await, Device::new("PC").await).await
}

async fn pair(mut mac: Device, pc: Device) -> (Device, Device) {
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
        loose: false,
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
async fn open_tabs_stay_available_while_a_device_is_off() {
    let (mac, mut pc) = paired().await;
    let page = |url: &str| Workspace {
        windows: vec![Window {
            tabs: vec![Tab {
                url: url.into(),
                ..Tab::default()
            }],
            groups: vec![],
        }],
        loose: false,
    };
    let saved = |d: &Device| d.node.saved_tabs().unwrap();
    let changed = |e| matches!(e, Event::TabsChanged).then_some(());

    mac.node.share_tabs(page("https://a.example/")).unwrap();
    pc.wait(changed).await;
    assert_eq!(saved(&pc)[0].workspace, page("https://a.example/"));
    // Closing Chrome must not wipe the copy.
    mac.node.share_tabs(Workspace::default()).unwrap();

    mac.node.shutdown().await;
    pc.wait_until_online(false).await;
    pc.restart().await;
    assert_eq!(saved(&pc)[0].workspace, page("https://a.example/"));
    pc.node.remove(mac.node.id()).unwrap();
    assert!(saved(&pc).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn open_tabs_can_be_kept_private() {
    let (mac, mut pc) = paired().await;
    let page = Workspace {
        windows: vec![Window {
            tabs: vec![Tab {
                url: "https://a.example/".into(),
                ..Tab::default()
            }],
            groups: vec![],
        }],
        loose: false,
    };
    let changed = |e| matches!(e, Event::TabsChanged).then_some(());
    mac.node.share_tabs(page).unwrap();
    pc.wait(changed).await;
    assert_eq!(pc.node.saved_tabs().unwrap().len(), 1);
    mac.node.set_shares_tabs(false).unwrap();
    pc.wait(changed).await;
    assert!(pc.node.saved_tabs().unwrap().is_empty());
    mac.node.set_shares_tabs(true).unwrap();
    pc.wait(changed).await;
    assert_eq!(pc.node.saved_tabs().unwrap().len(), 1);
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
async fn a_short_code_works_once_until_it_is_replaced() {
    let url = mailbox_server::start().await;
    let mut mac = Device::with_mailbox("Mac", Some(url.clone())).await;
    let pc = Device::with_mailbox("PC", Some(url)).await;

    let old = mac.node.create_code().await.unwrap();
    let code = mac.node.create_code().await.unwrap();
    for wrong in [old.as_str(), "0000-0000", "https://example.com"] {
        assert!(pc.node.pair(wrong).await.is_err(), "{wrong}");
    }

    let typed = code.to_lowercase().replace('-', " ");
    let (name, ()) = tokio::join!(pc.node.pair(&typed), mac.answer_pairing(true));
    assert_eq!(name.unwrap(), "Mac");
    pc.wait_until_online(true).await;
    // The link is soon gone from the server as well.
    timeout(Duration::from_secs(20), async {
        while !format!("{:#}", pc.node.pair(&code).await.unwrap_err()).contains("already used") {}
    })
    .await
    .expect("the used code still leads to a link");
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

#[tokio::test(flavor = "multi_thread")]
async fn files_and_folders_arrive_intact() {
    let (mut mac, mut pc) = paired().await;
    let source = mac.dir.path().join("Trip");
    fs::create_dir_all(source.join("photos/empty")).unwrap();
    let big: Vec<u8> = (0..5_000_000u32).map(|n| (n % 251) as u8).collect();
    fs::write(source.join("photos/big.bin"), &big).unwrap();
    fs::write(source.join("nothing.txt"), "").unwrap();
    let note = mac.dir.path().join("note.txt");
    fs::write(&note, "hello").unwrap();

    for name in ["Trip", "Trip (1)"] {
        mac.node
            .send_files(pc.node.id(), vec![source.clone(), note.clone()])
            .unwrap();
        let sent = mac.transfer_ends().await;
        assert_eq!(sent.state, TransferState::Done(vec![]));
        assert_eq!((sent.items, sent.done), (2, 5_000_005));
        let received = pc.transfer_ends().await;
        let TransferState::Done(saved) = received.state else {
            panic!("{received:?}");
        };
        assert_eq!((saved.len(), received.peer.as_str()), (2, "Mac"));
        let folder = pc.downloads().join(name);
        assert!(fs::read(folder.join("photos/big.bin")).unwrap() == big);
        assert_eq!(fs::read(folder.join("nothing.txt")).unwrap(), b"");
        assert!(folder.join("photos/empty").is_dir());
    }
    assert_eq!(
        fs::read(pc.downloads().join("note (1).txt")).unwrap(),
        b"hello"
    );
    timeout(Duration::from_secs(5), async {
        while pc.downloaded().len() != 4 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("only the files themselves should remain");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_transfer_leaves_nothing_behind() {
    let (mut mac, mut pc) = paired().await;
    let source = mac.dir.path().join("large.bin");
    // Far larger than what can arrive before the test cancels it.
    let file = fs::File::create(&source).unwrap();
    file.set_len(8 << 30).unwrap();
    let started = |t: &Transfer| t.done > 0;

    // Either side can cancel, and both find out.
    for sender_cancels in [true, false] {
        mac.node
            .send_files(pc.node.id(), vec![source.clone()])
            .unwrap();
        let sending = mac.transfer(started).await;
        let receiving = pc.transfer(started).await;
        if sender_cancels {
            mac.node.cancel_transfer(sending.id);
        } else {
            pc.node.cancel_transfer(receiving.id);
        }
        assert_eq!(mac.transfer_ends().await.state, TransferState::Cancelled);
        assert_eq!(pc.transfer_ends().await.state, TransferState::Cancelled);
        pc.nothing_left_behind().await;
    }

    // The file gets shorter while it is being sent.
    mac.node
        .send_files(pc.node.id(), vec![source.clone()])
        .unwrap();
    pc.transfer(started).await;
    file.set_len(1).unwrap();
    let sent = mac.transfer_ends().await.state;
    assert!(
        matches!(&sent, TransferState::Failed(e) if e.contains("changed")),
        "{sent:?}"
    );
    let received = pc.transfer_ends().await.state;
    assert!(
        matches!(&received, TransferState::Failed(e) if e.contains("stopped")),
        "{received:?}"
    );
    pc.nothing_left_behind().await;
    file.set_len(8 << 30).unwrap();

    // Removing a device stops its transfers too.
    mac.node.send_files(pc.node.id(), vec![source]).unwrap();
    pc.transfer(started).await;
    pc.node.remove(mac.node.id()).unwrap();
    assert_eq!(pc.transfer_ends().await.state, TransferState::Cancelled);
    pc.nothing_left_behind().await;

    let gone = mac.dir.path().join("gone.txt");
    mac.transfer_ends().await;
    mac.node.send_files(pc.node.id(), vec![gone]).unwrap();
    let failed = mac.transfer_ends().await.state;
    assert!(matches!(failed, TransferState::Failed(_)), "{failed:?}");
}

fn page(url: &str) -> Workspace {
    Workspace {
        windows: vec![Window {
            tabs: vec![Tab {
                url: url.into(),
                ..Tab::default()
            }],
            groups: vec![],
        }],
        loose: false,
    }
}

async fn wait_for_tabs(device: &Device, url: Option<&str>) {
    let result = timeout(Duration::from_secs(30), async {
        loop {
            let saved = device.node.saved_tabs().unwrap();
            if saved.first().map(|s| s.workspace.clone()) == url.map(page) {
                return;
            }
            device.node.refresh_tabs();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    assert!(result.await.is_ok(), "expected {url:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn tabs_arrive_even_if_the_devices_are_never_on_together() {
    let url = mailbox_server::start().await;
    let (mut mac, mut pc) = pair(
        Device::with_mailbox("Mac", Some(url.clone())).await,
        Device::with_mailbox("PC", Some(url)).await,
    )
    .await;
    // Nothing goes online before the user has agreed.
    assert_eq!(pc.node.stores_online().unwrap(), None);
    pc.node.set_stores_online(true).unwrap();
    pc.node.share_tabs(page("https://old.example/")).unwrap();
    wait_for_tabs(&mac, Some("https://old.example/")).await;
    mac.node.shutdown().await;

    // The Mac is off, and misses this.
    pc.node.share_tabs(page("https://new.example/")).unwrap();
    pc.node.shutdown().await;
    mac.restart().await;
    wait_for_tabs(&mac, Some("https://new.example/")).await;
    mac.node.shutdown().await;

    // Turning sharing off reaches it the same way.
    pc.restart().await;
    pc.node.set_shares_tabs(false).unwrap();
    pc.node.shutdown().await;
    mac.restart().await;
    wait_for_tabs(&mac, None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_device_can_not_read_the_online_copy() {
    let url = mailbox_server::start().await;
    let (mac, pc) = pair(
        Device::with_mailbox("Mac", Some(url.clone())).await,
        Device::with_mailbox("PC", Some(url.clone())).await,
    )
    .await;
    // Another device stays paired, so the PC keeps writing.
    let phone = Device::with_mailbox("Phone", Some(url)).await;
    let (pc, phone) = pair_more(pc, phone).await;
    pc.node.set_stores_online(true).unwrap();
    pc.node.share_tabs(page("https://before.example/")).unwrap();
    wait_for_tabs(&mac, Some("https://before.example/")).await;

    // The window calls from a thread that Tokio doesn't know.
    let (node, id) = (pc.node.clone(), mac.node.id());
    let call = std::thread::spawn(move || {
        node.start_nearby();
        node.stop_nearby();
        node.remove(id)
    });
    call.join().unwrap().unwrap();
    mac.wait_until_online(false).await;
    pc.node.share_tabs(page("https://after.example/")).unwrap();
    wait_for_tabs(&phone, Some("https://after.example/")).await;
    // The old mailbox now says that there is nothing to see.
    wait_for_tabs(&mac, None).await;
}

async fn pair_more(mut first: Device, second: Device) -> (Device, Device) {
    let link = first.node.create_link().await.unwrap();
    let (name, ()) = tokio::join!(second.node.pair(&link), first.answer_pairing(true));
    name.unwrap();
    second.wait_until_online(true).await;
    (first, second)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_online_copy_needs_consent_and_can_be_withdrawn() {
    let url = mailbox_server::start().await;
    let (mut mac, mut pc) = pair(
        Device::with_mailbox("Mac", Some(url.clone())).await,
        Device::with_mailbox("PC", Some(url)).await,
    )
    .await;
    pc.node.share_tabs(page("https://old.example/")).unwrap();
    wait_for_tabs(&mac, Some("https://old.example/")).await;
    mac.node.shutdown().await;

    // Without consent the Mac keeps what it had.
    pc.node
        .share_tabs(page("https://private.example/"))
        .unwrap();
    pc.node.shutdown().await;
    mac.restart().await;
    for _ in 0..20 {
        mac.node.refresh_tabs();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    wait_for_tabs(&mac, Some("https://old.example/")).await;
    mac.node.shutdown().await;

    pc.restart().await;
    pc.node.set_stores_online(true).unwrap();
    pc.node.share_tabs(page("https://new.example/")).unwrap();
    pc.node.shutdown().await;
    mac.restart().await;
    wait_for_tabs(&mac, Some("https://new.example/")).await;
    mac.node.shutdown().await;

    // Withdrawing empties the online copy, and nothing else.
    pc.restart().await;
    assert_eq!(pc.node.stores_online().unwrap(), Some(true));
    pc.node.set_stores_online(false).unwrap();
    pc.node.share_tabs(page("https://secret.example/")).unwrap();
    pc.node.shutdown().await;
    mac.restart().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    wait_for_tabs(&mac, Some("https://new.example/")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nearby_devices_pair_only_if_both_users_confirm_the_code() {
    let (mut mac, mut pc) = (Device::new("Mac").await, Device::new("PC").await);
    let addr =
        iroh::EndpointAddr::new(mac.node.id()).with_ip_addr(([127, 0, 0, 1], mac.port).into());
    pc.node.start_nearby();
    assert!(
        pc.node.pair_at(addr.clone()).await.is_err(),
        "the Mac's pairing screen is closed"
    );
    mac.node.start_nearby();

    for (on_mac, on_pc) in [(false, true), (true, false), (true, true)] {
        let (result, mac_code, pc_code) = tokio::join!(
            pc.node.pair_at(addr.clone()),
            compare_code(&mut mac.events, on_mac),
            compare_code(&mut pc.events, on_pc),
        );
        assert_eq!(mac_code, pc_code);
        assert_eq!(result.is_ok(), on_mac && on_pc);
        // The Mac may need a moment to be free again.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let expected = usize::from(on_mac && on_pc);
        assert_eq!(mac.node.peers().unwrap().len(), expected);
        assert_eq!(pc.node.peers().unwrap().len(), expected);
    }
    mac.wait_until_online(true).await;
}

async fn compare_code(events: &mut UnboundedReceiver<Event>, matches: bool) -> String {
    loop {
        if let Event::PairRequest {
            code: Some(code),
            reply,
            ..
        } = events.recv().await.unwrap()
        {
            // The other user may have said no already.
            let _ = reply.send(matches);
            return code;
        }
    }
}

/// Needs a network that passes multicast on, which GitHub's computers lack.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real local network"]
async fn nearby_devices_find_each_other() {
    let (mac, mut pc) = (Device::new("Mac").await, Device::new("PC").await);
    mac.node.start_nearby();
    pc.node.start_nearby();
    while pc.node.nearby().unwrap().is_empty() {
        pc.wait(|e| matches!(e, Event::NearbyChanged).then_some(()))
            .await;
    }
    assert_eq!(pc.node.nearby().unwrap()[0].name, "Mac");
    mac.node.stop_nearby();
    while !pc.node.nearby().unwrap().is_empty() {
        pc.wait(|e| matches!(e, Event::NearbyChanged).then_some(()))
            .await;
    }
}
