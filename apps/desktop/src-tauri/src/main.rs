// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chrome;
mod commands;
mod state;

use tauri::{
    AppHandle, DragDropEvent, LogicalSize, Manager, RunEvent, WindowEvent,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};

use tauri_plugin_autostart::MacosLauncher;

use tracing_subscriber::{EnvFilter, fmt, prelude::*};

use state::Portal;

/// Passed when Portal starts at login, to keep the window out of the way.
const IN_BACKGROUND: &str = "--background";

fn main() {
    // Chrome starts this same program to reach the running app.
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        chrome::run_bridge();
        return;
    }

    // A named profile runs a separate copy of Portal, for testing on one computer.
    let profile = std::env::var("PORTAL_PROFILE").ok();
    let mut builder = tauri::Builder::default();
    if profile.is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_window(app)
        }));
    }

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![IN_BACKGROUND]),
        ))
        .manage(Portal::default())
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::create_link,
            commands::create_code,
            commands::cancel_link,
            commands::copy,
            commands::pair,
            commands::answer_pair_request,
            commands::start_nearby,
            commands::stop_nearby,
            commands::pair_nearby,
            commands::remove_device,
            commands::set_paused,
            commands::clear_history,
            commands::set_up_chrome,
            commands::open_workspace,
            commands::dismiss_workspace,
            commands::set_shares_tabs,
            commands::set_stores_online,
            commands::open_saved_tabs,
            commands::open_downloads,
            commands::report_problem,
            commands::choose_files,
            commands::send_chosen,
            commands::cancel_transfer,
            commands::show_transfer,
            commands::clear_transfers,
            commands::starts_at_login,
            commands::set_starts_at_login,
        ])
        .setup(move |app| {
            keep_log(app.handle());
            fit_screen(app.handle());
            build_tray(app.handle())?;
            if !std::env::args().any(|a| a == IN_BACKGROUND) {
                show_window(app.handle());
            }
            let app = app.handle().clone();
            tauri::async_runtime::spawn(state::start(app, profile));
            Ok(())
        })
        // Closing the window keeps Portal running, so that sync continues.
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
                // The window looks again when it is next used.
                if let Some(node) = &window.state::<Portal>().lock().node {
                    node.stop_nearby();
                }
            }
            WindowEvent::Focused(true) => state::refresh_tabs(window.app_handle()),
            WindowEvent::DragDrop(event) => dragged(window.app_handle(), event),
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("Portal could not start")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = event {
                show_window(app);
            }
            if let RunEvent::Exit = event {
                tauri::async_runtime::block_on(state::stop(app));
            }
        });
}

/// Writes warnings to a file, for when a user reports a problem. It holds
/// neither copied text nor the addresses of web pages.
fn keep_log(app: &AppHandle) {
    let file = app.path().app_log_dir().ok().and_then(|dir| {
        tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("portal")
            .filename_suffix("log")
            .max_log_files(5)
            .build(dir)
            .ok()
    });
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        "warn,iroh::address_lookup=error,portal_core=info,portal_desktop=info".into()
    });
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer())
        .with(file.map(|f| fmt::layer().with_ansi(false).with_writer(f)))
        .init();
    tracing::info!("Portal {} started", env!("CARGO_PKG_VERSION"));
}

/// Makes the window shorter on small screens, where its foot would be out of
/// reach. Windows often enlarges everything, which makes screens smaller still.
fn fit_screen(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let (Ok(Some(monitor)), Ok(size)) = (window.primary_monitor(), window.outer_size()) else {
        return;
    };
    let scale = monitor.scale_factor();
    let room = monitor.work_area().size.to_logical::<f64>(scale);
    let size = size.to_logical::<f64>(scale);
    if size.height > room.height {
        let size = LogicalSize::new(size.width.min(room.width), room.height - 40.0);
        let _ = window.set_size(size);
        let _ = window.center();
    }
}

fn dragged(app: &AppHandle, event: &DragDropEvent) {
    let dragging = match event {
        DragDropEvent::Enter { paths, .. } => !paths.is_empty(),
        DragDropEvent::Leave => false,
        DragDropEvent::Drop { paths, .. } if !paths.is_empty() => {
            let (app, paths) = (app.clone(), paths.clone());
            // Sending needs the async runtime.
            tauri::async_runtime::spawn(async move { state::choose(&app, paths) });
            return;
        }
        _ => return,
    };
    app.state::<Portal>().lock().dragging = dragging;
    state::changed(app);
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Portal", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Portal", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::new()
        .tooltip("Portal")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_window(app),
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
