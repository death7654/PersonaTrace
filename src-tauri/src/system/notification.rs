use crate::storage::database;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};
use win32_notif::{
    NotificationActivatedEventHandler, NotificationBuilder,
    handler::ToastActivatedArgs,
    notification::{
        actions::ActionButton,
        visual::{Text, text::HintStyle},
    },
    notifier::ToastsNotifier,
};

/// Must match `identifier` in tauri.conf.json, which the installer puts on the Start menu shortcut.
const APP_ID: &str = "com.robin.PersonaTrace";
const GROUP: &str = "readme";

/// Tells Windows about APP_ID. Toasts from an ID it doesn't know are dropped without any
/// error, and builds that weren't installed (such as `tauri dev`) have no shortcut to do this.
pub fn register() {
    let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    let result = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(path)
        .and_then(|(key, _)| key.set_value("DisplayName", &"PersonaTrace"));
    if let Err(e) = result {
        database::log_error(&format!("notification registration: {e}"));
    }
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHQueryUserNotificationState(state: *mut i32) -> i32;
}

static QUIET_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// Holds suggestions back for a while (from the tray menu). Forgotten when the app restarts.
pub fn quiet_for(time: Duration) {
    *QUIET_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + time);
}

/// True while snoozed, or during a full-screen app, game or presentation.
pub fn busy() -> bool {
    let until = *QUIET_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    if until.map_or(false, |t| Instant::now() < t) {
        return true;
    }
    let mut state = 0;
    // 2 = full screen, 3 = full-screen Direct3D, 4 = presentation mode
    unsafe { SHQueryUserNotificationState(&mut state) == 0 && matches!(state, 2..=4) }
}

/// Records why a notification could not be sent, instead of failing silently.
fn logged<T, E: std::fmt::Debug>(result: Result<T, E>) -> Option<T> {
    result
        .map_err(|e| database::log_error(&format!("notification: {e:?}")))
        .ok()
}

/// Shows a Yes/No notification and waits up to `wait` for a button. It stays in the
/// notification centre, with working buttons, for that long and is then removed.
pub fn create_notification(
    tag: &str,
    text: &str,
    body: &str,
    wait: Duration,
) -> Option<ToastActivatedArgs> {
    let (tx, rx) = mpsc::channel();
    let notifier = logged(ToastsNotifier::new(Some(APP_ID)))?;

    let notif = NotificationBuilder::new()
        .visual(
            Text::create(0, text)
                .with_align_center(true)
                .with_style(HintStyle::Title),
        )
        .visual(
            Text::create_binded(1, "desc")
                .with_align_center(true)
                .with_style(HintStyle::Body),
        )
        .value("desc", body)
        .with_expiry(wait)
        .action(ActionButton::create("Yes"))
        .action(ActionButton::create("No"))
        .on_activated(NotificationActivatedEventHandler::new(move |_notif, data| {
            if let Some(args) = data {
                let _ = tx.send(args.clone());
            }
            Ok(())
        }))
        .build(0, &notifier, tag, GROUP);
    let notif = logged(notif)?;

    logged(notif.show())?;

    // `notif` must stay alive while we wait, or clicks in the notification centre are lost.
    let answer = rx.recv_timeout(wait).ok();
    if answer.is_none() {
        // nothing is listening after this, so don't leave dead buttons behind
        if let Ok(history) = notifier.manager() {
            let _ = history.remove_notification(tag, GROUP, APP_ID);
        }
    }
    answer
}

/// A plain notification with no buttons that does not wait for a reply.
pub fn show_info(text: &str, body: &str) {
    let Some(notifier) = logged(ToastsNotifier::new(Some(APP_ID))) else {
        return;
    };
    let built = NotificationBuilder::new()
        .visual(Text::create(0, text).with_style(HintStyle::Title))
        .visual(Text::create_binded(1, "desc").with_style(HintStyle::Body))
        .value("desc", body)
        .build(0, &notifier, "02", GROUP);
    if let Some(n) = logged(built) {
        logged(n.show());
    }
}
