// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chrome;
mod commands;
mod state;

use tauri::{
    AppHandle, Manager, RunEvent, WindowEvent,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};

use state::Portal;

fn main() {
    // Chrome starts this same program to reach the running app.
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        chrome::run_bridge();
        return;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,portal_core=info".into()),
        )
        .init();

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
        .manage(Portal::default())
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::create_link,
            commands::cancel_link,
            commands::copy,
            commands::pair,
            commands::answer_pair_request,
            commands::remove_device,
            commands::set_paused,
            commands::clear_history,
            commands::set_up_chrome,
            commands::open_workspace,
            commands::dismiss_workspace,
        ])
        .setup(move |app| {
            build_tray(app.handle())?;
            let app = app.handle().clone();
            tauri::async_runtime::spawn(state::start(app, profile));
            Ok(())
        })
        // Closing the window keeps Portal running, so that sync continues.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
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
