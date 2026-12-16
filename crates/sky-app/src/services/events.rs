//! Thread-safe event queue from OS worker threads to the GPUI foreground loop.

use sky_core::Action;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub enum AppEvent {
    /// A driver action finished on a worker thread.
    ActionResult {
        epoch: u64,
        action: Action,
        result: Result<String, String>,
        elapsed_us: u64,
    },
    /// A model/assistant request finished.
    AssistantResult {
        epoch: u64,
        result: Result<String, String>,
    },
    /// Background model download/load/stop status message.
    ModelOperation {
        message: String,
        ok: bool,
        refresh_status: bool,
    },
}

#[derive(Clone, Default)]
pub struct EventQueue {
    inner: Arc<Mutex<VecDeque<AppEvent>>>,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, event: AppEvent) {
        if let Ok(mut q) = self.inner.lock() {
            q.push_back(event);
        }
    }

    pub fn drain(&self) -> Vec<AppEvent> {
        if let Ok(mut q) = self.inner.lock() {
            q.drain(..).collect()
        } else {
            Vec::new()
        }
    }
}

/// Spawn a blocking closure on an OS thread that produces one `AppEvent`.
/// Panics are converted into an error event so the UI never hangs in a
/// "Thinking…" state.
pub fn spawn_worker<F>(queue: EventQueue, work: F)
where
    F: FnOnce() -> AppEvent + Send + 'static,
{
    let _ = std::thread::Builder::new()
        .name("sky-worker".into())
        .spawn(move || {
            let event = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
                Ok(event) => event,
                Err(_) => AppEvent::ModelOperation {
                    message: "Background worker failed unexpectedly".into(),
                    ok: false,
                    refresh_status: false,
                },
            };
            queue.push(event);
        });
}
