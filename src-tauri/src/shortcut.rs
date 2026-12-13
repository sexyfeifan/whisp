use crate::settings::AppSettings;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut, ShortcutState};

static SHORTCUT_PROCESSING: AtomicBool = AtomicBool::new(false);
static LAST_SHORTCUT_TIME: AtomicU64 = AtomicU64::new(0);
static HOTKEY_CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
static REGISTERED_RECORDING_SHORTCUTS: LazyLock<Mutex<HashSet<Shortcut>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
const DEBOUNCE_MS: u64 = 500;

pub fn supported() -> bool {
    #[cfg(target_os = "linux")]
    return !crate::paste::is_wayland() && std::env::var_os("DISPLAY").is_some();
    #[cfg(not(target_os = "linux"))]
    true
}

fn effective_shortcut(shortcut: &str) -> &str {
    if cfg!(target_os = "linux") && shortcut.is_empty() {
        "Ctrl+Alt+Space"
    } else {
        shortcut
    }
}

fn parse_shortcut(shortcut: &str) -> Result<Option<Shortcut>, String> {
    if shortcut.is_empty() {
        return Ok(None);
    }
    let parsed = shortcut
        .parse::<Shortcut>()
        .map_err(|error| format!("Invalid recording shortcut '{shortcut}': {error}"))?;
    if parsed.key == Code::Escape && parsed.mods.is_empty() {
        return Err("Escape is reserved for cancelling a recording.".into());
    }
    Ok(Some(parsed))
}

fn legacy_shortcut(settings: &AppSettings) -> &str {
    if settings.global_hotkey_enabled {
        &settings.global_hotkey
    } else {
        ""
    }
}

pub fn trigger_recording(app: &AppHandle) {
    if crate::hotkey::is_paused() {
        return;
    }
    let now = HOTKEY_CLOCK.elapsed().as_millis() as u64 + 1;
    let last = LAST_SHORTCUT_TIME.load(Ordering::SeqCst);
    if (last != 0 && now.saturating_sub(last) < DEBOUNCE_MS)
        || LAST_SHORTCUT_TIME
            .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        || SHORTCUT_PROCESSING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }

    log::info!("Recording shortcut triggered");
    let handle = app.clone();
    std::thread::spawn(move || {
        if !crate::hotkey::is_paused() {
            crate::toggle_recording(&handle);
        }
        SHORTCUT_PROCESSING.store(false, Ordering::SeqCst);
    });
}

fn register_recording_shortcut(app: &AppHandle, shortcut: Shortcut) -> Result<(), String> {
    if app.global_shortcut().is_registered(shortcut) {
        return Err(format!("Recording shortcut '{shortcut}' is already in use."));
    }
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                trigger_recording(app);
            }
        })
        .map_err(|error| format!("Could not register recording shortcut '{shortcut}': {error}"))
}

/// Restore each available binding independently, including legacy configurations.
pub fn register_saved_shortcuts(app: &AppHandle, settings: &AppSettings) -> Result<(), String> {
    if !supported() {
        return Ok(());
    }
    let mut registered = REGISTERED_RECORDING_SHORTCUTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut errors = Vec::new();
    for value in [effective_shortcut(&settings.shortcut), legacy_shortcut(settings)] {
        match parse_shortcut(value) {
            Ok(Some(shortcut)) if !registered.contains(&shortcut) => match register_recording_shortcut(app, shortcut) {
                Ok(()) => {
                    registered.insert(shortcut);
                }
                Err(error) => errors.push(error),
            },
            Ok(_) => {}
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShortcutChange {
    Register(Shortcut),
    Unregister(Shortcut),
}

impl ShortcutChange {
    fn reverse(self) -> Self {
        match self {
            Self::Register(shortcut) => Self::Unregister(shortcut),
            Self::Unregister(shortcut) => Self::Register(shortcut),
        }
    }

    fn apply(self, app: &AppHandle, registered: &mut HashSet<Shortcut>) -> Result<(), String> {
        match self {
            Self::Register(shortcut) => {
                register_recording_shortcut(app, shortcut)?;
                registered.insert(shortcut);
            }
            Self::Unregister(shortcut) => {
                app.global_shortcut()
                    .unregister(shortcut)
                    .map_err(|error| format!("Could not unregister recording shortcut '{shortcut}': {error}"))?;
                registered.remove(&shortcut);
            }
        }
        Ok(())
    }
}

fn change_registrations(
    previous: &HashSet<Shortcut>,
    next: &HashSet<Shortcut>,
    mut apply: impl FnMut(ShortcutChange) -> Result<(), String>,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut completed = Vec::new();
    // Keep working bindings in place until each replacement is registered.
    let mut changes = next
        .difference(previous)
        .copied()
        .map(ShortcutChange::Register)
        .chain(previous.difference(next).copied().map(ShortcutChange::Unregister));
    let result = changes
        .try_for_each(|change| {
            apply(change)?;
            completed.push(change);
            Ok(())
        })
        .and_then(|()| save());

    if result.is_err() {
        for change in completed.into_iter().rev() {
            if let Err(error) = apply(change.reverse()) {
                log::error!("Could not restore the previous recording shortcut: {error}");
            }
        }
    }
    result
}

pub fn pause_recording_shortcuts(app: &AppHandle) -> Result<(), String> {
    crate::hotkey::pause();
    if !supported() {
        return Ok(());
    }
    let mut registered = REGISTERED_RECORDING_SHORTCUTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let result = change_registrations(
        &registered.clone(),
        &HashSet::new(),
        |change| change.apply(app, &mut registered),
        || Ok(()),
    );
    if result.is_err() {
        crate::hotkey::resume();
    }
    result
}

pub fn resume_recording_shortcuts(app: &AppHandle, settings: &AppSettings) -> Result<(), String> {
    let result = register_saved_shortcuts(app, settings);
    crate::hotkey::resume();
    result
}

fn update_recording_shortcut(
    app: &AppHandle,
    previous: &str,
    requested: &str,
    other: &str,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !supported() {
        // Preserve imported preferences for use in a supported desktop session.
        return save();
    }
    let requested = parse_shortcut(requested)?;
    let mut registered = REGISTERED_RECORDING_SHORTCUTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let previous_shortcut = parse_shortcut(previous).ok().flatten();
    let other = parse_shortcut(other).ok().flatten();
    let mut next = registered.clone();
    if let Some(shortcut) = previous_shortcut.filter(|shortcut| Some(*shortcut) != other) {
        next.remove(&shortcut);
    }
    next.extend(requested);

    change_registrations(
        &registered.clone(),
        &next,
        |change| change.apply(app, &mut registered),
        save,
    )
}

pub fn update_primary_shortcut(
    app: &AppHandle,
    settings: &AppSettings,
    requested: &str,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    update_recording_shortcut(
        app,
        effective_shortcut(&settings.shortcut),
        effective_shortcut(requested),
        legacy_shortcut(settings),
        save,
    )
}

pub fn update_legacy_shortcut(
    app: &AppHandle,
    settings: &AppSettings,
    requested: &str,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    update_recording_shortcut(
        app,
        legacy_shortcut(settings),
        requested,
        effective_shortcut(&settings.shortcut),
        save,
    )
}

/// Register Escape key handler (only while recording).
pub fn register_escape(app_handle: &AppHandle) {
    if !supported() {
        return;
    }
    let escape: Shortcut = match "Escape".parse() {
        Ok(s) => s,
        Err(_) => return,
    };
    let handle = app_handle.clone();
    let _ = app_handle
        .global_shortcut()
        .on_shortcut(escape, move |_app, _shortcut, event| {
            if event.state == ShortcutState::Released {
                log::info!("Escape triggered");
                let h = handle.clone();
                std::thread::spawn(move || {
                    crate::cancel_recording(&h);
                });
            }
        });
}

/// Unregister Escape key handler (when recording stops).
pub fn unregister_escape(app_handle: &AppHandle) {
    if !supported() {
        return;
    }
    if let Ok(escape) = "Escape".parse::<Shortcut>() {
        let _ = app_handle.global_shortcut().unregister(escape);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unmodified_escape_is_reserved_for_cancelling_recording() {
        assert!(parse_shortcut("Escape").is_err());
        assert_eq!(
            parse_shortcut("Ctrl+Escape").unwrap(),
            Some("Ctrl+Escape".parse().unwrap())
        );
    }

    #[test]
    fn conflicting_replacement_keeps_the_old_registration_without_saving() {
        let old = "Control+Shift+R".parse().unwrap();
        let occupied = "Alt+Shift+L".parse().unwrap();
        let mut requested_changes = Vec::new();

        let result = change_registrations(
            &HashSet::from([old]),
            &HashSet::from([occupied]),
            |change| {
                requested_changes.push(change);
                Err("in use".into())
            },
            || panic!("a conflicting shortcut must not be saved"),
        );

        assert_eq!(result, Err("in use".into()));
        assert_eq!(requested_changes, [ShortcutChange::Register(occupied)]);
    }

    #[test]
    fn failed_settings_write_restores_the_old_registration() {
        let old = "Control+Shift+R".parse().unwrap();
        let replacement = "Alt+Shift+L".parse().unwrap();
        let previous = HashSet::from([old]);
        let mut active = previous.clone();

        let result = change_registrations(
            &previous,
            &HashSet::from([replacement]),
            |change| {
                match change {
                    ShortcutChange::Register(shortcut) => assert!(active.insert(shortcut)),
                    ShortcutChange::Unregister(shortcut) => assert!(active.remove(&shortcut)),
                }
                Ok(())
            },
            || Err("disk unavailable".into()),
        );

        assert_eq!(result, Err("disk unavailable".into()));
        assert_eq!(active, previous);
    }

    #[test]
    fn aliases_for_the_same_shortcut_do_not_change_the_registration() {
        let previous = "Ctrl+Alt+R".parse().unwrap();
        let replacement = "Control+Option+KeyR".parse().unwrap();

        assert!(change_registrations(
            &HashSet::from([previous]),
            &HashSet::from([replacement]),
            |_| panic!("the effective shortcut did not change"),
            || Ok(()),
        )
        .is_ok());
    }
}
