//! Connects the core to the window: holds what the window shows, and passes
//! clipboard text between the system and the other devices.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use portal_core::{
    clipboard::{self, EchoFilter},
    identity,
    node::{Config, Event, Network, Node, Transfer, TransferState},
    updates,
    workspace::Workspace,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::oneshot;

use crate::chrome::{self, Link, ToChrome};

/// The server in `apps/mailbox`, which holds encrypted copies of open tabs.
/// `PORTAL_MAILBOX` replaces it, for testing.
const MAILBOX: &str = "https://portal.darshanvinay08-2fc.workers.dev";

const MAX_CLIPS: usize = 25;
const MAX_WORKSPACES: usize = 10;
const MAX_TRANSFERS: usize = 50;
/// A copy made while paused can be noticed only after sync resumes.
const LATE_NOTICE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Portal {
    inner: Mutex<Inner>,
    pub echo: Arc<EchoFilter>,
}

#[derive(Default)]
pub struct Inner {
    pub node: Option<Node>,
    pub error: Option<String>,
    pub clipboard_error: Option<String>,
    pub pair_request: Option<PairRequest>,
    /// A newer version of Portal that is ready to download.
    pub update: Option<String>,
    paused: bool,
    /// What was on the clipboard when sync resumed, and when that was.
    resumed_with: Option<(String, Instant)>,
    /// Newest first. Kept in memory only, because it can hold private text.
    pub clips: VecDeque<Clip>,
    next_id: u64,
    /// Tabs from other devices, newest first.
    pub workspaces: Vec<Received>,
    /// Connections to Chrome, newest last. Each Chrome profile has its own.
    chrome: Vec<Browser>,
    /// Newest first.
    pub transfers: Vec<Transfer>,
    /// Whether the user is holding files over the window.
    pub dragging: bool,
    /// Files that wait for the user to pick a device. The window sees only their
    /// names, so a bug in it can't send other files.
    pub chosen: Vec<PathBuf>,
}

struct Browser {
    link: Link,
    /// Whether its extension has the app's version.
    current: bool,
    tabs: Workspace,
}

pub struct Received {
    pub id: u64,
    pub from: String,
    pub workspace: Workspace,
    pub status: Status,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "error", rename_all = "snake_case")]
pub enum Status {
    New,
    /// The user chose to open it, and Chrome isn't connected yet.
    WaitingForChrome,
    Opening,
    Failed(String),
}

pub struct PairRequest {
    pub name: String,
    /// To compare with the one on the other device.
    pub code: Option<String>,
    pub reply: oneshot::Sender<bool>,
}

#[derive(Clone, Serialize)]
pub struct Clip {
    id: u64,
    pub text: String,
    /// The device it came from, or nothing if it was copied here.
    from: Option<String>,
}

impl Portal {
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("lock poisoned")
    }
}

impl Inner {
    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// `clipboard` is what is on the clipboard now. It was copied while paused,
    /// so it must not be sent even if the change is noticed late.
    pub fn resume(&mut self, clipboard: Option<String>) {
        self.paused = false;
        self.resumed_with = clipboard.map(|text| (text, Instant::now()));
    }

    fn copied_while_paused(&self, text: &str) -> bool {
        self.paused
            || self
                .resumed_with
                .as_ref()
                .is_some_and(|(old, at)| old == text && at.elapsed() < LATE_NOTICE)
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn chrome_connected(&self) -> bool {
        !self.chrome.is_empty()
    }

    pub fn add_chrome(&mut self, link: Link) {
        self.chrome.push(Browser {
            link,
            current: false,
            tabs: Workspace::default(),
        });
        self.open_waiting();
    }

    pub fn remove_chrome(&mut self, link: &Link) {
        self.chrome.retain(|b| !b.link.same_channel(link));
        self.share_tabs();
        // No answer will come now. The tabs may be partly open, so ask the user
        // instead of opening them a second time.
        if self.chrome.is_empty() {
            for w in &mut self.workspaces {
                if w.status == Status::Opening {
                    w.status = Status::Failed("Chrome closed before finishing.".into());
                }
            }
        }
    }

    /// Whether an extension is connected that has not been updated with the app.
    pub fn chrome_outdated(&self) -> bool {
        self.chrome.iter().any(|b| !b.current)
    }

    pub fn chrome_says_hello(&mut self, link: &Link, current: bool) {
        if let Some(b) = self.chrome.iter_mut().find(|b| b.link.same_channel(link)) {
            b.current = current;
        }
    }

    /// The tabs that are now open in one browser.
    pub fn chrome_tabs(&mut self, link: &Link, tabs: Workspace) {
        if let Some(b) = self.chrome.iter_mut().find(|b| b.link.same_channel(link)) {
            b.tabs = tabs;
            self.share_tabs();
        }
    }

    pub fn share_tabs(&self) {
        let windows = self.chrome.iter().flat_map(|b| b.tabs.windows.clone());
        let open = Workspace {
            windows: windows.collect(),
            loose: false,
        };
        if let Some(node) = &self.node
            && let Err(e) = node.share_tabs(open)
        {
            tracing::warn!("could not share the open tabs: {e:#}");
        }
    }

    /// Adds tabs to the list, and returns their number in it.
    pub fn receive(&mut self, from: String, workspace: Workspace) -> u64 {
        let id = self.new_id();
        let received = Received {
            id,
            from,
            workspace,
            status: Status::New,
        };
        self.workspaces.insert(0, received);
        self.workspaces.truncate(MAX_WORKSPACES);
        id
    }

    fn update_transfer(&mut self, transfer: Transfer) {
        match self.transfers.iter_mut().find(|t| t.id == transfer.id) {
            Some(t) => *t = transfer,
            None => self.transfers.insert(0, transfer),
        }
        // Running transfers stay, because the user must be able to cancel them.
        let mut kept = 0;
        self.transfers.retain(|t| {
            kept += 1;
            kept <= MAX_TRANSFERS || running(t)
        });
    }

    /// Returns whether Chrome still has to be opened.
    pub fn open_workspace(&mut self, id: u64) -> bool {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id)
            && w.status != Status::Opening
        {
            w.status = Status::WaitingForChrome;
        }
        self.open_waiting();
        !self.chrome_connected()
    }

    fn open_waiting(&mut self) {
        let Some(chrome) = self.chrome.last() else {
            return;
        };
        for w in &mut self.workspaces {
            if w.status == Status::WaitingForChrome {
                let message = ToChrome::Open {
                    id: w.id,
                    workspace: w.workspace.clone(),
                };
                if chrome.link.send(message).is_ok() {
                    w.status = Status::Opening;
                }
            }
        }
    }

    /// Opens tabs in the browser that asked for them.
    pub fn open_in(&mut self, link: &Link, from: String, workspace: Workspace) -> Result<()> {
        let id = self.receive(from, workspace.clone());
        let sent = link.send(ToChrome::Open { id, workspace }).is_ok();
        ensure!(sent, "Chrome was closed");
        self.workspaces[0].status = Status::Opening;
        Ok(())
    }

    pub fn workspace_opened(&mut self, id: u64, error: Option<String>) {
        match error {
            None => self.workspaces.retain(|w| w.id != id),
            Some(e) => {
                if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) {
                    w.status = Status::Failed(format!("Chrome could not open every tab: {e}"));
                }
            }
        }
    }

    fn remember(&mut self, text: String, from: Option<String>) {
        self.clips.retain(|c| c.text != text);
        let id = self.new_id();
        self.clips.push_front(Clip { id, text, from });
        self.clips.truncate(MAX_CLIPS);
    }
}

pub fn running(transfer: &Transfer) -> bool {
    matches!(
        transfer.state,
        TransferState::Starting | TransferState::Moving
    )
}

/// The user dropped or picked files. With one device there is nothing to ask.
pub fn choose(app: &AppHandle, paths: Vec<PathBuf>) {
    let portal = app.state::<Portal>();
    let mut inner = portal.lock();
    inner.dragging = false;
    let peers = (inner.node.as_ref())
        .and_then(|n| n.peers().ok())
        .unwrap_or_default();
    match (&inner.node, peers.as_slice()) {
        (Some(node), [only]) if only.online => {
            if let Err(e) = node.send_files(only.peer.id, paths) {
                tracing::warn!("could not send files: {e:#}");
            }
        }
        _ => inner.chosen = paths,
    }
    drop(inner);
    changed(app);
}

/// Tabs that were open on another device, and that device's name. Without a
/// `window` it is all of them, and with a `tab` it is one tab of that window.
pub fn saved_tabs(
    node: &Node,
    device: &str,
    window: Option<usize>,
    tab: Option<usize>,
) -> Result<(String, Workspace)> {
    let id = device.parse().context("unknown device")?;
    let gone = "those tabs are no longer there";
    let saved = (node.saved_tabs()?.into_iter())
        .find(|s| s.peer == id)
        .context(gone)?;
    let peer = (node.peers()?.into_iter())
        .find(|p| p.peer.id == id)
        .context(gone)?;
    let tabs = match window {
        Some(window) => saved.workspace.part(window, tab).context(gone)?,
        None => saved.workspace,
    };
    Ok((peer.peer.name, tabs))
}

/// The user is about to look at the other devices' tabs, so get the latest.
pub fn refresh_tabs(app: &AppHandle) {
    if let Some(node) = &app.state::<Portal>().lock().node {
        node.refresh_tabs();
    }
}

/// Tells Chrome about the other devices and their open tabs.
fn tell_chrome(app: &AppHandle) {
    let devices = chrome::devices(app);
    for browser in &app.state::<Portal>().lock().chrome {
        let _ = browser.link.send(devices.clone());
    }
}

/// Tells the window to fetch a new snapshot.
pub fn changed(app: &AppHandle) {
    let _ = app.emit("changed", ());
}

pub async fn start(app: AppHandle, profile: Option<String>) {
    if let Err(e) = run(&app, profile).await {
        app.state::<Portal>().lock().error = Some(format!("{e:#}"));
        changed(&app);
    }
}

pub async fn stop(app: &AppHandle) {
    let node = app.state::<Portal>().lock().node.take();
    if let Some(node) = node {
        node.shutdown().await;
    }
}

async fn run(app: &AppHandle, profile: Option<String>) -> Result<()> {
    let profile = profile.unwrap_or_else(|| "default".into());
    let dir = app.path().app_data_dir()?.join(&profile);
    std::fs::create_dir_all(&dir).context("could not create Portal's data folder")?;

    // Chrome support is separate, so a problem with it must not stop Portal.
    if let Err(e) = chrome::register(&profile) {
        tracing::warn!("could not register with Chrome: {e:#}");
    }
    if let Err(e) = chrome::update_extension(app) {
        tracing::warn!("could not update the Chrome extension: {e:#}");
    }
    let (chrome_app, chrome_profile) = (app.clone(), profile.clone());
    tauri::async_runtime::spawn(async move {
        if let Err(e) = chrome::serve(chrome_app, chrome_profile).await {
            tracing::warn!("Chrome support is off: {e:#}");
        }
    });

    // Reading the key can wait for the user to answer a system prompt.
    let key =
        tauri::async_runtime::spawn_blocking(move || identity::load_or_create(&profile)).await??;
    let (node, mut events) = Node::start(Config {
        key,
        name: device_name(),
        trust_db: dir.join("portal.db"),
        downloads: app
            .path()
            .download_dir()
            .or_else(|_| app.path().home_dir().map(|home| home.join("Downloads")))?,
        network: Network::Internet,
        mailbox_url: std::env::var("PORTAL_MAILBOX")
            .ok()
            .or(Some(MAILBOX.into())),
    })
    .await?;
    {
        let portal = app.state::<Portal>();
        let mut inner = portal.lock();
        inner.node = Some(node);
        // Chrome may have connected first.
        inner.share_tabs();
    }
    tell_chrome(app);

    let watcher = app.clone();
    if let Err(e) = clipboard::watch(move |text| copied_here(&watcher, text)) {
        app.state::<Portal>().lock().clipboard_error = Some(format!("{e:#}"));
    }
    changed(app);
    tauri::async_runtime::spawn(look_for_updates(app.clone()));

    while let Some(event) = events.recv().await {
        match event {
            Event::PeersChanged => tell_chrome(app),
            Event::NearbyChanged => {}
            Event::PairRequest { name, code, reply } => {
                // Clear the request if the other device gives up first.
                app.state::<Portal>().lock().pair_request = Some(PairRequest { name, code, reply });
                crate::show_window(app);
                tauri::async_runtime::spawn(clear_abandoned_request(app.clone()));
            }
            Event::Clipboard { from, text } => arrived(app, from, text).await,
            Event::Workspace { from, workspace } => {
                let text = match workspace.tabs().count() {
                    1 => "1 tab is ready to open in Portal.".into(),
                    n => format!("{n} tabs are ready to open in Portal."),
                };
                app.state::<Portal>()
                    .lock()
                    .receive(from.clone(), workspace);
                notify(app, &format!("From {from}"), &text);
            }
            Event::TabsChanged => tell_chrome(app),
            Event::Transfer(transfer) => {
                let arrived = !transfer.sending && matches!(transfer.state, TransferState::Done(_));
                let (from, name, more) = (
                    transfer.peer.clone(),
                    transfer.name.clone(),
                    transfer.items.saturating_sub(1),
                );
                app.state::<Portal>().lock().update_transfer(transfer);
                if arrived {
                    let more = match more {
                        0 => String::new(),
                        n => format!(" and {n} more"),
                    };
                    let text = format!("{name}{more} is in your Downloads folder.");
                    notify(app, &format!("From {from}"), &text);
                }
            }
        }
        changed(app);
    }
    Ok(())
}

/// Tells the user that something arrived, without taking them away from what
/// they are doing.
fn notify(app: &AppHandle, title: &str, text: &str) {
    let in_use = (app.get_webview_window("main"))
        .is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false));
    if in_use {
        return;
    }
    let shown = app.notification().builder().title(title).body(text).show();
    if let Err(e) = shown {
        tracing::warn!("could not show a notification: {e}");
        crate::show_window(app);
    }
}

async fn look_for_updates(app: AppHandle) {
    loop {
        match updates::newer_than(env!("CARGO_PKG_VERSION")).await {
            Ok(update) => {
                app.state::<Portal>().lock().update = update;
                changed(&app);
            }
            Err(e) => tracing::info!("could not look for a new version: {e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
    }
}

async fn clear_abandoned_request(app: AppHandle) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        {
            let portal = app.state::<Portal>();
            let mut inner = portal.lock();
            match &inner.pair_request {
                None => return,
                Some(r) if !r.reply.is_closed() => continue,
                Some(_) => inner.pair_request = None,
            }
        }
        changed(&app);
        return;
    }
}

/// The user copied text on this device.
fn copied_here(app: &AppHandle, text: String) {
    let portal = app.state::<Portal>();
    let wanted = portal.echo.copied_here(&text);
    let node = {
        let mut inner = portal.lock();
        if !wanted || inner.copied_while_paused(&text) {
            return;
        }
        inner.remember(text.clone(), None);
        inner.node.clone()
    };
    if let Some(node) = node {
        node.send_clipboard(&text);
    }
    changed(app);
}

/// Text arrived from another device.
async fn arrived(app: &AppHandle, from: String, text: String) {
    let portal = app.state::<Portal>();
    if portal.lock().paused || !portal.echo.arrived(&text) {
        return;
    }
    let to_write = text.clone();
    let result = tauri::async_runtime::spawn_blocking(move || clipboard::write(&to_write)).await;
    let mut inner = portal.lock();
    inner.clipboard_error = match result {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("Could not paste from {from}: {e:#}")),
        Err(e) => Some(e.to_string()),
    };
    inner.remember(text, Some(from));
}

fn device_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    name.strip_suffix(".local")
        .unwrap_or(&name)
        .replace('-', " ")
}
