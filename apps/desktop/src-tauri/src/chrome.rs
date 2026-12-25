//! The link between Portal and its Chrome extension.
//!
//! Chrome only lets an extension talk to a program that Chrome itself starts.
//! So Chrome starts a second copy of Portal, the "bridge", which passes bytes
//! between Chrome and the app that is already running:
//!
//! extension <-> Chrome <-> bridge <-> local socket <-> app

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, ListenerOptions, Name, Stream,
    prelude::*,
    tokio::{Stream as AsyncStream, prelude::*},
};
use portal_core::workspace::Workspace;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};

use crate::state::{Portal, changed};

const HOST: &str = "app.portal.bridge";
/// Set by `key` in the extension's manifest.
const EXTENSION_ID: &str = "kghdmcmdlamelhhakckobjmalmlpkama";
/// More than any workspace needs. Chrome allows up to 64 MB.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromChrome {
    Send {
        request: u64,
        device: String,
        workspace: Workspace,
    },
    Opened {
        id: u64,
        error: Option<String>,
    },
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToChrome {
    Devices { devices: Vec<Device> },
    Sent { request: u64, error: Option<String> },
    Open { id: u64, workspace: Workspace },
}

#[derive(Clone, Serialize)]
pub struct Device {
    id: String,
    name: String,
    online: bool,
}

/// The app's end of one connection to Chrome.
pub type Link = mpsc::UnboundedSender<ToChrome>;

// --- The bridge ---

/// Runs until Chrome or the app goes away.
pub fn run_bridge() {
    let profile = std::env::var("PORTAL_PROFILE").unwrap_or_else(|_| "default".into());
    let Ok(stream) = socket_name(&profile).and_then(|name| Ok(Stream::connect(name)?)) else {
        // Portal isn't running. The extension tries again later.
        return;
    };
    let stream = Arc::new(stream);
    let to_app = stream.clone();
    std::thread::spawn(move || {
        let _ = copy(&mut io::stdin().lock(), &mut &*to_app);
        std::process::exit(0);
    });
    let _ = copy(&mut &*stream, &mut io::stdout().lock());
    std::process::exit(0);
}

/// Like `io::copy`, but passes on every piece at once instead of buffering it.
fn copy(from: &mut impl io::Read, to: &mut impl Write) -> io::Result<()> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buffer[..n])?;
        to.flush()?;
    }
}

fn data_dir(profile: &str) -> Result<PathBuf> {
    // The same folder as Tauri's `app_data_dir`, which the bridge can't ask for.
    let dir = dirs::data_dir().context("no data folder")?;
    Ok(dir.join("app.portal.desktop").join(profile))
}

fn socket_name(profile: &str) -> Result<Name<'static>> {
    if cfg!(windows) {
        // Pipe names are shared by everyone who uses the computer.
        let user = std::env::var("USERNAME").unwrap_or_default();
        Ok(format!("app.portal.desktop-{user}-{profile}").to_ns_name::<GenericNamespaced>()?)
    } else {
        Ok(data_dir(profile)?
            .join("chrome.sock")
            .to_fs_name::<GenericFilePath>()?)
    }
}

// --- The app's side ---

/// Accepts connections from bridges for as long as the app runs.
pub async fn serve(app: AppHandle, profile: String) -> Result<()> {
    let listener = ListenerOptions::new()
        .name(socket_name(&profile)?)
        // A crash can leave the old socket file behind.
        .try_overwrite(true)
        .create_tokio()
        .context("could not open the connection for Chrome")?;
    loop {
        match listener.accept().await {
            Ok(stream) => {
                tauri::async_runtime::spawn(talk(app.clone(), stream));
            }
            Err(e) => {
                tracing::warn!("Chrome could not connect: {e}");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    }
}

async fn talk(app: AppHandle, stream: AsyncStream) {
    let (mut from_chrome, mut to_chrome) = (&stream, &stream);
    let (link, mut queue) = mpsc::unbounded_channel();
    let _ = link.send(devices(&app));
    app.state::<Portal>().lock().add_chrome(link.clone());
    changed(&app);

    let write = async {
        while let Some(message) = queue.recv().await {
            let body = serde_json::to_vec(&message)?;
            to_chrome
                .write_all(&(body.len() as u32).to_ne_bytes())
                .await?;
            to_chrome.write_all(&body).await?;
            to_chrome.flush().await?;
        }
        anyhow::Ok(())
    };
    let read = async {
        loop {
            let mut len = [0; 4];
            from_chrome.read_exact(&mut len).await?;
            let len = u32::from_ne_bytes(len) as usize;
            ensure!(len <= MAX_MESSAGE, "message is too large");
            let mut body = vec![0; len];
            from_chrome.read_exact(&mut body).await?;
            match serde_json::from_slice(&body)? {
                FromChrome::Send {
                    request,
                    device,
                    workspace,
                } => {
                    let error = send(&app, &device, workspace)
                        .err()
                        .map(|e| format!("{e:#}"));
                    let _ = link.send(ToChrome::Sent { request, error });
                }
                FromChrome::Opened { id, error } => {
                    app.state::<Portal>().lock().workspace_opened(id, error);
                    changed(&app);
                }
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let result = tokio::select! { r = write => r, r = read => r };
    if let Err(e) = result {
        tracing::debug!("Chrome disconnected: {e:#}");
    }
    app.state::<Portal>().lock().remove_chrome(&link);
    changed(&app);
}

fn send(app: &AppHandle, device: &str, workspace: Workspace) -> Result<()> {
    let node = app.state::<Portal>().lock().node.clone();
    let id = device.parse().context("unknown device")?;
    node.context("Portal is still starting")?
        .send_workspace(id, workspace)
}

/// The device list, for the extension's popup.
pub fn devices(app: &AppHandle) -> ToChrome {
    let node = app.state::<Portal>().lock().node.clone();
    let peers = node.and_then(|n| n.peers().ok()).unwrap_or_default();
    ToChrome::Devices {
        devices: peers
            .into_iter()
            .map(|p| Device {
                id: p.peer.id.to_string(),
                name: p.peer.name,
                online: p.online,
            })
            .collect(),
    }
}

