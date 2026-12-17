use keyring::Entry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const KEYCHAIN_SERVICE: &str = "com.whisp.desktop";
const DEFAULT_ASR_URL: &str = "https://api.openai.com/v1";
const DEFAULT_AUDIO_RETENTION_LIMIT: usize = 100;
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub api_key: String,
    pub api_base_url: String,
    pub model: String,
    /// Run both live subtitles and final dictation with the local Whisper model.
    pub transcription_use_local_model: bool,
    pub language: String,
    pub ui_language: String,
    pub shortcut: String,
    pub global_hotkey: String,
    pub global_hotkey_enabled: bool,
    pub sound_enabled: bool,
    pub auto_paste_enabled: bool,
    pub save_audio_files: bool,
    pub trim_silence_enabled: bool,
    pub request_timeout_sec: u64,
    pub retry_count: u8,
    pub paste_delay_ms: u64,
    pub silence_timeout_sec: u64,
    pub overlay_x: Option<f64>,
    pub overlay_y: Option<f64>,
    pub launch_at_startup: bool,
    pub whisper_prompt: String,
    pub silence_threshold: f64,
    pub adaptive_silence_threshold: bool,
    pub ai_polish_enabled: bool,
    pub ai_polish_api_key: String,
    pub ai_polish_api_url: String,
    pub ai_polish_model: String,
    pub ai_polish_prompt: String,
    pub whisper_config_json: String,
    pub audio_retention_limit: usize,
    pub custom_endpoints: Vec<CustomEndpoint>,
    pub translation_target: String,
    pub waveform_preview_enabled: bool,
    /// Custom vocabulary terms to prepend as whisper prompt context
    pub vocabulary: Vec<String>,
    pub vocabulary_enabled: bool,
    /// Vocabulary domain preset: "", "medical", "legal", "tech", "finance"
    pub vocabulary_preset: String,
    /// Sync directory path (e.g., ~/Dropbox/Whisp-sync/)
    pub sync_dir: String,
    /// Device name for sync identification
    pub device_name: String,
    /// AI summary model (default: gpt-4o-mini)
    pub summary_model: String,
    /// AI summary enabled (default: true)
    pub summary_enabled: bool,
    /// Summary-specific API key. The main key can be reused on the same origin.
    pub summary_api_key: String,
    /// Summary-specific API base URL (falls back to main api_base_url if empty)
    pub summary_api_base_url: String,
    /// Enable real-time chunked streaming transcription (default: false)
    pub streaming_enabled: bool,
    /// Streaming chunk duration in seconds (default: 3)
    pub streaming_chunk_duration_secs: u32,
    /// Use local Whisper model for streaming transcription (default: false)
    pub streaming_use_local_model: bool,
    /// Speaker diarization enabled (default: false)
    pub diarization_enabled: bool,
    /// Diarization API key (stored in keychain, disk fallback)
    pub diarization_api_key: String,
    /// Diarization API base URL (default: https://api.pyannote.ai/v1)
    pub diarization_api_base_url: String,
    /// Expected number of speakers (0 = auto-detect)
    pub diarization_num_speakers: u32,
    /// Overlay subtitle color style (default: "white-black")
    pub overlay_subtitle_style: String,
    /// Auto-fallback to local Whisper when cloud API fails (default: true)
    pub auto_fallback_to_local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomEndpoint {
    pub label: String,
    pub url: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            api_base_url: DEFAULT_ASR_URL.into(),
            model: "gpt-4o-transcribe".into(),
            transcription_use_local_model: false,
            language: "auto".into(),
            ui_language: "zh-CN".into(),
            shortcut: String::new(),
            global_hotkey: String::new(),
            global_hotkey_enabled: true,
            sound_enabled: true,
            auto_paste_enabled: true,
            save_audio_files: false,
            trim_silence_enabled: true,
            request_timeout_sec: 90,
            retry_count: 2,
            paste_delay_ms: 350,
            silence_timeout_sec: 60,
            overlay_x: None,
            overlay_y: None,
            launch_at_startup: false,
            whisper_prompt: String::new(),
            silence_threshold: 0.01,
            adaptive_silence_threshold: true,
            ai_polish_enabled: false,
            ai_polish_api_key: String::new(),
            ai_polish_api_url: DEFAULT_ASR_URL.into(),
            ai_polish_model: "gpt-4o-mini".into(),
            ai_polish_prompt: String::new(),
            whisper_config_json: String::new(),
            audio_retention_limit: DEFAULT_AUDIO_RETENTION_LIMIT,
            custom_endpoints: Vec::new(),
            translation_target: "none".into(),
            waveform_preview_enabled: false,
            vocabulary: Vec::new(),
            vocabulary_enabled: false,
            vocabulary_preset: String::new(),
            sync_dir: String::new(),
            device_name: std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "unknown-device".into()),
            summary_model: "gpt-4o-mini".into(),
            summary_enabled: true,
            summary_api_key: String::new(),
            summary_api_base_url: String::new(),
            streaming_enabled: false,
            streaming_chunk_duration_secs: 2,
            streaming_use_local_model: false,
            diarization_enabled: false,
            diarization_api_key: String::new(),
            diarization_api_base_url: "https://api.pyannote.ai/v1".into(),
            diarization_num_speakers: 0,
            overlay_subtitle_style: "white-black".into(),
            auto_fallback_to_local: true,
        }
    }
}

impl AppSettings {
    fn normalize(&mut self) {
        if self.audio_retention_limit == 0 {
            self.audio_retention_limit = DEFAULT_AUDIO_RETENTION_LIMIT;
        }
        // Earlier releases could persist empty values on first launch.
        let defaults = Self::default();
        if !matches!(self.ui_language.as_str(), "zh-CN" | "en" | "ja" | "ko") {
            self.ui_language = defaults.ui_language;
        }
        if self.language.trim().is_empty() {
            self.language = defaults.language;
        }
        if self.model.trim().is_empty() {
            self.model = defaults.model;
        }
    }

    fn summary_endpoint(&self) -> &str {
        if self.summary_api_base_url.trim().is_empty() {
            &self.api_base_url
        } else {
            &self.summary_api_base_url
        }
    }

    pub fn summary_credentials(&self) -> (&str, &str) {
        let endpoint = self.summary_endpoint();
        let mut key = self.summary_api_key.trim();
        if key.is_empty() && same_origin(endpoint, &self.api_base_url) {
            key = self.api_key.trim();
        }
        (key, endpoint)
    }

    pub fn without_credentials(&self) -> Self {
        let mut config = self.clone();
        for slot in Credential::ALL {
            slot.key_mut(&mut config).clear();
        }
        config
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Credential {
    Transcription,
    Polish,
    Summary,
    Diarization,
}

impl Credential {
    const ALL: [Self; 4] = [Self::Transcription, Self::Polish, Self::Summary, Self::Diarization];

    fn endpoint(self, settings: &AppSettings) -> &str {
        match self {
            Self::Transcription => &settings.api_base_url,
            Self::Polish => &settings.ai_polish_api_url,
            Self::Summary => settings.summary_endpoint(),
            Self::Diarization => &settings.diarization_api_base_url,
        }
    }

    fn key(self, settings: &AppSettings) -> &str {
        match self {
            Self::Transcription => &settings.api_key,
            Self::Polish => &settings.ai_polish_api_key,
            Self::Summary => &settings.summary_api_key,
            Self::Diarization => &settings.diarization_api_key,
        }
    }

    fn key_mut(self, settings: &mut AppSettings) -> &mut String {
        match self {
            Self::Transcription => &mut settings.api_key,
            Self::Polish => &mut settings.ai_polish_api_key,
            Self::Summary => &mut settings.summary_api_key,
            Self::Diarization => &mut settings.diarization_api_key,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct CredentialBinding {
    origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keychain_account: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct DiskSettings {
    #[serde(flatten)]
    config: AppSettings,
    // None denotes a settings file from before URL-bound credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential_bindings: Option<BTreeMap<Credential, CredentialBinding>>,
}

fn origin(endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(endpoint.trim()).ok()?;
    matches!(url.scheme(), "https" | "http").then(|| url.origin().ascii_serialization())
}

pub fn same_origin(left: &str, right: &str) -> bool {
    origin(left).is_some_and(|origin_value| Some(origin_value) == origin(right))
}

fn clear_moved_credentials(previous: &AppSettings, updated: &mut AppSettings) {
    for slot in Credential::ALL {
        if !same_origin(slot.endpoint(previous), slot.endpoint(updated))
            && slot.key(previous).trim() == slot.key(updated).trim()
        {
            slot.key_mut(updated).clear();
        }
    }
}

fn settings_path() -> PathBuf {
    crate::data_dir().join("settings.json")
}

fn load_disk_settings(path: &Path) -> DiskSettings {
    match std::fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_else(|error| {
            log::warn!("Could not parse settings: {error}");
            DiskSettings::default()
        }),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                log::warn!("Could not read settings: {error}");
            }
            DiskSettings::default()
        }
    }
}

fn read_keychain(account: &str) -> Option<String> {
    let entry = Entry::new(KEYCHAIN_SERVICE, account).ok()?;
    entry
        .get_password()
        .map_err(|error| log::warn!("Credential store read failed: {error}"))
        .ok()
}

fn write_keychain(account: &str, key: &str) -> bool {
    Entry::new(KEYCHAIN_SERVICE, account)
        .and_then(|entry| entry.set_password(key))
        .map_err(|error| log::warn!("Credential store write failed, using the local settings file: {error}"))
        .is_ok()
}

fn delete_keychain(account: &str) {
    if let Ok(entry) = Entry::new(KEYCHAIN_SERVICE, account) {
        let _ = entry.delete_credential();
    }
}

impl DiskSettings {
    fn resolved(&self, mut read_key: impl FnMut(&str) -> Option<String>) -> AppSettings {
        let mut settings = self.config.clone();
        settings.normalize();
        for slot in Credential::ALL {
            let endpoint_origin = origin(slot.endpoint(&settings));
            let key = match (&self.credential_bindings, endpoint_origin) {
                (None, Some(_)) => slot.key(&settings).trim().to_string(),
                (Some(bindings), Some(origin_value)) => bindings
                    .get(&slot)
                    .filter(|binding| binding.origin == origin_value)
                    .map(|binding| match &binding.keychain_account {
                        Some(account) => read_key(account).unwrap_or_default(),
                        None => slot.key(&settings).trim().to_string(),
                    })
                    .unwrap_or_default(),
                (_, None) => String::new(),
            };
            *slot.key_mut(&mut settings) = key;
        }
        settings
    }

    fn with_settings(
        &self,
        current: &AppSettings,
        next: &AppSettings,
        mut write_key: impl FnMut(&str, &str) -> bool,
    ) -> (Self, Vec<String>, Vec<String>) {
        let mut config = next.without_credentials();
        let mut bindings = BTreeMap::new();
        let mut new_accounts = Vec::new();
        let mut old_accounts = Vec::new();

        for slot in Credential::ALL {
            let next_origin = origin(slot.endpoint(next));
            let previous_binding = self.credential_bindings.as_ref().and_then(|stored| stored.get(&slot));
            let key = slot.key(next).trim();
            if let Some(binding) = previous_binding.filter(|binding| {
                next_origin.as_ref() == Some(&binding.origin)
                    && binding.keychain_account.is_some()
                    && key == slot.key(current).trim()
            }) {
                // Keep a secure reference if the store is temporarily unreadable.
                bindings.insert(slot, binding.clone());
                continue;
            }
            if let Some(account) = previous_binding.and_then(|binding| binding.keychain_account.as_ref()) {
                old_accounts.push(account.clone());
            }
            if let Some(origin_value) = next_origin.filter(|_| !key.is_empty()) {
                let account = uuid::Uuid::new_v4().to_string();
                let keychain_account = if write_key(&account, key) {
                    new_accounts.push(account.clone());
                    Some(account)
                } else {
                    *slot.key_mut(&mut config) = key.to_string();
                    None
                };
                bindings.insert(
                    slot,
                    CredentialBinding {
                        origin: origin_value,
                        keychain_account,
                    },
                );
            }
        }
        (
            Self {
                config,
                credential_bindings: Some(bindings),
            },
            new_accounts,
            old_accounts,
        )
    }
}

fn env_api_key(endpoint: &str) -> Option<String> {
    let dev_endpoint = std::env::var("WHISP_API_BASE_URL").unwrap_or_else(|_| DEFAULT_ASR_URL.into());
    if same_origin(endpoint, &dev_endpoint) {
        if let Ok(key) = std::env::var("WHISP_API_KEY") {
            return Some(key);
        }
    }
    if same_origin(endpoint, DEFAULT_ASR_URL) {
        return std::env::var("OPENAI_API_KEY").ok();
    }
    None
}

fn load_with_env(settings: &mut AppSettings) {
    if settings.api_key.is_empty() {
        settings.api_key = env_api_key(&settings.api_base_url).unwrap_or_default();
    }
}

pub fn get_settings() -> AppSettings {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut settings = load_disk_settings(&settings_path()).resolved(read_keychain);
    load_with_env(&mut settings);
    settings
}

fn persist_settings(path: &Path, disk: &DiskSettings, current: &AppSettings, next: &AppSettings) -> Result<(), String> {
    let (next_disk, created, discarded) = disk.with_settings(current, next, write_keychain);
    match crate::write_json_atomically(path, &next_disk) {
        Ok(()) => {
            for account in discarded {
                delete_keychain(&account);
            }
            Ok(())
        }
        Err(error) => {
            for account in created {
                delete_keychain(&account);
            }
            Err(error.to_string())
        }
    }
}

pub fn migrate_legacy_credentials() {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let path = settings_path();
    let disk = load_disk_settings(&path);
    let has_legacy_key = Credential::ALL
        .iter()
        .any(|slot| !slot.key(&disk.config).trim().is_empty());
    let can_bind_keys = Credential::ALL
        .iter()
        .all(|slot| slot.key(&disk.config).trim().is_empty() || origin(slot.endpoint(&disk.config)).is_some());
    if disk.credential_bindings.is_none() && has_legacy_key && can_bind_keys {
        let current = disk.resolved(read_keychain);
        if let Err(error) = persist_settings(&path, &disk, &current, &current) {
            log::warn!("Could not migrate legacy credentials: {error}");
        }
    }
}

pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    save_preferences(settings, false)
}

pub fn save_imported_settings(settings: &AppSettings) -> Result<(), String> {
    save_preferences(settings, true)
}

fn preserve_independent_settings(stored: &AppSettings, next: &mut AppSettings, import_shortcut: bool) {
    // The overlay and shortcut commands write independently of the main window's draft.
    next.overlay_x = stored.overlay_x;
    next.overlay_y = stored.overlay_y;
    if !import_shortcut {
        next.shortcut.clone_from(&stored.shortcut);
    }
    next.global_hotkey.clone_from(&stored.global_hotkey);
    next.global_hotkey_enabled = stored.global_hotkey_enabled;
}

fn save_preferences(settings: &AppSettings, import_shortcut: bool) -> Result<(), String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let path = settings_path();
    let disk = load_disk_settings(&path);
    let stored = disk.resolved(read_keychain);
    let mut current = stored.clone();
    load_with_env(&mut current);

    let mut next = settings.clone();
    preserve_independent_settings(&stored, &mut next, import_shortcut);
    next.normalize();
    clear_moved_credentials(&current, &mut next);
    for slot in Credential::ALL {
        if !slot.key(&next).trim().is_empty() && origin(slot.endpoint(&next)).is_none() {
            return Err("Enter an HTTP or HTTPS service URL before saving its API key.".into());
        }
    }
    if stored.api_key.is_empty() && env_api_key(&next.api_base_url).is_some_and(|key| key == next.api_key) {
        next.api_key.clear();
    }
    persist_settings(&path, &disk, &stored, &next)
}

pub fn save_recording_shortcut(shortcut: &str) -> Result<(), String> {
    update_shortcut_settings(|settings| settings.shortcut = shortcut.to_owned())
}

pub fn save_legacy_recording_shortcut(shortcut: &str, enabled: bool) -> Result<(), String> {
    update_shortcut_settings(|settings| {
        settings.global_hotkey = shortcut.to_owned();
        settings.global_hotkey_enabled = enabled;
    })
}

fn update_shortcut_settings(update: impl FnOnce(&mut AppSettings)) -> Result<(), String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let path = settings_path();
    let mut disk = load_disk_settings(&path);
    update(&mut disk.config);
    crate::write_json_atomically(&path, &disk).map_err(|error| error.to_string())
}

pub fn save_overlay_position(x: f64, y: f64) -> Result<(), String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let path = settings_path();
    let mut disk = load_disk_settings(&path);
    disk.config.overlay_x = Some(x);
    disk.config.overlay_y = Some(y);
    crate::write_json_atomically(&path, &disk).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_main_window_saves_and_imports_keep_the_latest_overlay_position() {
        let stored = AppSettings {
            overlay_x: Some(-425.5),
            overlay_y: Some(804.25),
            shortcut: "Ctrl+Shift+U".into(),
            global_hotkey: "Alt+Shift+L".into(),
            global_hotkey_enabled: false,
            ..Default::default()
        };
        for importing in [false, true] {
            let mut draft = AppSettings {
                overlay_x: Some(100.0),
                shortcut: "Ctrl+Alt+L".into(),
                sound_enabled: false,
                ..Default::default()
            };
            preserve_independent_settings(&stored, &mut draft, importing);
            assert_eq!(draft.overlay_x, stored.overlay_x);
            assert_eq!(draft.overlay_y, stored.overlay_y);
            assert_eq!(draft.shortcut, if importing { "Ctrl+Alt+L" } else { &stored.shortcut });
            assert_eq!(draft.global_hotkey, stored.global_hotkey);
            assert!(!draft.global_hotkey_enabled);
            assert!(!draft.sound_enabled);
        }
    }

    #[test]
    fn missing_corrupt_and_partial_settings_use_product_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert!(load_disk_settings(&path).config.auto_paste_enabled);
        std::fs::write(&path, b"truncated JSON").unwrap();
        assert_eq!(load_disk_settings(&path).config.silence_timeout_sec, 60);
        std::fs::write(
            &path,
            br#"{"audio_retention_limit":0,"model":"","ui_language":"","api_base_url":"https://asr.example/v1"}"#,
        )
        .unwrap();
        let config = load_disk_settings(&path).resolved(|_| None);
        assert_eq!(config.audio_retention_limit, 100);
        assert_eq!(config.api_base_url, "https://asr.example/v1");
        assert_eq!(config.model, "gpt-4o-transcribe");
        assert_eq!(config.ui_language, "zh-CN");
        assert!(config.adaptive_silence_threshold);
    }

    #[test]
    fn credentials_are_never_reused_on_a_different_origin() {
        let old = AppSettings {
            api_key: "asr-key".into(),
            summary_api_key: "summary-key".into(),
            ..Default::default()
        };
        let mut next = old.clone();
        next.api_base_url = "https://changed.example/v1".into();
        clear_moved_credentials(&old, &mut next);
        assert!(next.api_key.is_empty());
        assert!(next.summary_api_key.is_empty());

        next.api_key = "replacement-key".into();
        next.summary_api_base_url = "https://summary.example/v1".into();
        assert!(next.summary_credentials().0.is_empty());
        next.summary_api_base_url = "https://changed.example/another/path".into();
        assert_eq!(next.summary_credentials().0, "replacement-key");
    }

    #[test]
    fn secure_credentials_and_origin_bound_disk_fallback_roundtrip() {
        let defaults = AppSettings::default();
        let next = AppSettings {
            api_key: "secure-key".into(),
            ai_polish_api_key: "fallback-key".into(),
            ..defaults.clone()
        };
        let mut keychain = BTreeMap::new();
        let (disk, _, _) = DiskSettings::default().with_settings(&defaults, &next, |account, key| {
            if key == "secure-key" {
                keychain.insert(account.to_string(), key.to_string());
                true
            } else {
                false
            }
        });
        let json = serde_json::to_string(&disk).unwrap();
        assert!(!json.contains("secure-key"));
        assert!(json.contains("fallback-key"));
        let mut disk: DiskSettings = serde_json::from_str(&json).unwrap();
        let config = disk.resolved(|account| keychain.get(account).cloned());
        assert_eq!(config.api_key, "secure-key");
        assert_eq!(config.ai_polish_api_key, "fallback-key");

        disk.config.api_base_url = "https://another.example".into();
        disk.config.ai_polish_api_url = "https://another.example".into();
        let config = disk.resolved(|account| keychain.get(account).cloned());
        assert!(config.api_key.is_empty());
        assert!(config.ai_polish_api_key.is_empty());
    }
}
