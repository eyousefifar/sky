//! Serialized model lifecycle worker (`download`/`load`/`stop`).
//!
//! All model operations run on one dedicated FIFO worker thread so profile
//! switch stops, downloads, loads, and explicit stops cannot race or overlap
//! `ModelService` calls. Events and progress return through `EventQueue` and
//! wake the GPUI foreground through `UiWake`. Shutdown waits for the active
//! operation, skips queued work, stops/unloads the backend, and joins.

use crate::services::events::{AppEvent, EventQueue};
use crate::services::models::ModelBackend;
use crate::services::turns::UiWake;
use sky_core::ModelsConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

enum ModelOpCommand {
    Download {
        models: ModelsConfig,
        model_ids: Vec<String>,
    },
    LoadProfile {
        profile_id: String,
        models: ModelsConfig,
    },
    Stop,
    StopProfileSwitch {
        profile: String,
    },
    Shutdown,
}

/// Handle to the single serialized model-operation worker.
pub struct ModelOperationRunner {
    tx: Sender<ModelOpCommand>,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<Result<String, String>>>,
}

impl ModelOperationRunner {
    pub fn spawn(backend: Arc<dyn ModelBackend>, queue: EventQueue, wake: UiWake) -> Self {
        let (tx, rx) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_worker = shutdown.clone();
        let join = thread::Builder::new()
            .name("sky-model-ops".into())
            .spawn(move || model_op_worker(backend, queue, wake, rx, shutdown_worker))
            .ok();
        Self { tx, shutdown, join }
    }

    pub fn download(&self, models: ModelsConfig, model_ids: Vec<String>) {
        let _ = self.tx.send(ModelOpCommand::Download { models, model_ids });
    }

    pub fn load_profile(&self, profile_id: impl Into<String>, models: ModelsConfig) {
        let _ = self.tx.send(ModelOpCommand::LoadProfile {
            profile_id: profile_id.into(),
            models,
        });
    }

    pub fn stop(&self) {
        let _ = self.tx.send(ModelOpCommand::Stop);
    }

    pub fn stop_for_profile_switch(&self, profile: impl Into<String>) {
        let _ = self.tx.send(ModelOpCommand::StopProfileSwitch {
            profile: profile.into(),
        });
    }

    /// Stop accepting/executing queued operations, wait for the active one,
    /// stop/unload the model backend, and join the worker thread.
    pub fn shutdown(mut self) -> Result<String, String> {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = self.tx.send(ModelOpCommand::Shutdown);
        match self.join.take() {
            Some(join) => join
                .join()
                .unwrap_or_else(|_| Err("model operation worker panicked".into())),
            None => Ok("No model operation worker was running".into()),
        }
    }
}

impl Drop for ModelOperationRunner {
    fn drop(&mut self) {
        if let Some(join) = self.join.take() {
            self.shutdown.store(true, Ordering::SeqCst);
            let _ = self.tx.send(ModelOpCommand::Shutdown);
            let _ = join.join();
        }
    }
}

fn push_event(queue: &EventQueue, wake: &UiWake, event: AppEvent) {
    queue.push(event);
    wake.wake();
}

fn model_op_worker(
    backend: Arc<dyn ModelBackend>,
    queue: EventQueue,
    wake: UiWake,
    rx: mpsc::Receiver<ModelOpCommand>,
    shutdown: Arc<AtomicBool>,
) -> Result<String, String> {
    while let Ok(command) = rx.recv() {
        if matches!(command, ModelOpCommand::Shutdown) {
            break;
        }
        if shutdown.load(Ordering::SeqCst) {
            continue;
        }
        match command {
            ModelOpCommand::Download { models, model_ids } => {
                let mut errors = Vec::new();
                let mut successes = Vec::new();
                for id in &model_ids {
                    if shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    let mut last_percent: Option<u64> = None;
                    let queue_progress = queue.clone();
                    let wake_progress = wake.clone();
                    let mut progress = |done: u64, total: u64| {
                        let pct = done.saturating_mul(100).checked_div(total).unwrap_or(0);
                        if last_percent != Some(pct) {
                            last_percent = Some(pct);
                            push_event(
                                &queue_progress,
                                &wake_progress,
                                AppEvent::ModelProgress {
                                    model_id: id.clone(),
                                    done,
                                    total,
                                },
                            );
                        }
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        backend.download(id, &models, Some(&mut progress))
                    }))
                    .unwrap_or_else(|_| Err("model download worker panicked".into()));
                    match result {
                        Ok(message) => successes.push(message),
                        Err(error) => errors.push(error),
                    }
                }
                let (message, ok) = if errors.is_empty() {
                    (successes.join(" · "), true)
                } else {
                    (errors.join(" · "), false)
                };
                push_event(
                    &queue,
                    &wake,
                    AppEvent::ModelOperation {
                        message,
                        ok,
                        refresh_status: true,
                    },
                );
            }
            ModelOpCommand::LoadProfile { profile_id, models } => {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    backend.load_profile(&profile_id, &models)
                }))
                .unwrap_or_else(|_| Err("model load worker panicked".into()));
                let (message, ok) = match result {
                    Ok(message) => (message, true),
                    Err(error) => (error, false),
                };
                push_event(
                    &queue,
                    &wake,
                    AppEvent::ModelOperation {
                        message,
                        ok,
                        refresh_status: true,
                    },
                );
            }
            ModelOpCommand::Stop => {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.stop()))
                        .unwrap_or_else(|_| Err("model stop worker panicked".into()));
                let (message, ok) = match result {
                    Ok(message) => (message, true),
                    Err(error) => (error, false),
                };
                push_event(
                    &queue,
                    &wake,
                    AppEvent::ModelOperation {
                        message,
                        ok,
                        refresh_status: true,
                    },
                );
            }
            ModelOpCommand::StopProfileSwitch { profile } => {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.stop()))
                        .unwrap_or_else(|_| Err("model stop worker panicked".into()));
                let (message, ok) = match result {
                    Ok(message) => (format!("{message} · profile switched to {profile}"), true),
                    Err(error) => (error, false),
                };
                push_event(
                    &queue,
                    &wake,
                    AppEvent::ModelOperation {
                        message,
                        ok,
                        refresh_status: true,
                    },
                );
            }
            ModelOpCommand::Shutdown => unreachable!("handled above"),
        }
    }
    let stop_result = backend.stop();
    crate::services::log::log_event(
        "model_runner_shutdown",
        serde_json::json!({"ok": stop_result.is_ok()}),
    );
    stop_result
}
