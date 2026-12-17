//! One unsaved failed recording, never serialized or shared with the webview.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const LIFETIME: Duration = Duration::from_secs(5 * 60);
static RETRY: Mutex<Option<Recording>> = Mutex::new(None);

struct Recording {
    id: i64,
    wav: Arc<Vec<u8>>,
    expires: Instant,
}

fn remove_if(slot: &mut Option<Recording>, matches: impl FnOnce(&Recording) -> bool) -> bool {
    if slot.as_ref().is_some_and(matches) {
        *slot = None;
        return true;
    }
    false
}

fn changed(app: &AppHandle) {
    let _ = app.emit("retryable-recording-changed", ());
}

pub fn remember(app: &AppHandle, id: i64, wav: Arc<Vec<u8>>) {
    let expires = Instant::now() + LIFETIME;
    *RETRY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Recording { id, wav, expires });
    changed(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Do not retain a second copy of the recording in the timer.
        tokio::time::sleep_until(expires.into()).await;
        discard_if(&app, |r| r.id == id && r.expires == expires);
    });
}

fn discard_if(app: &AppHandle, matches: impl FnOnce(&Recording) -> bool) {
    let removed = remove_if(&mut RETRY.lock().unwrap_or_else(|e| e.into_inner()), matches);
    if removed {
        changed(app);
    }
}

pub fn forget(app: &AppHandle, ids: &[i64]) {
    discard_if(app, |r| ids.contains(&r.id));
}

pub fn clear(app: &AppHandle) {
    discard_if(app, |_| true);
}

fn available(slot: &mut Option<Recording>, now: Instant) -> Option<&Recording> {
    // Check on access as well, in case the timer was delayed during sleep.
    remove_if(slot, |r| now >= r.expires);
    slot.as_ref()
}

fn current(app: &AppHandle) -> Option<(i64, Arc<Vec<u8>>)> {
    let mut slot = RETRY.lock().unwrap_or_else(|e| e.into_inner());
    let existed = slot.is_some();
    let recording = available(&mut slot, Instant::now()).map(|r| (r.id, r.wav.clone()));
    drop(slot);
    if existed && recording.is_none() {
        changed(app);
    }
    recording
}

pub fn audio(app: &AppHandle, id: i64) -> Option<Arc<Vec<u8>>> {
    current(app).filter(|(key, _)| *key == id).map(|(_, wav)| wav)
}

#[tauri::command]
pub fn get_retryable_recording(app: AppHandle) -> Option<i64> {
    current(&app).map(|(id, _)| id)
}

#[tauri::command]
pub fn discard_retryable_recording(app: AppHandle, id: i64) {
    forget(&app, &[id]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_at_five_minutes_even_before_the_timer_runs() {
        let now = Instant::now();
        let mut slot = Some(Recording {
            id: 7,
            wav: Arc::new(vec![1]),
            expires: now + LIFETIME,
        });
        let weak = Arc::downgrade(&slot.as_ref().unwrap().wav);
        assert_eq!(available(&mut slot, now + Duration::from_secs(299)).unwrap().id, 7);
        assert!(available(&mut slot, now + Duration::from_secs(300)).is_none());
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn stale_discard_or_retry_completion_cannot_clear_a_new_recording() {
        let expires = Instant::now() + LIFETIME;
        let mut slot = Some(Recording {
            id: 8,
            wav: Arc::new(vec![2]),
            expires,
        });
        assert!(!remove_if(&mut slot, |r| r.id == 7));
        assert_eq!(slot.as_ref().unwrap().id, 8);
        assert!(remove_if(&mut slot, |r| [7, 8].contains(&r.id)));
        assert!(slot.is_none());
    }
}
