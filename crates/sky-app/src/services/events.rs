//! Thread-safe event queue from OS worker threads to the GPUI foreground loop.

use crate::state::overlay::OverlayUpdate;
use sky_agent::{PendingAction, TurnOutcome};
use sky_platform::NormRect;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// One-shot reply for a foreground window command (bar overlap hide/restore).
#[derive(Default)]
pub struct BarReply {
    state: Mutex<Option<bool>>,
    cv: Condvar,
}

impl fmt::Debug for BarReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let done = self.state.lock().map(|s| s.is_some()).unwrap_or(false);
        f.debug_struct("BarReply").field("done", &done).finish()
    }
}

impl BarReply {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn complete(&self, value: bool) {
        if let Ok(mut state) = self.state.lock() {
            if state.is_none() {
                *state = Some(value);
            }
            self.cv.notify_all();
        }
    }

    pub fn wait(&self, timeout: Duration) -> Option<bool> {
        let Ok(state) = self.state.lock() else {
            return None;
        };
        let deadline = Instant::now() + timeout;
        let mut state = state;
        loop {
            if let Some(value) = *state {
                return Some(value);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechScope {
    Mic,
    Tts,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    /// Overlay draw emitted by the production `Agent` via its `OverlaySink`
    /// adapter. Applied on the foreground only if the turn/epoch is current.
    OverlayUpdate {
        turn_id: u64,
        epoch: u64,
        update: OverlayUpdate,
        callback_at: Instant,
    },
    /// The agent loop proposed a risky model action and is blocked in
    /// `Approver::review` waiting for a local one-shot decision.
    ApprovalRequest {
        turn_id: u64,
        epoch: u64,
        pending: PendingAction,
    },
    /// One production `Agent::submit` turn finished on the worker thread.
    TurnFinished {
        turn_id: u64,
        epoch: u64,
        outcome: Result<TurnOutcome, String>,
        elapsed_us: u64,
    },
    /// Background model download progress for the selected model file.
    ModelProgress {
        model_id: String,
        done: u64,
        total: u64,
    },
    /// Background model download/load/stop status message.
    ModelOperation {
        message: String,
        ok: bool,
        refresh_status: bool,
    },
    /// Microphone capture actually started for the requested epoch.
    SpeechStarted { epoch: u64 },
    /// Explicit speech failure (missing config/engine, capture, ASR, TTS, ...).
    SpeechError {
        epoch: u64,
        scope: SpeechScope,
        message: String,
    },
    /// Voice transcript from the production speech pipeline; dispatched into
    /// the same `TurnEngine` as typed input if its epoch is still current.
    VoiceTranscript {
        epoch: u64,
        text: String,
        used_early: bool,
    },
    /// Observed global user input (X11/XWayland XInput2 raw event or monitor
    /// stop signal) forwarded from the OS monitor thread to the foreground.
    UserInput(sky_platform::input_monitor::UserEvent),
    /// Background shutdown cleanup finished (model server stopped, etc.).
    ShutdownComplete { ok: bool, message: String },
    /// Worker TurnHost requests a foreground bar-overlap check; the foreground
    /// computes overlap using the actual bar/window state, hides the bar when
    /// needed, then replies with true (hidden) or false (no-op/stale).
    BarOverlapHide {
        turn_id: u64,
        epoch: u64,
        rect: NormRect,
        reply: Arc<BarReply>,
    },
    /// Worker TurnHost finished an action/error/abort and asks the foreground
    /// to restore a bar hidden for overlap without stealing focus.
    BarOverlapRestore {
        turn_id: u64,
        epoch: u64,
        reply: Arc<BarReply>,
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
