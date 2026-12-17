use futures_util::future::{AbortHandle, AbortRegistration, Abortable};
use std::future::Future;
use std::sync::Mutex;

// RecordingSession owns the overlay exclusively until run() and cleanup finish.
// Cancellation and delivery compete for the same handle, including on the last poll.
pub struct TranscriptionTask(Mutex<Option<AbortHandle>>);

impl TranscriptionTask {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub fn begin(&self) -> AbortRegistration {
        let (handle, registration) = AbortHandle::new_pair();
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        registration
    }

    fn take(&self) -> Option<AbortHandle> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub fn cancel(&self) -> bool {
        let Some(handle) = self.take() else { return false };
        handle.abort();
        true
    }

    pub async fn run<F: Future>(&self, registration: AbortRegistration, job: F) -> Option<F::Output> {
        let result = Abortable::new(job, registration).await;
        self.take()?;
        result.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_slow_job_wakes_it_and_allows_the_next_one() {
        let task = TranscriptionTask::new();
        let registration = task.begin();
        let (tx, rx) = std::sync::mpsc::channel();
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                tauri::async_runtime::block_on(task.run(registration, async {
                    tx.send(()).unwrap();
                    std::future::pending::<String>().await
                }))
            });
            rx.recv().unwrap();
            assert!(task.cancel());
            assert!(!task.cancel());
            worker.join().unwrap()
        });
        assert!(result.is_none());
        assert_eq!(
            tauri::async_runtime::block_on(task.run(task.begin(), async { 42 })),
            Some(42)
        );
        assert!(!task.cancel());
    }

    #[test]
    fn cancellation_on_final_poll_suppresses_delivery() {
        let task = TranscriptionTask::new();
        let output = tauri::async_runtime::block_on(task.run(task.begin(), async {
            assert!(task.cancel());
            "late result"
        }));
        assert_eq!(output, None);
    }
}
