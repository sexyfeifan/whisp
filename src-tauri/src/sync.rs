//! Text history synchronization through a shared directory.

use crate::history::{HistoryManager, NewHistoryEntry};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static SYNC_LOCK: Mutex<()> = Mutex::new(());
const PROTOCOL_DIRECTORY: &str = "whisp-sync-v2";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncRecord {
    pub record_id: String,
    pub modified_at: i64,
    pub device_id: String,
    pub entry: Option<SyncEntry>,
    #[serde(skip)]
    pub legacy: bool,
}

impl SyncRecord {
    fn version(&self) -> (i64, &str) {
        (self.modified_at, &self.device_id)
    }

    fn valid(&self) -> bool {
        let valid_id = |id: &str| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
        valid_id(&self.record_id) && valid_id(&self.device_id) && self.modified_at > 0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncEntry {
    pub text: String,
    pub model: String,
    pub timestamp: i64,
    pub duration_ms: Option<i64>,
    pub provider: String,
    pub language: String,
    pub status: String,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub estimated_cost: Option<f64>,
    #[serde(default)]
    pub polished_text: Option<String>,
}

impl SyncEntry {
    pub(crate) fn to_history_entry(&self) -> NewHistoryEntry {
        NewHistoryEntry {
            text: self.text.clone(),
            model: self.model.clone(),
            duration_ms: self.duration_ms,
            audio_path: None,
            status: self.status.clone(),
            error_message: self.error_message.clone(),
            provider: self.provider.clone(),
            api_base_url: String::new(),
            language: self.language.clone(),
            retry_of: None,
            asr_duration_sec: None,
            polish_tokens: None,
            estimated_cost: self.estimated_cost,
            polished_text: self.polished_text.clone(),
            recorded_at: self.timestamp,
        }
    }
}

#[derive(Deserialize)]
struct LegacyRecord {
    id: i64,
    #[serde(default)]
    updated_at: i64,
    source_device: String,
    #[serde(flatten)]
    entry: SyncEntry,
}

impl LegacyRecord {
    fn into_record(self) -> SyncRecord {
        let device_id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, self.source_device.as_bytes());
        let identity = format!("{}:{}", self.entry.timestamp, self.id);
        let record_id = uuid::Uuid::new_v5(&device_id, identity.as_bytes()).simple().to_string();
        SyncRecord {
            record_id,
            modified_at: self.updated_at.max(self.entry.timestamp).saturating_mul(1000).max(1),
            device_id: device_id.simple().to_string(),
            entry: Some(self.entry),
            legacy: true,
        }
    }
}

#[derive(Serialize)]
pub struct SyncResult {
    pub exported: usize,
    pub imported: usize,
    pub sync_timestamp: i64,
}

pub fn directory(configured_path: &str) -> Result<PathBuf> {
    let raw_path = configured_path.trim();
    if let Some(relative) = raw_path.strip_prefix("~/").or_else(|| raw_path.strip_prefix("~\\")) {
        return Ok(dirs::home_dir()
            .context("Home directory is unavailable")?
            .join(relative));
    }
    let path = PathBuf::from(raw_path);
    anyhow::ensure!(
        path.is_absolute(),
        "Choose an absolute path for the shared history directory"
    );
    Ok(path)
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file() && path.extension().is_some_and(|extension| extension == "json") {
            files.push(path);
        }
    }
    Ok(files)
}

fn read_record<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let input = std::fs::File::open(path)?;
    Ok(serde_json::from_reader(std::io::BufReader::new(input))?)
}

pub fn full_sync(history: &HistoryManager, dir: &Path) -> Result<SyncResult> {
    let _lock = SYNC_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let files_dir = dir.join(PROTOCOL_DIRECTORY);
    std::fs::create_dir_all(&files_dir).context("Could not create the shared history directory")?;

    // Keep a separate file for each writer so simultaneous updates can be
    // reconciled by version on every device, including after delayed transfers.
    let mut legacy_records = BTreeMap::<String, SyncRecord>::new();
    for path in json_files(dir)? {
        if let Ok(legacy) = read_record::<LegacyRecord>(&path) {
            let record = legacy.into_record();
            if legacy_records
                .get(&record.record_id)
                .is_none_or(|previous| record.version() > previous.version())
            {
                legacy_records.insert(record.record_id.clone(), record);
            }
        }
    }
    let mut winners = BTreeMap::<String, SyncRecord>::new();
    for path in json_files(&files_dir)? {
        let record: SyncRecord = read_record(&path).with_context(|| format!("Could not read {}", path.display()))?;
        anyhow::ensure!(record.valid(), "Invalid sync record in {}", path.display());
        if winners
            .get(&record.record_id)
            .is_none_or(|previous| record.version() >= previous.version())
        {
            winners.insert(record.record_id.clone(), record);
        }
    }

    let device_id = history.sync_device_id()?;
    let records = legacy_records
        .values()
        .chain(winners.values())
        .filter(|record| record.device_id != device_id);
    let imported = history.merge_sync_records(records, &device_id)?;
    let mut exported = 0;
    for change in history.local_sync_records(&device_id)? {
        let filename = format!("{}_{}.json", change.record_id, device_id);
        let path = files_dir.join(filename);
        if path.exists() && read_record::<SyncRecord>(&path)?.version() >= change.version() {
            continue;
        }
        crate::write_json_atomically(&path, &change)
            .with_context(|| format!("Could not publish history record {}", change.record_id))?;
        exported += 1;
    }
    let sync_timestamp = chrono::Utc::now().timestamp();
    history.set_sync_timestamp(dir, sync_timestamp)?;
    Ok(SyncResult {
        exported,
        imported,
        sync_timestamp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{STATUS_FAILED, STATUS_SUCCESS};

    fn add(history: &HistoryManager, text: &str) -> i64 {
        history
            .add_entry(
                &SyncEntry {
                    text: text.into(),
                    model: "fixture".into(),
                    timestamp: 1000,
                    duration_ms: None,
                    provider: "fixture".into(),
                    language: "auto".into(),
                    status: STATUS_SUCCESS.into(),
                    error_message: None,
                    estimated_cost: None,
                    polished_text: None,
                }
                .to_history_entry(),
            )
            .unwrap()
            .id
    }

    #[test]
    fn sync_keeps_unrelated_rows_and_propagates_retries_and_deletions() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("shared");
        let first = HistoryManager::open(root.path().join("first")).unwrap();
        let second = HistoryManager::open(root.path().join("second")).unwrap();
        let first_id = add(&first, "first device");
        let second_id = add(&second, "second device");
        assert_eq!(first_id, second_id);
        assert_eq!(full_sync(&first, &shared).unwrap().exported, 1);
        assert_eq!(full_sync(&second, &shared).unwrap().imported, 1);
        assert_eq!(second.get_entries().unwrap().len(), 2);
        assert_eq!(full_sync(&first, &shared).unwrap().exported, 0);

        first
            .update_entry(
                first_id,
                "retried",
                "fixture",
                STATUS_FAILED,
                Some("failure"),
                "fixture",
                "",
                "auto",
                None,
                None,
            )
            .unwrap();
        assert_eq!(full_sync(&first, &shared).unwrap().exported, 1);
        assert_eq!(full_sync(&second, &shared).unwrap().imported, 1);
        let result = second.get_entries().unwrap();
        assert_eq!(
            result.iter().find(|entry| entry.id == second_id).unwrap().text,
            "second device"
        );
        assert!(result
            .iter()
            .any(|entry| entry.text == "retried" && entry.error_message.as_deref() == Some("failure")));

        second.clear_all().unwrap();
        full_sync(&second, &shared).unwrap();
        full_sync(&first, &shared).unwrap();
        assert!(first.get_entries().unwrap().is_empty());
        assert_eq!(full_sync(&first, &shared).unwrap().imported, 0);
    }

    #[test]
    fn legacy_files_are_imported_once_without_using_remote_row_ids() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(
            shared.join("1000_1.json"),
            br#"{
            "id":1, "text":"legacy transcript", "model":"fixture", "timestamp":1000,
            "provider":"fixture", "language":"auto", "status":"success", "source_device":"old device"
        }"#,
        )
        .unwrap();
        let history = HistoryManager::open(root.path().join("history")).unwrap();
        let id = add(&history, "local transcript");
        assert_eq!(full_sync(&history, &shared).unwrap().imported, 1);
        assert_eq!(history.get_entry_by_id(id).unwrap().unwrap().text, "local transcript");
        assert_eq!(full_sync(&history, &shared).unwrap().imported, 0);
        assert_eq!(history.get_entries().unwrap().len(), 2);
    }
}
