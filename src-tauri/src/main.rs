// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#![allow(unexpected_cfgs)] // the objc macros probe a cfg this crate does not declare

mod control;
mod display;
mod log;
mod media;
mod power;
mod server;
mod state;
mod sync;
mod update;

use tauri::Manager;

#[tauri::command]
fn get_state(app: tauri::AppHandle) -> serde_json::Value {
    state::state_json(&app)
}

// Async on purpose: sync commands run on the main thread, and creating a
// webview window there (LaunchOutput) deadlocks WebView2 initialization on
// Windows — the documented symptom is a permanently white output window.
// Commands are queued to one worker thread, which also keeps them in order.
#[tauri::command]
async fn dispatch(app: tauri::AppHandle, command: state::Command) {
    state::dispatch(&app, command);
}

fn main() {
    tauri::Builder::default()
        .manage(state::Shared::new())
        .on_window_event(|ev| {
            let app = ev.window().app_handle();
            match (ev.window().label(), ev.event()) {
                // Closing the control window quits the whole app (without
                // this the output window and the web server keep the process
                // alive headless) — but never by accident mid-show: with a
                // clip loaded the app asks first.
                ("control", tauri::WindowEvent::CloseRequested { api, .. }) => {
                    api.prevent_close();
                    state::submit(&app, state::Command::RequestQuit, state::Source::Local);
                }
                ("output", tauri::WindowEvent::Destroyed) => {
                    std::thread::spawn(move || state::output_window_changed(&app, false));
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![get_state, dispatch])
        .setup(|app| {
            let handle = app.handle();
            if let Some(dir) = handle.path_resolver().app_log_dir() {
                log::init(dir);
            }
            state::set_version(&handle);
            log::line(
                "app",
                &format!("AVPlayback {} started", handle.package_info().version),
            );
            display::init(&handle);
            state::load(&handle);
            state::apply_env_overrides(&handle);
            state::start_saver(handle.clone());
            state::start_dispatcher(handle.clone());
            power::keep_awake();
            // Monitor enumeration blocks on the event loop, which hasn't
            // started yet inside setup — do startup work off-thread.
            tauri::async_runtime::spawn(async move {
                let h = handle.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || state::refresh_system(&h)).await;
                server::restart(handle.clone());
                control::start(handle.clone());
                sync::start(handle.clone());
                display::start_watch(handle.clone());
                media::probe_pending(handle.clone());
                state::broadcast(&handle);
                // Look for a newer version quietly; nothing is offered or
                // installed unless the operator asks.
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                update::check(handle, false);
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
