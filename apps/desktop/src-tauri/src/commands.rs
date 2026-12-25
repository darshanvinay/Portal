//! What the window can ask for. `src/portal.ts` is the other half.

use portal_core::{clipboard, node::Node};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::state::{Clip, Portal, changed};

type Reply<T> = Result<T, String>;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    error: Option<String>,
    ready: bool,
    name: String,
    devices: Vec<Device>,
    pair_request: Option<String>,
    paused: bool,
    clipboard_error: Option<String>,
    clips: Vec<Clip>,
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
        pair_request: inner.pair_request.as_ref().map(|r| r.name.clone()),
        paused: inner.paused(),
        clipboard_error: inner.clipboard_error.clone(),
        clips: inner.clips.iter().cloned().collect(),
    })
}

#[tauri::command]
pub async fn create_link(portal: State<'_, Portal>) -> Reply<String> {
    node(&portal)?.create_link().await.map_err(show)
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

#[tauri::command]
pub async fn pair(portal: State<'_, Portal>, link: String) -> Reply<String> {
    node(&portal)?.pair(&link).await.map_err(show)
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

fn node(portal: &Portal) -> Reply<Node> {
    portal
        .lock()
        .node
        .clone()
        .ok_or("Portal is still starting".into())
}

fn show(e: anyhow::Error) -> String {
    let text = format!("{e:#}");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}
