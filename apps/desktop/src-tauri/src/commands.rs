//! What the window can ask for. `src/portal.ts` is the other half.

use portal_core::{
    clipboard,
    node::{Node, TransferState},
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::{
    chrome,
    state::{self, Clip, Portal, Status, changed},
};

type Reply<T> = Result<T, String>;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    error: Option<String>,
    ready: bool,
    name: String,
    devices: Vec<Device>,
    pair_request: Option<PairRequest>,
    nearby: Vec<Nearby>,
    /// A newer version that can be downloaded.
    update: Option<String>,
    version: &'static str,
    paused: bool,
    clipboard_error: Option<String>,
    clips: Vec<Clip>,
    chrome_connected: bool,
    chrome_outdated: bool,
    workspaces: Vec<Workspace>,
    shares_tabs: bool,
    /// Nothing if the user hasn't been asked yet.
    stores_tabs_online: Option<bool>,
    saved_tabs: Vec<SavedTabs>,
    dragging: bool,
    chosen: Vec<String>,
    transfers: Vec<Transfer>,
}

#[derive(Serialize)]
struct PairRequest {
    name: String,
    /// To compare with the one on the other device.
    code: Option<String>,
}

/// A device on this network whose pairing screen is open too.
#[derive(Serialize)]
struct Nearby {
    id: String,
    name: String,
}

/// The tabs that were last open on another device.
#[derive(Serialize)]
struct SavedTabs {
    device: String,
    changed: i64,
    windows: Vec<SavedWindow>,
}

#[derive(Serialize)]
struct SavedWindow {
    /// Names of the tab groups that have one.
    groups: Vec<String>,
    tabs: Vec<Tab>,
}

#[derive(Serialize)]
struct Tab {
    url: String,
    title: String,
}

#[derive(Serialize)]
struct Transfer {
    id: u64,
    sending: bool,
    peer: String,
    name: String,
    items: usize,
    total: u64,
    done: u64,
    skipped: usize,
    state: &'static str,
    error: Option<String>,
}

/// Tabs from another device, summed up for display.
#[derive(Serialize)]
struct Workspace {
    id: u64,
    from: String,
    status: Status,
    tabs: usize,
    windows: usize,
    groups: Vec<String>,
    titles: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    id: String,
    name: String,
    online: bool,
    last_seen: Option<i64>,
}

#[tauri::command]
pub fn snapshot(portal: State<'_, Portal>) -> Reply<Snapshot> {
    let inner = portal.lock();
    let Some(node) = &inner.node else {
        return Ok(Snapshot {
            error: inner.error.clone(),
            ..Snapshot::default()
        });
    };
    let devices = node.peers().map_err(show)?.into_iter().map(|p| Device {
        id: p.peer.id.to_string(),
        name: p.peer.name,
        online: p.online,
        last_seen: p.peer.last_seen,
    });
    Ok(Snapshot {
        error: None,
        ready: true,
        name: node.name().into(),
        devices: devices.collect(),
        pair_request: inner.pair_request.as_ref().map(|r| PairRequest {
            name: r.name.clone(),
            code: r.code.clone(),
        }),
        nearby: (node.nearby().map_err(show)?.into_iter())
            .map(|n| Nearby {
                id: n.id.to_string(),
                name: n.name,
            })
            .collect(),
        update: inner.update.clone(),
        version: env!("CARGO_PKG_VERSION"),
        paused: inner.paused(),
        clipboard_error: inner.clipboard_error.clone(),
        clips: inner.clips.iter().cloned().collect(),
        chrome_connected: inner.chrome_connected(),
        chrome_outdated: inner.chrome_outdated(),
        shares_tabs: node.shares_tabs().map_err(show)?,
        stores_tabs_online: node.stores_online().map_err(show)?,
        saved_tabs: (node.saved_tabs().map_err(show)?.into_iter())
            .map(|s| SavedTabs {
                device: s.peer.to_string(),
                changed: s.changed,
                windows: (s.workspace.windows.into_iter())
                    .map(|w| SavedWindow {
                        groups: w.group_names(),
                        tabs: (w.tabs.into_iter())
                            .map(|t| Tab {
                                url: t.url,
                                title: t.title,
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
        dragging: inner.dragging,
        chosen: (inner.chosen.iter())
            .map(|p| p.file_name().unwrap_or(p.as_os_str()))
            .map(|name| name.to_string_lossy().into_owned())
            .collect(),
        transfers: inner
            .transfers
            .iter()
            .map(|t| Transfer {
                id: t.id,
                sending: t.sending,
                peer: t.peer.clone(),
                name: t.name.clone(),
                items: t.items,
                total: t.total,
                done: t.done,
                skipped: t.skipped,
                state: match t.state {
                    TransferState::Starting => "starting",
                    TransferState::Moving => "moving",
                    TransferState::Done(_) => "done",
                    TransferState::Cancelled => "cancelled",
                    TransferState::Failed(_) => "failed",
                },
                error: match &t.state {
                    TransferState::Failed(e) => Some(capitalized(e)),
                    _ => None,
                },
            })
            .collect(),
        workspaces: inner
            .workspaces
            .iter()
            .map(|w| Workspace {
                id: w.id,
                from: w.from.clone(),
                status: w.status.clone(),
                tabs: w.workspace.tabs().count(),
                windows: w.workspace.windows.len(),
                groups: (w.workspace.windows.iter())
                    .flat_map(|w| w.group_names())
                    .collect(),
                titles: (w.workspace.tabs())
                    .map(|t| if t.title.is_empty() { &t.url } else { &t.title })
                    .cloned()
                    .collect(),
            })
            .collect(),
    })
}

#[tauri::command]
pub async fn create_link(portal: State<'_, Portal>) -> Reply<String> {
    node(&portal)?.create_link().await.map_err(show)
}

#[tauri::command]
pub async fn create_code(portal: State<'_, Portal>) -> Reply<String> {
    node(&portal)?.create_code().await.map_err(show)
}

#[tauri::command]
pub fn cancel_link(portal: State<'_, Portal>) -> Reply<()> {
    node(&portal)?.cancel_link();
    Ok(())
}

/// Copies text exactly as if the user had copied it in another app.
#[tauri::command]
pub async fn copy(text: String) -> Reply<()> {
    tauri::async_runtime::spawn_blocking(move || clipboard::write(&text))
        .await
        .map_err(|e| e.to_string())?
        .map_err(show)
}

/// Accepts a code or a link.
#[tauri::command]
pub async fn pair(portal: State<'_, Portal>, text: String) -> Reply<String> {
    node(&portal)?.pair(&text).await.map_err(show)
}

/// The pairing screen opened, so find other devices with theirs open.
#[tauri::command]
pub async fn start_nearby(portal: State<'_, Portal>) -> Reply<()> {
    node(&portal)?.start_nearby();
    Ok(())
}

#[tauri::command]
pub fn stop_nearby(portal: State<'_, Portal>) -> Reply<()> {
    node(&portal)?.stop_nearby();
    Ok(())
}

#[tauri::command]
pub async fn pair_nearby(portal: State<'_, Portal>, id: String) -> Reply<String> {
    let id = id.parse().map_err(|_| "unknown device".to_string())?;
    node(&portal)?.pair_nearby(id).await.map_err(show)
}

#[tauri::command]
pub fn answer_pair_request(app: AppHandle, portal: State<'_, Portal>, approve: bool) {
    if let Some(request) = portal.lock().pair_request.take() {
        // Fails only if the other device has already given up.
        let _ = request.reply.send(approve);
    }
    changed(&app);
}

#[tauri::command]
pub fn remove_device(portal: State<'_, Portal>, id: String) -> Reply<()> {
    let id = id.parse().map_err(|_| "unknown device".to_string())?;
    node(&portal)?.remove(id).map_err(show)
}

#[tauri::command]
pub async fn set_paused(app: AppHandle, portal: State<'_, Portal>, paused: bool) -> Reply<()> {
    if paused {
        portal.lock().pause();
    } else {
        let current = tauri::async_runtime::spawn_blocking(clipboard::current_text)
            .await
            .map_err(|e| e.to_string())?;
        portal.lock().resume(current);
    }
    changed(&app);
    Ok(())
}

#[tauri::command]
pub fn clear_history(app: AppHandle, portal: State<'_, Portal>) {
    portal.lock().clips.clear();
    changed(&app);
}

/// Copies the extension to a folder and shows it, ready to drag into Chrome.
#[tauri::command]
pub fn set_up_chrome(app: AppHandle) -> Reply<()> {
    let dir = chrome::install_extension(&app).map_err(show)?;
    app.opener()
        .reveal_item_in_dir(&dir)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_workspace(app: AppHandle, portal: State<'_, Portal>, id: u64) -> Reply<()> {
    let needs_chrome = portal.lock().open_workspace(id);
    changed(&app);
    if needs_chrome {
        chrome::launch().map_err(show)?;
    }
    Ok(())
}

#[tauri::command]
pub fn dismiss_workspace(app: AppHandle, portal: State<'_, Portal>, id: u64) {
    portal.lock().workspaces.retain(|w| w.id != id);
    changed(&app);
}

#[tauri::command]
pub fn set_shares_tabs(app: AppHandle, portal: State<'_, Portal>, share: bool) -> Reply<()> {
    node(&portal)?.set_shares_tabs(share).map_err(show)?;
    changed(&app);
    Ok(())
}

#[tauri::command]
pub fn set_stores_online(app: AppHandle, portal: State<'_, Portal>, store: bool) -> Reply<()> {
    node(&portal)?.set_stores_online(store).map_err(show)?;
    changed(&app);
    Ok(())
}

/// Opens the page with the newest installers.
#[tauri::command]
pub fn open_downloads(app: AppHandle) -> Reply<()> {
    open_page(&app, "/releases/latest")
}

/// Opens a form for describing a problem, and shows the log files.
#[tauri::command]
pub fn report_problem(app: AppHandle) -> Reply<()> {
    let logs = app.path().app_log_dir().map_err(|e| e.to_string())?;
    if let Some(Ok(log)) = std::fs::read_dir(&logs).ok().and_then(|mut d| d.next()) {
        let _ = app.opener().reveal_item_in_dir(log.path());
    }
    let about = format!(
        "%0A%0APortal%20{}%20on%20{}%20{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    open_page(&app, &format!("/issues/new?body={about}"))
}

fn open_page(app: &AppHandle, path: &str) -> Reply<()> {
    let url = format!("https://github.com/darshanvinay/portal{path}");
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Opens tabs that were open on another device: one tab, one window or all.
#[tauri::command]
pub fn open_saved_tabs(
    app: AppHandle,
    portal: State<'_, Portal>,
    device: String,
    window: Option<usize>,
    tab: Option<usize>,
) -> Reply<()> {
    let (from, tabs) = state::saved_tabs(&node(&portal)?, &device, window, tab).map_err(show)?;
    let id = portal.lock().receive(from, tabs);
    open_workspace(app, portal, id)
}

/// Lets the user pick files, which are then treated like dropped ones.
#[tauri::command]
pub fn choose_files(app: AppHandle) {
    let chosen = app.clone();
    app.dialog().file().pick_files(move |files| {
        let paths = files.into_iter().flatten();
        let paths: Vec<_> = paths.filter_map(|f| f.into_path().ok()).collect();
        if !paths.is_empty() {
            // The answer arrives outside the async runtime, which sending needs.
            tauri::async_runtime::spawn(async move { state::choose(&chosen, paths) });
        }
    });
}

/// Sends the chosen files to a device, or forgets them if there is no device.
#[tauri::command]
pub async fn send_chosen(
    app: AppHandle,
    portal: State<'_, Portal>,
    device: Option<String>,
) -> Reply<()> {
    let node = node(&portal)?;
    let paths = std::mem::take(&mut portal.lock().chosen);
    changed(&app);
    if let Some(device) = device {
        let id = device.parse().map_err(|_| "unknown device".to_string())?;
        node.send_files(id, paths).map_err(show)?;
    }
    Ok(())
}

#[tauri::command]
pub fn cancel_transfer(portal: State<'_, Portal>, id: u64) -> Reply<()> {
    node(&portal)?.cancel_transfer(id);
    Ok(())
}

/// Shows a received file in Finder or File Explorer.
#[tauri::command]
pub fn show_transfer(app: AppHandle, portal: State<'_, Portal>, id: u64) -> Reply<()> {
    let path = (portal.lock().transfers.iter())
        .find(|t| t.id == id)
        .and_then(|t| match &t.state {
            TransferState::Done(saved) => saved.first().cloned(),
            _ => None,
        })
        .ok_or("That file is no longer listed.")?;
    if !path.exists() {
        return Err("That file was moved or deleted.".into());
    }
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn clear_transfers(app: AppHandle, portal: State<'_, Portal>) {
    portal.lock().transfers.retain(state::running);
    changed(&app);
}

#[tauri::command]
pub fn starts_at_login(app: AppHandle) -> Reply<bool> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_starts_at_login(app: AppHandle, on: bool) -> Reply<()> {
    let login = app.autolaunch();
    if on { login.enable() } else { login.disable() }.map_err(|e| e.to_string())
}

fn node(portal: &Portal) -> Reply<Node> {
    portal
        .lock()
        .node
        .clone()
        .ok_or("Portal is still starting".into())
}

fn show(e: anyhow::Error) -> String {
    capitalized(&format!("{e:#}"))
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
