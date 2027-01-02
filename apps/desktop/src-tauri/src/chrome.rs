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

use crate::state::{self, Portal, changed};

const HOST: &str = "app.portal.bridge";
/// Set by `key` in the extension's manifest.
const EXTENSION_ID: &str = "kghdmcmdlamelhhakckobjmalmlpkama";
/// More than any workspace needs. Chrome allows up to 64 MB.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromChrome {
    /// Always the first message. Extensions older than 0.2 don't send it.
    Hello {
        /// The version of the code that is running. Extensions older than 0.4.1
        /// leave it out, and can't tell that Chrome kept their old code.
        worker: Option<String>,
    },
    /// Everything that is open in this browser.
    Tabs {
        workspace: Workspace,
    },
    Send {
        request: u64,
        device: String,
        workspace: Workspace,
    },
    /// The user opened the extension's popup.
    Refresh,
    /// The user picked a window that is open on another device.
    Fetch {
        request: u64,
        device: String,
        window: usize,
    },
    Opened {
        id: u64,
        error: Option<String>,
    },
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToChrome {
    /// The app's version, for an extension with another one. It reloads itself.
    Version {
        version: String,
    },
    Devices {
        devices: Vec<Device>,
    },
    Sent {
        request: u64,
        error: Option<String>,
    },
    Open {
        id: u64,
        workspace: Workspace,
    },
}

#[derive(Clone, Serialize)]
pub struct Device {
    id: String,
    name: String,
    online: bool,
    /// What is open on it, or was when it went offline.
    windows: Vec<OpenWindow>,
}

#[derive(Clone, Serialize)]
pub struct OpenWindow {
    tabs: usize,
    groups: Vec<String>,
    /// Of the first few tabs.
    titles: Vec<String>,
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
    let version = env!("CARGO_PKG_VERSION");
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
                FromChrome::Hello { worker } => {
                    let current = worker.as_deref() == Some(version);
                    if !current {
                        let version = match worker {
                            Some(_) => version.into(),
                            // Older extensions reload once for every version that
                            // isn't in their manifest, which can be new already.
                            None => format!("{version}+{}", std::process::id()),
                        };
                        let _ = link.send(ToChrome::Version { version });
                    }
                    app.state::<Portal>()
                        .lock()
                        .chrome_says_hello(&link, current);
                    changed(&app);
                }
                FromChrome::Tabs { workspace } => {
                    app.state::<Portal>().lock().chrome_tabs(&link, workspace);
                }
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
                FromChrome::Refresh => state::refresh_tabs(&app),
                FromChrome::Fetch {
                    request,
                    device,
                    window,
                } => {
                    let error = fetch(&app, &link, &device, window)
                        .err()
                        .map(|e| format!("{e:#}"));
                    let _ = link.send(ToChrome::Sent { request, error });
                    changed(&app);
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

fn fetch(app: &AppHandle, link: &Link, device: &str, window: usize) -> Result<()> {
    let portal = app.state::<Portal>();
    let mut inner = portal.lock();
    let node = inner.node.as_ref().context("Portal is still starting")?;
    let (from, tabs) = state::saved_tabs(node, device, Some(window), None)?;
    inner.open_in(link, from, tabs)
}

/// The device list, for the extension's popup.
pub fn devices(app: &AppHandle) -> ToChrome {
    let node = app.state::<Portal>().lock().node.clone();
    let peers = (node.as_ref())
        .and_then(|n| n.peers().ok())
        .unwrap_or_default();
    let saved = (node.as_ref())
        .and_then(|n| n.saved_tabs().ok())
        .unwrap_or_default();
    let windows = |id| {
        let device = saved.iter().find(|s| s.peer == id);
        let windows = device.into_iter().flat_map(|s| &s.workspace.windows);
        windows
            .map(|w| OpenWindow {
                tabs: w.tabs.len(),
                groups: w.group_names(),
                titles: (w.tabs.iter().take(3))
                    .map(|t| if t.title.is_empty() { &t.url } else { &t.title })
                    .cloned()
                    .collect(),
            })
            .collect()
    };
    ToChrome::Devices {
        devices: peers
            .into_iter()
            .map(|p| Device {
                windows: windows(p.peer.id),
                id: p.peer.id.to_string(),
                name: p.peer.name,
                online: p.online,
            })
            .collect(),
    }
}

// --- Setup ---

/// Tells Chrome how to start the bridge. Runs at every launch, because the app
/// may have moved.
pub fn register(profile: &str) -> Result<()> {
    let manifest = serde_json::json!({
        "name": HOST,
        "description": "Connects Chrome to Portal",
        "path": std::env::current_exe()?,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    let manifest = serde_json::to_vec_pretty(&manifest)?;
    let file = format!("{HOST}.json");

    #[cfg(windows)]
    {
        let path = data_dir(profile)?.join(file);
        std::fs::write(&path, manifest)?;
        let current_user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        for browser in [r"Google\Chrome", r"Microsoft\Edge"] {
            let (key, _) = current_user
                .create_subkey(format!(r"Software\{browser}\NativeMessagingHosts\{HOST}"))?;
            key.set_value("", &path.as_os_str())?;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = profile;
        let config = dirs::config_dir().context("no settings folder")?;
        let browsers: &[&str] = if cfg!(target_os = "macos") {
            &[
                "Google/Chrome",
                "BraveSoftware/Brave-Browser",
                "Microsoft Edge",
            ]
        } else {
            &["google-chrome", "chromium"]
        };
        for (i, browser) in browsers.iter().enumerate() {
            // Chrome may be installed later. Others only matter if they're used.
            if i > 0 && !config.join(browser).exists() {
                continue;
            }
            let dir = config.join(browser).join("NativeMessagingHosts");
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(&file), &manifest)?;
        }
    }
    Ok(())
}

/// Updates the extension after an update of the app, if it was set up before.
pub fn update_extension(app: &AppHandle) -> Result<()> {
    if extension_dir(app)?.exists() {
        install_extension(app)?;
    }
    Ok(())
}

fn extension_dir(app: &AppHandle) -> Result<PathBuf> {
    Ok(app.path().app_data_dir()?.join("Portal for Chrome"))
}

/// Copies the extension to a folder that stays put when the app is updated or
/// moved, and returns that folder.
pub fn install_extension(app: &AppHandle) -> Result<PathBuf> {
    let from = app.path().resource_dir()?.join("chrome-extension");
    let to = extension_dir(app)?;
    copy_dir(&from, &to).context("could not copy the extension")?;
    Ok(to)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Opens Chrome. Its extension then connects by itself.
pub fn launch() -> Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let browsers = ["Google Chrome", "Brave Browser", "Microsoft Edge"];
        let installed = |name: &&&str| Path::new(&format!("/Applications/{name}.app")).exists();
        let browser = browsers.iter().find(installed).unwrap_or(&browsers[0]);
        let mut c = std::process::Command::new("open");
        c.args(["-a", browser]);
        c
    } else if cfg!(windows) {
        // `start` finds Chrome wherever it is installed.
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", "chrome"]);
        c
    } else {
        std::process::Command::new("google-chrome")
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().context("could not open Chrome")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Otherwise the extension would look outdated forever.
    #[test]
    fn the_extension_has_the_apps_version() {
        let version = env!("CARGO_PKG_VERSION");
        let worker = include_str!("../../../chrome-extension/worker.js");
        assert!(worker.contains(&format!("const VERSION = \"{version}\";")));
        let manifest = include_str!("../../../chrome-extension/manifest.json");
        assert!(manifest.contains(&format!("\"version\": \"{version}\"")));
    }
}
