//! Connects the core to the window: holds what the window shows, and passes
//! clipboard text between the system and the other devices.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use portal_core::{
    clipboard::{self, EchoFilter},
    identity,
    node::{Config, Event, Network, Node},
    workspace::Workspace,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

use crate::chrome::{self, Link, ToChrome};

const MAX_CLIPS: usize = 25;
const MAX_WORKSPACES: usize = 10;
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
    paused: bool,
    /// What was on the clipboard when sync resumed, and when that was.
    resumed_with: Option<(String, Instant)>,
    /// Newest first. Kept in memory only, because it can hold private text.
    pub clips: VecDeque<Clip>,
    next_id: u64,
    /// Tabs from other devices, newest first.
    pub workspaces: Vec<Received>,
    /// Connections to Chrome, newest last. Each Chrome profile has its own.
    chrome: Vec<Link>,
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
        self.chrome.push(link);
        self.open_waiting();
    }

    pub fn remove_chrome(&mut self, link: &Link) {
        self.chrome.retain(|l| !l.same_channel(link));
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
                if chrome.send(message).is_ok() {
                    w.status = Status::Opening;
                }
            }
        }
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

/// Tells Chrome which devices can receive tabs.
fn tell_chrome(app: &AppHandle) {
    let devices = chrome::devices(app);
    for link in &app.state::<Portal>().lock().chrome {
        let _ = link.send(devices.clone());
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
        network: Network::Internet,
    })
    .await?;
    app.state::<Portal>().lock().node = Some(node);
    tell_chrome(app);

    let watcher = app.clone();
    if let Err(e) = clipboard::watch(move |text| copied_here(&watcher, text)) {
        app.state::<Portal>().lock().clipboard_error = Some(format!("{e:#}"));
    }
    changed(app);

    while let Some(event) = events.recv().await {
        match event {
            Event::PeersChanged => tell_chrome(app),
            Event::PairRequest { name, reply, .. } => {
                // Clear the request if the other device gives up first.
                app.state::<Portal>().lock().pair_request = Some(PairRequest { name, reply });
                crate::show_window(app);
                tauri::async_runtime::spawn(clear_abandoned_request(app.clone()));
            }
            Event::Clipboard { from, text } => arrived(app, from, text).await,
            Event::Workspace { from, workspace } => {
                {
                    let portal = app.state::<Portal>();
                    let mut inner = portal.lock();
                    let id = inner.new_id();
                    inner.workspaces.insert(
                        0,
                        Received {
                            id,
                            from,
                            workspace,
                            status: Status::New,
                        },
                    );
                    inner.workspaces.truncate(MAX_WORKSPACES);
                }
                crate::show_window(app);
            }
        }
        changed(app);
    }
    Ok(())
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
