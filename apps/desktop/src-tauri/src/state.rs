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
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

const MAX_CLIPS: usize = 25;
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
    next_clip: u64,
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

    fn remember(&mut self, text: String, from: Option<String>) {
        self.clips.retain(|c| c.text != text);
        self.next_clip += 1;
        self.clips.push_front(Clip {
            id: self.next_clip,
            text,
            from,
        });
        self.clips.truncate(MAX_CLIPS);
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

    let watcher = app.clone();
    if let Err(e) = clipboard::watch(move |text| copied_here(&watcher, text)) {
        app.state::<Portal>().lock().clipboard_error = Some(format!("{e:#}"));
    }
    changed(app);

    while let Some(event) = events.recv().await {
        match event {
            Event::PeersChanged => {}
            Event::PairRequest { name, reply, .. } => {
                // Clear the request if the other device gives up first.
                app.state::<Portal>().lock().pair_request = Some(PairRequest { name, reply });
                crate::show_window(app);
                tauri::async_runtime::spawn(clear_abandoned_request(app.clone()));
            }
            Event::Clipboard { from, text } => arrived(app, from, text).await,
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
