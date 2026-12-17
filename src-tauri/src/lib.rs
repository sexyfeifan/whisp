#![allow(dead_code, clippy::unnecessary_literal_unwrap)]
mod commands;
mod cost;
mod diarization;
mod history;
mod hotkey;
mod local_transcription;
pub mod log_buffer;
pub mod paste;
mod permissions;
mod plugin;
mod polish;
mod postprocess;
mod recorder;
mod retry_audio;
mod settings;
mod shortcut;
mod sound;
mod streaming;
mod summary;
mod sync;
mod transcribe;
mod transcription_task;
mod translate;
mod tray;
mod whisper;

use history::{HistoryManager, NewHistoryEntry, STATUS_FAILED, STATUS_SUCCESS};
use recorder::{audio_rms, encode_wav, is_mostly_silent, trim_silence, AudioRecorder};

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, Listener, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

const AUTOSTART_ARG: &str = "--from-autostart";

fn is_autostart_launch<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().any(|arg| arg.as_ref() == AUTOSTART_ARG)
}

#[cfg(test)]
mod startup_tests {
    use super::{is_autostart_launch, AUTOSTART_ARG};

    #[test]
    fn manual_launch_is_not_treated_as_autostart() {
        assert!(!is_autostart_launch(["/Applications/Whisp.app/Contents/MacOS/whisp"]));
    }

    #[test]
    fn autostart_flag_is_detected_in_any_position() {
        assert!(is_autostart_launch([
            "/Applications/Whisp.app/Contents/MacOS/whisp",
            "--some-other-flag",
            AUTOSTART_ARG,
        ]));
    }

    #[test]
    fn similar_but_invalid_flag_does_not_hide_manual_launch() {
        assert!(!is_autostart_launch(["--from-autostart-disabled"]));
    }
}

// Note: The `unwrap_or_else(|e| e.into_inner())` pattern is used throughout
// this codebase to recover poisoned Mutex guards. While this means we continue
// with potentially inconsistent state after a panic, all writes are idempotent
// (settings overwrites, history DB transactions) so the risk is minimal.
// Panics that poison Mutexes are logged at the point of occurrence.

/// Recursively copy a directory (fallback when rename() fails across filesystems).
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            std::fs::copy(&src_path, &dst_path)?;
        } else {
            return Err(std::io::Error::other("Legacy data contains a non-regular file"));
        }
    }
    Ok(())
}

/// Ensures the nanowhisper → whisp migration runs exactly once across threads.
static DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// ~/.whisp/ (migrated from ~/.nanowhisper/)
/// Migration is protected by OnceLock to avoid TOCTOU races on first launch.
pub fn data_dir() -> PathBuf {
    DATA_DIR
        .get_or_init(|| resolve_data_dir(&dirs::home_dir().expect("Cannot determine home directory")))
        .clone()
}

fn resolve_data_dir(home: &Path) -> PathBuf {
    let new_dir = home.join(".whisp");
    let old_dir = home.join(".nanowhisper");

    if new_dir.exists() || !old_dir.exists() {
        return new_dir;
    }
    if let Err(error) = std::fs::rename(&old_dir, &new_dir) {
        log::warn!("Could not rename legacy data directory: {error}");
        let copy = (|| -> std::io::Result<()> {
            let staging = tempfile::Builder::new().prefix(".whisp-migration-").tempdir_in(home)?;
            let staged_data = staging.path().join("data");
            copy_dir_recursive(&old_dir, &staged_data)?;
            std::fs::rename(staged_data, &new_dir)
        })();
        if let Err(error) = copy {
            log::warn!("Could not copy legacy data directory, using the existing directory: {error}");
            return old_dir;
        }
    }
    log::info!("Migrated data directory from ~/.nanowhisper to ~/.whisp");
    new_dir
}

pub(crate) fn write_json_atomically(path: &Path, value: &impl serde::Serialize) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Missing parent directory"))?;
    std::fs::create_dir_all(parent)?;
    let file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(file.as_file(), value)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

// Named constants
const OVERLAY_WIDTH: f64 = 420.0;
const OVERLAY_HEIGHT: f64 = 80.0;
const OVERLAY_BOTTOM_OFFSET: f64 = 80.0;
const SILENCE_TRIM_THRESHOLD: f32 = 0.015;
const SILENCE_TRIM_PADDING_MS: u32 = 400;
const MIN_TRANSCRIBE_MS: i64 = 100;

// Pending audio for waveform preview flow.
// When preview mode is enabled, recording stops here instead of auto-transcribing.
// The user sees a waveform preview and can confirm or discard.
static PENDING_AUDIO: std::sync::OnceLock<Mutex<Option<PendingAudio>>> = std::sync::OnceLock::new();

struct PendingAudio {
    wav_data: Vec<u8>,
    samples: Vec<f32>,
    sample_rate: u32,
    duration_ms: i64,
    session: RecordingSession,
}

// Own the recording and its overlay through capture, preview, and delivery.
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
static CAPTURE_SESSION: Mutex<Option<RecordingSession>> = Mutex::new(None);
static TRANSCRIPTION: transcription_task::TranscriptionTask = transcription_task::TranscriptionTask::new();

struct RecordingSession {
    recorded_at: i64,
    paste_target: Option<paste::PasteTarget>,
    streaming_active: Arc<Mutex<bool>>,
    local_only: bool,
}

impl RecordingSession {
    fn begin(settings: &settings::AppSettings) -> Option<Self> {
        SESSION_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Self {
            recorded_at: chrono::Utc::now().timestamp(),
            paste_target: if settings.auto_paste_enabled {
                paste::PasteTarget::capture()
            } else {
                None
            },
            streaming_active: Arc::new(Mutex::new(true)),
            local_only: settings.transcription_use_local_model,
        })
    }

    fn stop_streaming(&self) {
        *self.streaming_active.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        self.stop_streaming();
        SESSION_ACTIVE.store(false, Ordering::Release);
    }
}

fn tr(ui_language: &str, zh: &str, en: &str, ja: &str, ko: &str) -> String {
    match ui_language {
        "en" => en.to_string(),
        "ja" => ja.to_string(),
        "ko" => ko.to_string(),
        _ => zh.to_string(),
    }
}

pub fn run() {
    log_buffer::init();
    // Load .env file if present (for development)
    let _ = dotenvy::dotenv();
    let launched_from_autostart = is_autostart_launch(std::env::args());

    let builder = tauri::Builder::default()
        // This must be the first plugin: it prevents a second process from
        // creating another tray icon. A deliberate manual launch focuses the
        // existing settings window; an autostart collision stays silent.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if is_autostart_launch(&args) {
                log::info!("Ignored duplicate autostart launch");
                return;
            }

            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_autostart::Builder::new().arg(AUTOSTART_ARG).build())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build());
    let builder = if shortcut::supported() {
        builder.plugin(tauri_plugin_global_shortcut::Builder::new().build())
    } else {
        builder
    };
    builder
        .invoke_handler(tauri::generate_handler![
            commands::get_history,
            commands::get_history_page,
            history::query_history_page,
            history::get_usage_statistics,
            commands::get_history_stats,
            commands::get_diagnostics_overview,
            commands::delete_history_entry,
            commands::delete_history_entries,
            commands::clear_history,
            commands::search_history,
            commands::search_fulltext,
            commands::get_settings,
            commands::save_settings,
            commands::check_accessibility,
            commands::request_accessibility,
            commands::check_microphone,
            commands::request_microphone,
            commands::open_permission_settings,
            commands::initialize_enigo,
            commands::validate_api_key,
            commands::retry_transcription,
            retry_audio::get_retryable_recording,
            retry_audio::discard_retryable_recording,
            commands::save_overlay_position,
            commands::pause_shortcut,
            commands::resume_shortcut,
            commands::set_recording_shortcut,
            commands::list_global_shortcuts,
            commands::set_global_record_hotkey,
            commands::clear_global_record_hotkey,
            commands::export_history,
            commands::export_history_srt,
            commands::export_history_markdown,
            commands::export_transcription,
            commands::save_export_to_file,
            commands::generate_summary,
            commands::start_streaming_recording,
            commands::stop_streaming_recording,
            commands::cancel_current_recording,
            commands::global_shortcuts_supported,
            commands::toggle_autostart,
            commands::check_for_updates,
            commands::polish_text,
            commands::translate_text,
            commands::get_logs,
            commands::clear_logs,
            commands::read_audio_file,
            commands::batch_transcribe,
            commands::get_default_polish_prompt,
            commands::export_settings_json,
            commands::import_settings_json,
            commands::get_whisper_config,
            commands::set_whisper_config,
            commands::list_whisper_models,
            commands::check_whisper_model,
            commands::get_whisper_model_dir,
            commands::transcribe_offline,
            commands::list_offline_models,
            local_transcription::local_transcription_status,
            commands::list_known_models,
            commands::get_recommended_model,
            commands::download_whisper_model,
            commands::delete_model,
            commands::get_model_disk_usage,
            commands::get_pricing_config,
            commands::save_pricing_config,
            commands::reset_pricing_config,
            commands::get_pending_waveform,
            commands::confirm_pending_transcription,
            commands::transcribe_file,
            commands::discard_pending_recording,
            commands::trigger_sync,
            commands::get_sync_status,
            commands::export_full_backup,
            commands::import_full_backup,
            commands::list_plugins,
            commands::add_tag,
            commands::remove_tag,
            commands::get_entry_tags,
            commands::get_all_tags,
            commands::get_entries_by_tag,
            commands::export_entries_batch,
            commands::get_tags_batch,
        ])
        .setup(move |app| {
            let app_handle = app.handle().clone();

            // Whisp is a menu-bar utility on macOS. Keep it out of the Dock;
            // the settings window remains available from the tray menu.
            #[cfg(target_os = "macos")]
            app.handle().set_activation_policy(tauri::ActivationPolicy::Accessory)?;

            let history_manager = Arc::new(HistoryManager::new().map_err(|error| {
                log::error!("Could not open history. Existing history files were preserved: {error:#}");
                error
            })?);
            app.manage(history_manager.clone());
            settings::migrate_legacy_credentials();

            // Initialize audio recorder
            let recorder = Arc::new(AudioRecorder::new());
            app.manage(recorder.clone());

            // Initialize shared HTTP client
            let http_client = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(300))
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if !attempt
                        .previous()
                        .first()
                        .is_some_and(|url| url.origin() == attempt.url().origin())
                    {
                        attempt.stop()
                    } else if attempt.previous().len() >= 10 {
                        attempt.error("Too many redirects")
                    } else {
                        attempt.follow()
                    }
                }))
                .build()
                .expect("Failed to build HTTP client");
            app.manage(http_client);

            // Initialize enigo if accessibility is already granted
            if shortcut::supported() && paste::is_accessibility_trusted() {
                if let Ok(enigo_state) = paste::EnigoState::new() {
                    app.manage(enigo_state);
                }
            }

            // Reconcile before the webview asks for the saved preferences and system status.
            let saved = settings::get_settings();
            if let Err(error) = commands::toggle_autostart(app.handle().clone(), saved.launch_at_startup) {
                log::warn!("Could not apply launch at login: {error}");
            }

            // Create main window
            let _main_window = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("/".into()))
                .title("Whisp")
                .inner_size(960.0, 640.0)
                .resizable(true)
                .maximizable(false)
                .visible(false)
                .build()?;

            // System tray
            let show_i = tauri::menu::MenuItem::with_id(app, "show", "Show Whisp", true, None::<&str>)?;
            let quit_i = tauri::menu::MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let separator = tauri::menu::PredefinedMenuItem::separator(app)?;

            // Build recent-history menu items (up to 5)
            let recent_entries = history_manager.get_entries().unwrap_or_default();
            let recent: Vec<_> = recent_entries.into_iter().take(5).collect();
            let recent_texts: Arc<Mutex<Vec<String>>> =
                Arc::new(Mutex::new(recent.iter().map(|e| e.text.clone()).collect()));
            app.manage(tray::TrayRecentTexts(recent_texts.clone()));

            let mut menu_items: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> =
                vec![Box::new(show_i), Box::new(separator)];
            for (i, entry) in recent.iter().enumerate() {
                let label: String = entry.text.chars().take(40).collect();
                let label = if entry.text.chars().count() > 40 {
                    format!("{}…", label)
                } else {
                    label
                };
                let label = label.replace('&', "&amp;").replace('<', "&lt;");
                let item = tauri::menu::MenuItem::with_id(app, format!("history_{}", i), label, true, None::<&str>)?;
                menu_items.push(Box::new(item));
            }
            let sep2 = tauri::menu::PredefinedMenuItem::separator(app)?;
            menu_items.push(Box::new(sep2));
            menu_items.push(Box::new(quit_i));

            let menu_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
                menu_items.iter().map(|b| b.as_ref()).collect();
            let menu = tauri::menu::Menu::with_items(app, &menu_refs)?;

            let tray_recent = recent_texts.clone();

            // Use orb icon frame 0 as default idle tray icon (purple orb, looks better than monochrome template)
            let tray_icon = {
                let bytes = include_bytes!("../icons/tray_orb_0.png");
                tauri::image::Image::from_bytes(bytes).expect("Failed to load orb tray icon")
            };

            tauri::tray::TrayIconBuilder::with_id("main")
                .icon(tray_icon)
                .menu(&menu)
                .show_menu_on_left_click(true)
                .icon_as_template(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    id if id.starts_with("history_") => {
                        if let Ok(idx) = id["history_".len()..].parse::<usize>() {
                            let texts = tray_recent.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(text) = texts.get(idx) {
                                let _ = app.clipboard().write_text(text);
                            }
                        }
                    }
                    _ => {}
                })
                .build(app)?;

            // Solo modifier taps and registered combinations share a debounce.
            let hotkey_handle = app_handle.clone();
            hotkey::start(move || shortcut::trigger_recording(&hotkey_handle));

            let settings = settings::get_settings();
            if let Err(error) = shortcut::register_saved_shortcuts(&app_handle, &settings) {
                log::error!("{error}");
                let _ = app_handle.emit("shortcut-conflict", error);
            }

            // Listen for silence auto-stop from recorder worker
            let silence_handle = app_handle.clone();
            app_handle.listen("silence-auto-stop", move |_| {
                let h = silence_handle.clone();
                let expected = CAPTURE_SESSION
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|session| session.streaming_active.clone());
                if let Some(expected) = expected {
                    std::thread::spawn(move || stop_and_transcribe(&h, Some(&expected)));
                }
            });

            // Rebuild tray menu when history changes
            let tray_handle = app_handle.clone();
            app_handle.listen("history-updated", move |_| {
                tray::rebuild_tray_menu(&tray_handle);
            });

            // Autostart is intentionally silent. Manual launches still open
            // the settings window, including the first-run onboarding flow.
            if !launched_from_autostart {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }

            log::info!(
                "App started. Shortcut: {}, autostart: {}",
                settings.shortcut,
                launched_from_autostart
            );
            log::info!("API key configured: {}", !settings.api_key.is_empty());

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let _ = window.hide();
                    api.prevent_close();
                } else if window.label() == "overlay" {
                    let app = window.app_handle().clone();
                    if app.state::<Arc<AudioRecorder>>().is_recording() {
                        api.prevent_close();
                        cancel_recording(&app);
                    } else if PENDING_AUDIO
                        .get()
                        .is_some_and(|pending| pending.lock().unwrap_or_else(|error| error.into_inner()).is_some())
                    {
                        api.prevent_close();
                        std::thread::spawn(move || discard_pending_recording_impl(&app));
                    } else if TRANSCRIPTION.cancel() {
                        api.prevent_close();
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (&app, &event);
            }
        });
}

/// Cached orb tray icon frame 0 (used as initial icon before animation thread starts)
static ORB_ICON_0: std::sync::OnceLock<tauri::image::Image<'static>> = std::sync::OnceLock::new();

pub(crate) fn toggle_recording(app_handle: &tauri::AppHandle) {
    let recorder = app_handle.state::<Arc<AudioRecorder>>();

    if recorder.is_recording() {
        log::info!("Stopping recording...");
        stop_and_transcribe(app_handle, None);
    } else {
        log::info!("Starting recording...");
        start_recording(app_handle, true);
    }
}

fn start_recording(app_handle: &tauri::AppHandle, hide_main: bool) {
    let recorder = app_handle.state::<Arc<AudioRecorder>>();
    let saved = settings::get_settings();
    let Some(session) = RecordingSession::begin(&saved) else {
        log::debug!("The previous recording is still being processed");
        return;
    };
    let streaming_active = session.streaming_active.clone();

    // Use saved overlay position, or default to bottom-center of screen
    let (pos_x, pos_y) = if let (Some(x), Some(y)) = (saved.overlay_x, saved.overlay_y) {
        (x, y)
    } else if let Some(monitor) = app_handle.primary_monitor().ok().flatten() {
        let scale = monitor.scale_factor();
        let monitor_width = monitor.size().width as f64 / scale;
        let monitor_height = monitor.size().height as f64 / scale;
        let x = (monitor_width - OVERLAY_WIDTH) / 2.0;
        let y = monitor_height - OVERLAY_HEIGHT - OVERLAY_BOTTOM_OFFSET;
        (x, y)
    } else {
        (400.0, 800.0)
    };

    // Hide main window to prevent it from appearing when overlay activates the app
    if hide_main {
        if let Some(w) = app_handle.get_webview_window("main") {
            let _ = w.hide();
        }
    }

    let overlay_url = format!(
        "/src/overlay/index.html?lang={}&subtitleStyle={}&controls={}",
        saved.ui_language,
        saved.overlay_subtitle_style,
        cfg!(target_os = "linux")
    );
    match tauri::WebviewWindowBuilder::new(app_handle, "overlay", tauri::WebviewUrl::App(overlay_url.into()))
        .title("")
        .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
        .position(pos_x, pos_y)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .accept_first_mouse(true)
        .build()
    {
        Ok(_) => {
            log::info!("Overlay window created");
        }
        Err(e) => {
            log::error!("Failed to create overlay: {}", e);
            return;
        }
    }

    let local_config = if saved.transcription_use_local_model {
        match local_transcription::selected_config(&saved) {
            Ok(config) => Some(config),
            Err(error) => {
                log::warn!("Local transcription unavailable: {}", error);
                show_recording_error(
                    app_handle,
                    session,
                    tr(
                        &saved.ui_language,
                        "本机模型不可用，请到录音设置下载或选择模型。",
                        "Local model unavailable. Download or select one in Recording settings.",
                        "ローカルモデルを利用できません。録音設定からダウンロードまたは選択してください。",
                        "로컬 모델을 사용할 수 없습니다. 녹음 설정에서 모델을 내려받거나 선택하세요.",
                    ),
                );
                return;
            }
        }
    } else {
        None
    };

    let stream_local_config = if saved.streaming_enabled && saved.streaming_use_local_model && local_config.is_none() {
        local_transcription::selected_config(&saved).map(Some)
    } else {
        Ok(local_config)
    };
    let capture_captions = saved.streaming_enabled
        && stream_local_config
            .as_ref()
            .is_ok_and(|config| config.is_some() || !saved.api_key.trim().is_empty());

    // Play start sound BEFORE opening mic (blocking) so it won't be recorded
    if saved.sound_enabled {
        sound::play_start_sound();
    }

    if let Err(e) = recorder.start(
        app_handle.clone(),
        recorder::CaptureOptions {
            silence_timeout_sec: saved.silence_timeout_sec,
            silence_threshold: saved.silence_threshold as f32,
            adaptive_silence_threshold: saved.adaptive_silence_threshold,
            streaming: capture_captions,
        },
    ) {
        log::error!("Failed to start recording: {}", e);
        show_recording_error(
            app_handle,
            session,
            tr(
                &saved.ui_language,
                "麦克风启动失败，请检查权限设置。",
                "Failed to start microphone. Check permission settings.",
                "マイクの起動に失敗しました。権限設定を確認してください。",
                "마이크를 시작하지 못했습니다. 권한 설정을 확인하세요.",
            ),
        );
        return;
    }
    log::info!("Recording started, model={}", saved.model);

    *CAPTURE_SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(session);

    // Update tray to show recording state with orb icon (animation thread will cycle frames)
    if let Some(tray) = app_handle.tray_by_id("main") {
        let _ = tray.set_tooltip(Some("● Recording..."));
        let orb_icon = ORB_ICON_0.get_or_init(|| {
            let bytes = include_bytes!("../icons/tray_orb_0.png");
            tauri::image::Image::from_bytes(bytes).expect("Failed to load orb icon")
        });
        let _ = tray.set_icon(Some(orb_icon.clone()));
        let _ = tray.set_icon_as_template(false);
    }

    // Animate tray icon with orb pulse frames during recording
    let tray_anim_handle = app_handle.clone();
    std::thread::spawn(move || {
        let frames: Vec<tauri::image::Image> = (0..8)
            .map(|i| {
                let bytes: &[u8] = match i {
                    0 => include_bytes!("../icons/tray_orb_0.png"),
                    1 => include_bytes!("../icons/tray_orb_1.png"),
                    2 => include_bytes!("../icons/tray_orb_2.png"),
                    3 => include_bytes!("../icons/tray_orb_3.png"),
                    4 => include_bytes!("../icons/tray_orb_4.png"),
                    5 => include_bytes!("../icons/tray_orb_5.png"),
                    6 => include_bytes!("../icons/tray_orb_6.png"),
                    _ => include_bytes!("../icons/tray_orb_7.png"),
                };
                tauri::image::Image::from_bytes(bytes).expect("Failed to load orb frame")
            })
            .collect();
        let mut frame_idx: usize = 0;
        loop {
            std::thread::sleep(Duration::from_millis(400));
            let recorder_state = tray_anim_handle.state::<Arc<AudioRecorder>>();
            if !recorder_state.is_recording() {
                break;
            }
            if let Some(tray) = tray_anim_handle.tray_by_id("main") {
                let _ = tray.set_icon(Some(frames[frame_idx % frames.len()].clone()));
                let _ = tray.set_icon_as_template(false);
                frame_idx += 1;
            }
        }
    });

    // Overlay stays visible during recording — tray orb icon provides additional status indication

    // Start streaming transcription task if enabled
    if saved.streaming_enabled {
        let stream_handle = app_handle.clone();
        let stream_chunk_dur = saved.streaming_chunk_duration_secs;
        let stream_lang = saved.language.clone();
        let stream_prompt = local_transcription::transcription_prompt(&saved);
        let stream_api_key = saved.api_key.clone();
        let stream_api_url = saved.api_base_url.clone();
        let stream_model = saved.model.clone();
        let stream_timeout = saved.request_timeout_sec.clamp(1, 5);

        tauri::async_runtime::spawn(async move {
            let local_config = match stream_local_config {
                Ok(config) => config,
                Err(error) => {
                    log::warn!("Local caption model unavailable: {}", error);
                    if *streaming_active.lock().unwrap_or_else(|e| e.into_inner()) {
                        let _ = stream_handle.emit("streaming-degraded", true);
                    }
                    return;
                }
            };
            if local_config.is_none() && stream_api_key.trim().is_empty() {
                log::warn!("Streaming enabled but API key is empty — streaming will not work");
                if *streaming_active.lock().unwrap_or_else(|e| e.into_inner()) {
                    let _ = stream_handle.emit("streaming-degraded", true);
                }
                return;
            }

            let config = crate::streaming::StreamingConfig {
                enabled: true,
                chunk_duration_secs: stream_chunk_dur,
                language: stream_lang,
                prompt: stream_prompt,
                local_config,
                vad_aware_chunking: true,
            };
            let state = Mutex::new(Some(crate::streaming::StreamingState::new(16000)));

            let http_client = stream_handle.state::<reqwest::Client>().inner().clone();
            let recorder = stream_handle.state::<Arc<AudioRecorder>>().inner().clone();

            let max_in_flight = if config.local_config.is_some() { 1 } else { 2 };
            let mut in_flight = tokio::task::JoinSet::<Result<String, String>>::new();
            let mut sequences = HashMap::new();
            let mut completed = BTreeMap::new();
            let mut next_commit_sequence = 0_u64;
            let mut degraded = false;

            // Capture remains independent from recognition. Cloud requests may
            // overlap, while completed text is committed in sequence order.
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;

                // Hold the session lock only while dispatching events/capture work.
                let active = streaming_active.lock().unwrap_or_else(|e| e.into_inner());
                if !*active || !recorder.is_recording() {
                    in_flight.abort_all();
                    break;
                }

                let (new_samples, sample_rate) = recorder.take_streaming_samples();
                if !new_samples.is_empty() {
                    crate::streaming::append_streaming_samples(&state, &new_samples, sample_rate);
                }

                while let Some(joined) = in_flight.try_join_next_with_id() {
                    match joined {
                        Ok((task, result)) => {
                            if let Some(sequence) = sequences.remove(&task) {
                                completed.insert(sequence, result);
                            }
                        }
                        Err(error) => {
                            if let Some(sequence) = sequences.remove(&error.id()) {
                                completed.insert(sequence, Err(error.to_string()));
                            }
                        }
                    }
                }

                while let Some(result) = completed.remove(&next_commit_sequence) {
                    match result {
                        Ok(text) => {
                            if degraded && !text.trim().is_empty() {
                                degraded = false;
                                let _ = stream_handle.emit("streaming-degraded", false);
                            }
                            crate::streaming::commit_streaming_chunk(&state, text, &stream_handle);
                        }
                        Err(error) => {
                            log::warn!("Streaming chunk {} failed: {}", next_commit_sequence, error);
                            crate::streaming::reset_overlap_text(&state);
                            if !degraded {
                                degraded = true;
                                let _ = stream_handle.emit("streaming-degraded", true);
                            }
                        }
                    }
                    next_commit_sequence += 1;
                }

                if in_flight.len() + completed.len() < max_in_flight {
                    let vad_active = recorder.is_vad_speech_active();
                    if let Some(chunk) = crate::streaming::prepare_streaming_chunk(&state, &config, Some(vad_active)) {
                        let sequence = chunk.sequence;
                        let request_config = config.clone();
                        let request_client = http_client.clone();
                        let request_api_key = stream_api_key.clone();
                        let request_api_url = stream_api_url.clone();
                        let request_model = stream_model.clone();

                        let task = in_flight.spawn(async move {
                            let request = crate::streaming::transcribe_streaming_chunk(
                                chunk,
                                &request_config,
                                &request_client,
                                &request_api_key,
                                &request_api_url,
                                &request_model,
                                stream_timeout,
                                0,
                            );
                            let result = if request_config.local_config.is_some() {
                                request.await
                            } else {
                                tokio::time::timeout(Duration::from_secs(stream_timeout), request)
                                    .await
                                    .map_err(anyhow::Error::from)
                                    .and_then(|result| result)
                            };
                            result.map_err(|error| error.to_string())
                        });
                        sequences.insert(task.id(), sequence);
                    }
                }
            }
        });
    }

    // Register Escape only while recording
    shortcut::register_escape(app_handle);

    // Pre-warm HTTP connection during recording so it's ready when transcription starts
    if !saved.transcription_use_local_model {
        let prewarm_url = saved.api_base_url.clone();
        tauri::async_runtime::spawn(async move {
            crate::transcribe::prewarm_connection(&prewarm_url).await;
        });
    }
}

fn take_capture_session(expected: Option<&Arc<Mutex<bool>>>) -> Option<RecordingSession> {
    let mut capture = CAPTURE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(expected) = expected {
        let session = capture.as_ref()?;
        if !Arc::ptr_eq(expected, &session.streaming_active) {
            return None;
        }
    }
    capture.take()
}

fn stop_and_transcribe(app_handle: &tauri::AppHandle, expected: Option<&Arc<Mutex<bool>>>) {
    let Some(session) = take_capture_session(expected) else {
        return;
    };
    session.stop_streaming();
    shortcut::unregister_escape(app_handle);

    let recorder = app_handle.state::<Arc<AudioRecorder>>();
    let settings = settings::get_settings();

    let audio: anyhow::Result<_> = if let Some(audio) = recorder.take_auto_stop_audio() {
        recorder.join_worker_after_auto_stop();
        Ok(audio)
    } else {
        recorder.stop().or_else(|error| {
            let audio = recorder.take_auto_stop_audio().ok_or(error)?;
            recorder.join_worker_after_auto_stop();
            Ok(audio)
        })
    };
    let audio = match audio {
        Ok(audio) => audio,
        Err(error) => {
            recorder.cancel();
            show_recording_error(app_handle, session, error.to_string());
            return;
        }
    };

    if settings.sound_enabled {
        sound::play_stop_sound();
    }

    let audio = if settings.trim_silence_enabled {
        trim_silence(audio, SILENCE_TRIM_THRESHOLD, SILENCE_TRIM_PADDING_MS)
    } else {
        audio
    };
    let duration_ms = if audio.sample_rate == 0 {
        0
    } else {
        (audio.samples.len() as i64 * 1000) / i64::from(audio.sample_rate)
    };
    let peak = audio.samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    if duration_ms < MIN_TRANSCRIBE_MS || peak < SILENCE_TRIM_THRESHOLD || is_mostly_silent(&audio, 0.005) {
        show_recording_error(
            app_handle,
            session,
            tr(
                &settings.ui_language,
                "录音太短或太安静了，请检查麦克风后重试。",
                "Recording too short or quiet. Check your microphone and try again.",
                "録音が短すぎるか静かすぎます。マイクを確認してもう一度お試しください。",
                "녹음이 너무 짧거나 조용합니다. 마이크를 확인하고 다시 시도하세요.",
            ),
        );
        return;
    }

    let wav_data = match encode_wav(&audio) {
        Ok(data) => data,
        Err(error) => {
            show_recording_error(app_handle, session, error.to_string());
            return;
        }
    };

    let _ = app_handle.emit("audio-quality", audio_rms(&audio));

    let pending = PendingAudio {
        wav_data,
        samples: audio.samples,
        sample_rate: audio.sample_rate,
        duration_ms,
        session,
    };

    if settings.waveform_preview_enabled {
        *PENDING_AUDIO
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(pending);
        let _ = app_handle.emit("preview-ready", ());
    } else {
        transcribe_recording(app_handle, pending, settings);
    }
}

fn restore_idle_tray(app: &tauri::AppHandle) {
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some("Whisp"));
        let idle_icon = ORB_ICON_0.get_or_init(|| {
            let bytes = include_bytes!("../icons/tray_orb_0.png");
            tauri::image::Image::from_bytes(bytes).expect("Failed to load orb idle icon")
        });
        let _ = tray.set_icon(Some(idle_icon.clone()));
        let _ = tray.set_icon_as_template(false);
    }
}

fn close_recording_after(app: &tauri::AppHandle, session: RecordingSession, delay: Duration) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        close_overlay(&handle);
        drop(session);
    });
}

fn show_recording_error(app: &tauri::AppHandle, session: RecordingSession, message: String) {
    restore_idle_tray(app);
    let _ = app.emit("transcription-error", &message);
    close_recording_after(app, session, Duration::from_secs(3));
}

pub(crate) fn cancel_recording(app_handle: &tauri::AppHandle) {
    // Claim the session during the key event. A delayed worker must never
    // cancel a different recording that started after this key was released.
    let Some(session) = take_capture_session(None) else {
        TRANSCRIPTION.cancel();
        return;
    };
    let app = app_handle.clone();
    tauri::async_runtime::spawn_blocking(move || {
        session.stop_streaming();
        shortcut::unregister_escape(&app);
        app.state::<Arc<AudioRecorder>>().cancel();
        restore_idle_tray(&app);
        let _ = app.emit("recording-cancelled", ());
        close_recording_after(&app, session, Duration::from_secs(1));
    });
}

pub fn close_overlay(app_handle: &tauri::AppHandle) {
    if let Some(w) = app_handle.get_webview_window("overlay") {
        let _ = w.destroy();
    }
}

pub fn confirm_pending_transcription_impl(app_handle: &tauri::AppHandle) -> Result<(), String> {
    let mut guard = PENDING_AUDIO
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pending = guard.as_ref().ok_or("No pending recording to confirm")?;
    let settings = settings::get_settings();
    if !pending.session.local_only && !settings.transcription_use_local_model && settings.api_key.trim().is_empty() {
        return Err("API key is not configured. Please set your API key in Settings first.".to_string());
    }
    let pending = guard.take().ok_or("No pending recording to confirm")?;
    drop(guard);
    transcribe_recording(app_handle, pending, settings);
    Ok(())
}

pub fn discard_pending_recording_impl(app_handle: &tauri::AppHandle) {
    let pending = PENDING_AUDIO
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(pending) = pending {
        close_overlay(app_handle);
        restore_idle_tray(app_handle);
        drop(pending);
    }
}

fn transcribe_recording(app: &tauri::AppHandle, audio: PendingAudio, settings: settings::AppSettings) {
    let handle = app.clone();
    let http_client = app.state::<reqwest::Client>().inner().clone();
    let history = app.state::<Arc<HistoryManager>>().inner().clone();
    let registration = TRANSCRIPTION.begin();
    shortcut::register_escape(app);
    let _ = app.emit("transcribing", ());

    tauri::async_runtime::spawn(async move {
        let PendingAudio {
            wav_data,
            samples,
            sample_rate,
            duration_ms,
            mut session,
        } = audio;
        let wav_data = Arc::new(wav_data);
        let local = session.local_only || settings.transcription_use_local_model;
        let language = settings.language.as_str();
        let duration_ms = Some(duration_ms);
        let mut entry = NewHistoryEntry {
            text: String::new(),
            model: settings.model.clone(),
            duration_ms,
            audio_path: None,
            status: STATUS_SUCCESS.to_string(),
            error_message: None,
            provider: transcribe::provider_name(&settings.api_base_url),
            api_base_url: settings.api_base_url.clone(),
            language: settings.language.clone(),
            retry_of: None,
            asr_duration_sec: None,
            polish_tokens: None,
            estimated_cost: None,
            polished_text: None,
            recorded_at: session.recorded_at,
        };
        let recognition = async {
            let prompt = local_transcription::transcription_prompt(&settings);
            let mut fallback = false;
            let mut result = if local {
                entry.provider = "Local Whisper".to_string();
                entry.model = "Whisper".to_string();
                entry.api_base_url.clear();
                match local_transcription::selected_config(&settings) {
                    Ok(config) => {
                        entry.model = local_transcription::model_name(&config);
                        local_transcription::transcribe_audio(recorder::RecordedAudio { samples, sample_rate }, config)
                            .await
                            .map(|result| {
                                entry.language = result.language;
                                result.text
                            })
                    }
                    Err(error) => Err(error),
                }
            } else if settings.api_key.trim().is_empty() {
                Err(anyhow::anyhow!(tr(
                    &settings.ui_language,
                    "尚未配置 API Key，请打开设置完成配置。",
                    "Set an API key in Settings to transcribe.",
                    "API キーを設定してから文字起こしを開始してください。",
                    "설정에서 API 키를 입력하세요.",
                )))
            } else {
                transcribe::transcribe_audio(
                    &http_client,
                    &settings.api_key,
                    &settings.api_base_url,
                    &settings.model,
                    &wav_data,
                    (language != "auto").then_some(language),
                    (!prompt.trim().is_empty()).then_some(prompt.as_str()),
                    settings.request_timeout_sec,
                    settings.retry_count,
                )
                .await
            };

            if !local && result.is_err() && !settings.api_key.trim().is_empty() && settings.auto_fallback_to_local {
                match local_transcription::selected_config(&settings) {
                    Ok(config) => {
                        let model = local_transcription::model_name(&config);
                        let _ = handle.emit("transcription-fallback", ());
                        match local_transcription::transcribe_wav(wav_data.clone(), config).await {
                            Ok(local_result) => {
                                result = Ok(local_result.text);
                                fallback = true;
                                entry.model = model;
                                entry.provider = "Local Whisper".to_string();
                                entry.api_base_url.clear();
                                entry.language = local_result.language;
                            }
                            Err(error) => log::warn!("Local Whisper fallback failed: {}", error),
                        }
                    }
                    Err(error) => log::warn!("Local Whisper fallback unavailable: {}", error),
                }
            }

            let text = result?;

            entry.text = if local {
                text
            } else {
                let (text, plugin_results) = plugin::run_plugin_hook("post-transcription", &text).await;
                for result in plugin_results {
                    if let Some(error) = result.error {
                        log::warn!("Plugin {} failed: {}", result.plugin_name, error);
                        let _ = handle.emit(
                            "plugin-error",
                            serde_json::json!({
                                "plugin": result.plugin_name,
                                "error": error,
                            }),
                        );
                    }
                }
                text
            };

            if !local && !fallback {
                let seconds = duration_ms.unwrap_or_default() as f64 / 1000.0;
                entry.asr_duration_sec = Some(seconds);
                entry.estimated_cost = cost::estimate_asr_cost(&settings.api_base_url, &settings.model, seconds);
                if settings.ai_polish_enabled && !settings.ai_polish_api_key.is_empty() {
                    match polish::polish_text(
                        &http_client,
                        &settings.ai_polish_api_key,
                        &settings.ai_polish_api_url,
                        &settings.ai_polish_model,
                        &entry.text,
                        &settings.ai_polish_prompt,
                        settings.request_timeout_sec,
                    )
                    .await
                    {
                        Ok(result) => {
                            if polish::preserves_vocabulary(&entry.text, &result.text, &settings.vocabulary) {
                                entry.polished_text = Some(result.text);
                            } else {
                                log::warn!("AI polish changed a vocabulary term; using original text");
                            }
                            if result.tokens_used > 0 {
                                entry.polish_tokens = Some(result.tokens_used);
                            }
                            if let Some(cost) = cost::estimate_polish_cost(
                                &settings.ai_polish_api_url,
                                &settings.ai_polish_model,
                                result.tokens_used,
                            ) {
                                entry.estimated_cost = Some(entry.estimated_cost.unwrap_or_default() + cost);
                            }
                        }
                        Err(error) => {
                            log::warn!("AI polish failed: {}", error);
                            let _ = handle.emit("polish-error", error.to_string());
                        }
                    }
                }
            }

            Ok::<(), anyhow::Error>(())
        };
        let outcome = TRANSCRIPTION.run(registration, recognition).await;
        shortcut::unregister_escape(&handle);
        let Some(outcome) = outcome else {
            restore_idle_tray(&handle);
            let _ = handle.emit("recording-cancelled", ());
            close_overlay(&handle);
            return;
        };

        // Only the winner of the cancellation race may persist or deliver output.
        if settings.save_audio_files {
            let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S%.3f");
            let path = history.audio_dir().join(format!("{timestamp}.wav"));
            match std::fs::write(&path, &*wav_data) {
                Ok(()) => entry.audio_path = Some(path.to_string_lossy().into_owned()),
                Err(error) => log::error!("Failed to save audio file: {}", error),
            }
        }
        if let Err(error) = outcome {
            let message = error.to_string();
            entry.status = STATUS_FAILED.to_string();
            entry.error_message = Some(message.clone());
            if let Some(id) = save_recording_entry(&handle, &history, &entry, settings.audio_retention_limit) {
                if entry.audio_path.is_none() {
                    retry_audio::remember(&handle, id, wav_data);
                }
            }
            let _ = handle.emit("transcription-failed", &message);
            show_recording_error(&handle, session, message);
            return;
        }
        let saved = save_recording_entry(&handle, &history, &entry, settings.audio_retention_limit).is_some();
        let output = entry.polished_text.unwrap_or(entry.text);
        let delivery = deliver_transcription(&handle, session.paste_target.take(), output, &settings).await;
        restore_idle_tray(&handle);
        match delivery {
            Delivery::Pasted => close_overlay(&handle),
            Delivery::Copied => {
                let _ = handle.emit("transcription-copied", ());
                close_recording_after(&handle, session, Duration::from_millis(1700));
            }
            Delivery::ClipboardError => {
                let message = if saved {
                    tr(
                        &settings.ui_language,
                        "无法写入剪贴板，结果已保存在历史记录。",
                        "Clipboard unavailable. The result is saved in History.",
                        "クリップボードに書き込めません。結果は履歴に保存されました。",
                        "클립보드를 사용할 수 없습니다. 결과가 기록에 저장되었습니다.",
                    )
                } else {
                    tr(
                        &settings.ui_language,
                        "无法写入剪贴板或保存历史记录。",
                        "Could not copy the result or save it to History.",
                        "結果をコピーすることも履歴に保存することもできませんでした。",
                        "결과를 복사하거나 기록에 저장할 수 없습니다.",
                    )
                };
                show_recording_error(&handle, session, message);
            }
        }
    });
}

fn save_recording_entry(
    app: &tauri::AppHandle,
    history: &HistoryManager,
    entry: &NewHistoryEntry,
    audio_retention_limit: usize,
) -> Option<i64> {
    match history.add_entry(entry) {
        Ok(entry) => {
            if entry.audio_path.is_some() {
                let _ = history.cleanup_old_audio(audio_retention_limit);
            }
            let _ = app.emit("history-updated", entry.id);
            Some(entry.id)
        }
        Err(error) => {
            log::error!("Failed to save transcription: {}", error);
            None
        }
    }
}

enum Delivery {
    Pasted,
    Copied,
    ClipboardError,
}

async fn deliver_transcription(
    app: &tauri::AppHandle,
    target: Option<paste::PasteTarget>,
    text: String,
    settings: &settings::AppSettings,
) -> Delivery {
    let handle = app.clone();
    let target = target.filter(|_| settings.auto_paste_enabled);
    let delay = Duration::from_millis(settings.paste_delay_ms.max(50));
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(target) = target {
            std::thread::sleep(delay);
            if let Err(error) = handle.clipboard().write_text(&text) {
                log::warn!("Failed to write to clipboard: {}", error);
                return Delivery::ClipboardError;
            }
            if target.is_current() {
                match paste::simulate_paste(&handle) {
                    Ok(()) => return Delivery::Pasted,
                    Err(error) => log::warn!("Automatic paste failed: {}", error),
                }
            }
            Delivery::Copied
        } else if handle.clipboard().write_text(&text).is_ok() {
            Delivery::Copied
        } else {
            Delivery::ClipboardError
        }
    })
    .await
    .unwrap_or(Delivery::ClipboardError)
}
