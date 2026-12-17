//! Updates are never offered at launch: a prompt on a show machine at call
//! time is a hazard, and updating one deck of a pair breaks sync. The app
//! looks quietly and shows a line in Advanced Settings; installing is a
//! button the operator presses.

use tauri::{AppHandle, Manager};

use crate::state::{self, Shared};

fn set(app: &AppHandle, status: &str, version: Option<String>, detail: Option<String>) {
    {
        let shared = app.state::<Shared>();
        let mut st = shared.st();
        st.update.status = status.to_string();
        if version.is_some() || status != "installing" {
            st.update.version = version;
        }
        st.update.detail = detail;
    }
    state::broadcast(app);
}

/// Look for a newer release. `manual` = the operator pressed the button, so
/// failures are worth showing; the quiet launch-time check stays quiet.
pub fn check(app: AppHandle, manual: bool) {
    tauri::async_runtime::spawn(async move {
        if manual {
            set(&app, "checking", None, None);
        }
        match tauri::updater::builder(app.clone()).check().await {
            Ok(u) if u.is_update_available() => {
                let v = u.latest_version().to_string();
                crate::log::line("update", &format!("version {v} is available"));
                set(&app, "available", Some(v), u.body().cloned());
            }
            Ok(_) => set(&app, "current", None, None),
            Err(e) => {
                crate::log::line("update", &format!("check failed: {e}"));
                if manual {
                    set(&app, "error", None, Some(e.to_string()));
                }
            }
        }
    });
}

/// Download and install the update found by `check`; a second press once it
/// is installed restarts the app.
pub fn install(app: AppHandle) {
    let status = app.state::<Shared>().st().update.status.clone();
    if status == "ready" {
        state::save_now(&app);
        app.restart();
        return;
    }
    if status != "available" {
        return;
    }
    tauri::async_runtime::spawn(async move {
        set(&app, "installing", None, None);
        let result = match tauri::updater::builder(app.clone()).check().await {
            Ok(u) if u.is_update_available() => u.download_and_install().await,
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => {
                crate::log::line("update", "installed; restart to finish");
                set(&app, "ready", None, None);
            }
            Err(e) => {
                crate::log::line("update", &format!("install failed: {e}"));
                set(&app, "error", None, Some(e.to_string()));
            }
        }
    });
}
