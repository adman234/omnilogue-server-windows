//! Self-update through the Tauri updater: a signed NSIS installer and a
//! `latest-server-tray.json` manifest on this project's GitHub releases.

use crate::{config, state, tray};
use std::time::Duration;
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::{Update, UpdaterExt};

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Checks shortly after startup and then daily, if enabled in the settings.
/// A new version always shows in the tray menu; it is announced with a dialog
/// once per run only when "Notify me when an update is available" is on.
pub(crate) fn start_background_checks(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK_DELAY);
        loop {
            let enabled = config::load_or_create(&state(&app).config_dir)
                .map_or(true, |(c, _)| c.check_for_updates);
            if enabled {
                check(&app, false);
            }
            std::thread::sleep(CHECK_INTERVAL);
        }
    });
}

/// Looks for a newer version. `interactive` is true when the user asked, so
/// "no update" and errors are reported too. Blocks; call off the main thread.
pub(crate) fn check(app: &AppHandle, interactive: bool) {
    let current = tray::version(app);
    match find_update(app) {
        Ok(Some(update)) => {
            let new_version = update.version;
            let already_announced = state(app)
                .found_version
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace(new_version.clone())
                .is_some_and(|old| old == new_version);
            if interactive || (!already_announced && notify_enabled(app)) {
                let install = app
                    .dialog()
                    .message(format!(
                        "Version {new_version} is available. You have {current}.\n\n\
                         Installing stops the server for a moment and restarts it."
                    ))
                    .title("Omnilogue Server update")
                    .kind(MessageDialogKind::Info)
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "Install now".into(),
                        "Later".into(),
                    ))
                    .blocking_show();
                if install {
                    install_latest(app);
                }
            }
        }
        Ok(None) => {
            if interactive {
                report_up_to_date(app);
            }
        }
        Err(e) => {
            log::warn!("update check failed: {e}");
            if interactive {
                report_check_failed(app, &e);
            }
        }
    }
}

/// Fetches the update manifest and shows the result in the tray menu.
fn find_update(app: &AppHandle) -> tauri_plugin_updater::Result<Option<Update>> {
    let update = tauri::async_runtime::block_on(async { app.updater()?.check().await })?;
    tray::show_update(app, update.as_ref().map(|u| u.version.as_str()));
    Ok(update)
}

/// Downloads and installs the latest version. It checks again first: the
/// download link and signature from an earlier check may be out of date, which
/// would install an older version or fail the signature check. The server is
/// stopped only after the download succeeds, because the installer has to
/// replace its exe. The installer restarts the app when it finishes.
pub(crate) fn install_latest(app: &AppHandle) {
    let update = match find_update(app) {
        Ok(Some(update)) => update,
        Ok(None) => return report_up_to_date(app),
        Err(e) => {
            log::warn!("update check failed: {e}");
            return report_check_failed(app, &e);
        }
    };
    let bytes = match tauri::async_runtime::block_on(update.download(|_, _| {}, || {})) {
        Ok(bytes) => bytes,
        Err(e) => {
            message(
                app,
                MessageDialogKind::Error,
                &format!("Could not download the update:\n{e}"),
            );
            return;
        }
    };
    state(app).supervisor.shutdown();
    // On Windows this starts the installer and exits the app.
    if let Err(e) = update.install(bytes) {
        message(
            app,
            MessageDialogKind::Error,
            &format!("Could not install the update:\n{e}\n\nOmnilogue Server will restart."),
        );
        app.restart();
    }
}

fn report_up_to_date(app: &AppHandle) {
    let current = tray::version(app);
    message(
        app,
        MessageDialogKind::Info,
        &format!("You have the latest version ({current})."),
    );
}

fn report_check_failed(app: &AppHandle, error: &tauri_plugin_updater::Error) {
    message(
        app,
        MessageDialogKind::Error,
        &format!("Could not check for updates:\n{error}"),
    );
}

fn notify_enabled(app: &AppHandle) -> bool {
    config::load_or_create(&state(app).config_dir).is_ok_and(|(c, _)| c.notify_updates)
}

fn message(app: &AppHandle, kind: MessageDialogKind, text: &str) {
    app.dialog()
        .message(text)
        .title("Omnilogue Server")
        .kind(kind)
        .blocking_show();
}
