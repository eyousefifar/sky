//! Production turn pipeline: one `sky_agent::Agent` owning routing, guard,
//! model loop, epoch checks and side-effect dispatch, configured with the app
//! adapters (`ChatModelAdapter` over `sky_model::LocalChatModel`,
//! `PlatformDriver`, `Approver`, `OverlaySink`, `TurnHost`).
//!
//! The agent runs on a dedicated OS worker thread (`sky-turn`) so blocking
//! model/driver work never touches the GPUI foreground thread. Results,
//! overlay updates and approval requests return through `EventQueue`; a
//! `UiWake` wakes the foreground loop immediately instead of waiting for the
//! next poll tick.

use crate::services::events::{AppEvent, BarReply, EventQueue};
use crate::services::models::ModelSlot;
use crate::state::overlay::OverlayUpdate;
use gpui::SendForegroundExecutor;
use serde_json::{json, Value};
use sky_agent::{
    Agent, AgentModel, AgentSettings, ApprovalDecision, Approver, ChatModelAdapter, OverlaySink,
    PendingAction, TurnHost,
};
use sky_core::config::LanguageSetting;
use sky_core::{Language, Session, Settings, SkyError};
use sky_model::{ChatModel, LocalChatModel};
use sky_platform::{Frame, NormRect, PlatformDriver};
use std::io::Write;
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const OFFLINE_MODEL_MESSAGE: &str = "Local model offline — fast commands still work";

/// Status shown in the bar chip. `configured` means a loopback endpoint is
/// configured; the actual request reports honest connection/HTTP errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub configured: bool,
    pub label: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Online `AgentModel` that resolves the current loopback endpoint from the
/// shared `ModelSlot` on every turn (loaded model URL/port or explicit
/// `SKY_MODEL_PORT` fallback). When no endpoint is available it fails honestly
/// with the offline message instead of guessing a port.
pub struct RuntimeAgentModel {
    slot: ModelSlot,
}

impl RuntimeAgentModel {
    pub fn new(slot: ModelSlot) -> Self {
        Self { slot }
    }
}

impl AgentModel for RuntimeAgentModel {
    fn complete(
        &self,
        system: &str,
        user: &str,
        image: Option<&Frame>,
        schema: Option<&Value>,
        max_tokens: u32,
        cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, SkyError> {
        let Some(endpoint) = self.slot.endpoint() else {
            return Err(SkyError::Backend(OFFLINE_MODEL_MESSAGE.to_string()));
        };
        let chat: Arc<dyn ChatModel> =
            Arc::new(LocalChatModel::new(endpoint.url, endpoint.model_id)?);
        ChatModelAdapter::new(chat).complete(system, user, image, schema, max_tokens, cancel)
    }
}

/// Build the production `AgentModel` reading the currently loaded endpoint
/// dynamically from `slot`. Returns an explicit offline model when no endpoint
/// is configured so fast commands still work and model routes fail honestly
/// through the same `Agent` path.
pub fn production_agent_model(
    profile_id: &str,
    slot: ModelSlot,
) -> (Arc<dyn AgentModel>, ModelInfo) {
    let info = match slot.endpoint() {
        Some(endpoint) => ModelInfo {
            configured: true,
            label: format!("Local · {profile_id} (port {})", endpoint.port),
        },
        None => ModelInfo {
            configured: false,
            label: format!("Local · {profile_id}"),
        },
    };
    (Arc::new(RuntimeAgentModel::new(slot)), info)
}

/// Explicit offline `AgentModel` used when no endpoint is configured and in
/// deterministic app tests.
pub fn offline_agent_model() -> Arc<dyn AgentModel> {
    Arc::new(OfflineAgentModel {
        message: OFFLINE_MODEL_MESSAGE.to_string(),
    })
}

struct OfflineAgentModel {
    message: String,
}

impl AgentModel for OfflineAgentModel {
    fn complete(
        &self,
        _system: &str,
        _user: &str,
        _image: Option<&Frame>,
        _schema: Option<&Value>,
        _max_tokens: u32,
        _cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, SkyError> {
        Err(SkyError::Backend(self.message.clone()))
    }
}

/// Map app settings onto `AgentSettings` for the production agent.
pub fn agent_settings(settings: &Settings) -> AgentSettings {
    AgentSettings {
        language: match settings.language {
            LanguageSetting::Auto => Language::Auto,
            LanguageSetting::En => Language::En,
            LanguageSetting::Fa => Language::Fa,
        },
        pointer_mode: settings.pointer_mode,
        share_control_names: settings.share_control_names,
        record_enabled: settings.record_enabled,
        mac: cfg!(target_os = "macos"),
        ..AgentSettings::default()
    }
}

fn settings_equal(a: &AgentSettings, b: &AgentSettings) -> bool {
    a.language == b.language
        && a.pointer_mode == b.pointer_mode
        && a.share_control_names == b.share_control_names
        && a.record_enabled == b.record_enabled
        && a.mac == b.mac
        && a.max_rounds == b.max_rounds
        && a.approval_timeout_ms == b.approval_timeout_ms
        && a.watch_takeover == b.watch_takeover
}

/// Wakes the GPUI foreground loop from a worker thread. In non-GPUI tests the
/// queue is polled directly and this is a no-op.
#[derive(Clone, Default)]
pub struct UiWake {
    inner: Option<(
        SendForegroundExecutor,
        futures::channel::mpsc::UnboundedSender<()>,
    )>,
}

impl UiWake {
    pub fn none() -> Self {
        Self { inner: None }
    }

    pub fn new(
        executor: SendForegroundExecutor,
        sender: futures::channel::mpsc::UnboundedSender<()>,
    ) -> Self {
        Self {
            inner: Some((executor, sender)),
        }
    }

    pub fn wake(&self) {
        if let Some((executor, sender)) = &self.inner {
            let sender = sender.clone();
            executor
                .spawn(async move {
                    let _ = sender.unbounded_send(());
                })
                .detach();
        }
    }
}

#[derive(Default)]
struct GateState {
    armed: Option<u64>,
    decision: Option<(u64, ApprovalDecision)>,
}

/// How often a blocked approval re-checks the active target window. Must stay
/// much coarser than the 10 ms condvar wake loop.
const APPROVAL_WINDOW_CHECK_INTERVAL: Duration = Duration::from_millis(75);

/// One pending approval slot between the worker's `Approver` and the local UI.
/// The agent's own `Guard` still owns validation/one-shot consumption; this
/// gate only transports one local decision for a matching pending id and wakes
/// the blocked approver on cancel/timeout.
#[derive(Default)]
struct ApprovalGate {
    state: Mutex<GateState>,
    cv: Condvar,
}

impl ApprovalGate {
    fn arm(&self, id: u64) {
        if let Ok(mut state) = self.state.lock() {
            state.armed = Some(id);
            state.decision = None;
            self.cv.notify_all();
        }
    }

    fn resolve(&self, id: u64, decision: ApprovalDecision) {
        if let Ok(mut state) = self.state.lock() {
            if state.armed == Some(id) {
                state.decision = Some((id, decision));
                self.cv.notify_all();
            }
        }
    }

    fn cancel_armed(&self, decision: ApprovalDecision) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(id) = state.armed {
                state.decision = Some((id, decision));
                self.cv.notify_all();
            }
        }
    }

    fn disarm(&self, id: u64) {
        if let Ok(mut state) = self.state.lock() {
            if state.armed == Some(id) {
                state.armed = None;
            }
            if matches!(state.decision, Some((did, _)) if did == id) {
                state.decision = None;
            }
        }
    }

    fn wait(
        &self,
        id: u64,
        expires_ms: u64,
        session_current: impl Fn() -> bool,
        mut still_valid: impl FnMut() -> bool,
    ) -> ApprovalDecision {
        let Ok(mut state) = self.state.lock() else {
            return ApprovalDecision::Cancel;
        };
        let mut next_validity_check = Instant::now();
        loop {
            if !session_current() {
                state.armed = None;
                return ApprovalDecision::Cancel;
            }
            if let Some((did, decision)) = state.decision {
                if did == id {
                    state.decision = None;
                    state.armed = None;
                    return decision;
                }
            }
            if now_ms() >= expires_ms {
                state.armed = None;
                return ApprovalDecision::Timeout;
            }
            if Instant::now() >= next_validity_check {
                // Poll the platform outside the gate lock so a local Allow/Cancel
                // can still resolve while the driver query runs.
                drop(state);
                let valid = still_valid();
                state = match self.state.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if !valid {
                    state.armed = None;
                    if matches!(state.decision, Some((did, _)) if did == id) {
                        state.decision = None;
                    }
                    return ApprovalDecision::Cancel;
                }
                next_validity_check = Instant::now() + APPROVAL_WINDOW_CHECK_INTERVAL;
            }
            let wait = self
                .cv
                .wait_timeout(state, Duration::from_millis(10))
                .unwrap_or_else(|e| e.into_inner());
            state = wait.0;
        }
    }
}

enum TurnCommand {
    Submit {
        turn_id: u64,
        epoch: u64,
        input: String,
        session: Session,
        submit_at: Instant,
        settings: AgentSettings,
    },
    Reset,
}

/// Handle to the single production `sky_agent::Agent` worker thread.
pub struct TurnEngine {
    tx: Sender<TurnCommand>,
    gate: Arc<ApprovalGate>,
}

impl TurnEngine {
    pub fn spawn(
        model: Arc<dyn AgentModel>,
        driver: Arc<dyn PlatformDriver>,
        initial_settings: AgentSettings,
        queue: EventQueue,
        wake: UiWake,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<TurnCommand>();
        let gate = Arc::new(ApprovalGate::default());
        let gate_worker = gate.clone();
        let queue_worker = queue.clone();
        let wake_worker = wake.clone();
        let _ = std::thread::Builder::new()
            .name("sky-turn".into())
            .spawn(move || {
                turn_worker(
                    model,
                    driver,
                    initial_settings,
                    rx,
                    queue_worker,
                    gate_worker,
                    wake_worker,
                );
            });
        Self { tx, gate }
    }

    pub fn submit(
        &self,
        turn_id: u64,
        epoch: u64,
        input: &str,
        session: &Session,
        submit_at: Instant,
        settings: AgentSettings,
    ) {
        let _ = self.tx.send(TurnCommand::Submit {
            turn_id,
            epoch,
            input: input.to_string(),
            session: session.clone(),
            submit_at,
            settings,
        });
    }

    pub fn reset(&self) {
        let _ = self.tx.send(TurnCommand::Reset);
    }

    /// Local UI decision for a pending approval (Rust-owned one-shot).
    pub fn resolve_approval(&self, pending_id: u64, decision: ApprovalDecision) {
        self.gate.resolve(pending_id, decision);
    }

    /// Stop/Esc/new turn: wake any blocked approver with Cancel immediately.
    pub fn cancel_approval(&self) {
        self.gate.cancel_armed(ApprovalDecision::Cancel);
    }
}

fn turn_worker(
    model: Arc<dyn AgentModel>,
    driver: Arc<dyn PlatformDriver>,
    initial_settings: AgentSettings,
    rx: mpsc::Receiver<TurnCommand>,
    queue: EventQueue,
    gate: Arc<ApprovalGate>,
    wake: UiWake,
) {
    let mut current_settings = initial_settings.clone();
    let mut agent = Agent::new(model.clone(), driver.clone()).with_settings(initial_settings);
    while let Ok(cmd) = rx.recv() {
        match cmd {
            TurnCommand::Reset => {
                agent.reset();
            }
            TurnCommand::Submit {
                turn_id,
                epoch,
                input,
                session,
                submit_at: _,
                settings,
            } => {
                if !session.is_current(epoch) {
                    // A newer submission/Stop/Esc superseded this command
                    // before it started; never execute stale work.
                    continue;
                }
                if !settings_equal(&current_settings, &settings) {
                    agent =
                        Agent::new(model.clone(), driver.clone()).with_settings(settings.clone());
                    current_settings = settings;
                }
                let mut approver = WorkerApprover {
                    turn_id,
                    epoch,
                    session: session.clone(),
                    driver: driver.clone(),
                    gate: gate.clone(),
                    queue: queue.clone(),
                    wake: wake.clone(),
                };
                let mut overlay = WorkerOverlay {
                    turn_id,
                    epoch,
                    queue: queue.clone(),
                    wake: wake.clone(),
                };
                let mut host = WorkerHost {
                    turn_id,
                    epoch,
                    session: session.clone(),
                    queue: queue.clone(),
                    wake: wake.clone(),
                };
                let started = Instant::now();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    agent.submit(&input, &session, &mut approver, &mut overlay, &mut host)
                }));
                let outcome = match result {
                    Ok(result) => result.map_err(|e| e.to_string()),
                    Err(_) => Err("turn worker failed unexpectedly".to_string()),
                };
                let elapsed_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
                queue.push(AppEvent::TurnFinished {
                    turn_id,
                    epoch,
                    outcome,
                    elapsed_us,
                });
                wake.wake();
            }
        }
    }
}

struct WorkerApprover {
    turn_id: u64,
    epoch: u64,
    session: Session,
    driver: Arc<dyn PlatformDriver>,
    gate: Arc<ApprovalGate>,
    queue: EventQueue,
    wake: UiWake,
}

impl Approver for WorkerApprover {
    fn review(&mut self, pending: &PendingAction) -> ApprovalDecision {
        if !self.session.is_current(self.epoch) {
            return ApprovalDecision::Cancel;
        }
        self.gate.arm(pending.id);
        self.queue.push(AppEvent::ApprovalRequest {
            turn_id: self.turn_id,
            epoch: self.epoch,
            pending: pending.clone(),
        });
        self.wake.wake();
        let session = self.session.clone();
        let driver = self.driver.clone();
        let expected_window = pending.window.clone();
        let epoch = self.epoch;
        let mut window_changed = false;
        let decision = self.gate.wait(
            pending.id,
            pending.expires_ms,
            || session.is_current(epoch),
            || {
                let unchanged = match driver.active_window() {
                    Ok(Some(w)) => {
                        let key = format!("{}:{}", w.app, w.title);
                        expected_window.as_deref() == Some(key.as_str())
                    }
                    Ok(None) | Err(_) => true,
                };
                if !unchanged {
                    window_changed = true;
                }
                unchanged
            },
        );
        self.gate.disarm(pending.id);
        let mut fields = json!({
            "action": pending.action.name(),
            "decision": match decision {
                ApprovalDecision::AllowOnce => "allow_once",
                ApprovalDecision::Cancel => "cancel",
                ApprovalDecision::Timeout => "timeout",
            },
        });
        if window_changed {
            if let Some(obj) = fields.as_object_mut() {
                obj.insert("reason".into(), json!("window_changed"));
            }
        }
        crate::services::log::log_event("approval_decision", fields);
        decision
    }
}

struct WorkerOverlay {
    turn_id: u64,
    epoch: u64,
    queue: EventQueue,
    wake: UiWake,
}

impl WorkerOverlay {
    fn emit(&self, update: OverlayUpdate) {
        let callback_at = Instant::now();
        self.queue.push(AppEvent::OverlayUpdate {
            turn_id: self.turn_id,
            epoch: self.epoch,
            update,
            callback_at,
        });
        self.wake.wake();
    }
}

impl OverlaySink for WorkerOverlay {
    fn show_label(&mut self, text: &str, x: f32, y: f32) {
        self.emit(OverlayUpdate::Label {
            text: text.to_string(),
            x,
            y,
        });
    }

    fn show_box(&mut self, text: Option<&str>, x: f32, y: f32, w: f32, h: f32) {
        self.emit(OverlayUpdate::Box {
            text: text.map(str::to_string),
            x,
            y,
            w,
            h,
        });
    }

    fn show_line(&mut self, text: Option<&str>, x: f32, y: f32, w: f32, h: f32) {
        self.emit(OverlayUpdate::Line {
            text: text.map(str::to_string),
            x,
            y,
            w,
            h,
        });
    }

    fn show_point(&mut self, x: f32, y: f32, label: Option<&str>) {
        self.emit(OverlayUpdate::Point {
            x,
            y,
            label: label.map(str::to_string),
        });
    }

    fn clear(&mut self) {
        self.emit(OverlayUpdate::Clear);
    }
}

struct WorkerHost {
    turn_id: u64,
    epoch: u64,
    session: Session,
    queue: EventQueue,
    wake: UiWake,
}

impl WorkerHost {
    fn log_bar(&self, action: &str, hidden: Option<bool>) {
        crate::services::log::log_event(
            "bar_overlap",
            json!({
                "action": action,
                "turn": self.turn_id,
                "epoch": self.epoch,
                "hidden": hidden,
            }),
        );
    }
}

impl TurnHost for WorkerHost {
    fn hide_if_overlapping(&mut self, rect: &NormRect) -> bool {
        if !self.session.is_current(self.epoch) {
            self.log_bar("skip_stale", None);
            return false;
        }
        let reply = Arc::new(BarReply::new());
        self.queue.push(AppEvent::BarOverlapHide {
            turn_id: self.turn_id,
            epoch: self.epoch,
            rect: *rect,
            reply: reply.clone(),
        });
        self.wake.wake();
        match reply.wait(Duration::from_millis(500)) {
            Some(hidden) => {
                self.log_bar(if hidden { "hide" } else { "noop" }, Some(hidden));
                hidden
            }
            None => {
                self.log_bar("timeout", None);
                false
            }
        }
    }

    fn restore_bar(&mut self) {
        let reply = Arc::new(BarReply::new());
        self.queue.push(AppEvent::BarOverlapRestore {
            turn_id: self.turn_id,
            epoch: self.epoch,
            reply: reply.clone(),
        });
        self.wake.wake();
        match reply.wait(Duration::from_millis(500)) {
            Some(restored) => self.log_bar(if restored { "restore" } else { "restore_noop" }, None),
            None => self.log_bar("restore_timeout", None),
        }
    }

    fn copy_screenshot(&mut self, frame: &Frame, rect: Option<NormRect>) -> Result<(), SkyError> {
        if rect.is_some() {
            return Err(SkyError::Unavailable(
                "Partial-region copy is not wired on this platform yet".into(),
            ));
        }
        copy_image_to_clipboard(frame).map_err(SkyError::Unavailable)
    }

    fn record_screen(&mut self, _seconds: i64) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "screen recording is not wired in this build yet".into(),
        ))
    }

    fn log(&mut self, event: &str, fields: Value) {
        // Logs never carry typed text; the agent's approval summary may quote
        // the proposed text, so keep only the action name for that event.
        let safe = if event == "approval" {
            json!({"action": fields.get("action").cloned().unwrap_or(Value::Null)})
        } else {
            fields
        };
        crate::services::log::log_event(event, safe);
    }
}

#[cfg(target_os = "linux")]
fn copy_image_to_clipboard(frame: &Frame) -> Result<(), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err("clipboard copy unavailable: no Wayland display".into());
    }
    let mime = frame.mime();
    let mut child = ProcessCommand::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("clipboard copy unavailable: wl-copy failed to start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&frame.bytes)
            .map_err(|e| format!("clipboard copy unavailable: wl-copy stdin: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("clipboard copy unavailable: wl-copy wait: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "clipboard copy unavailable: wl-copy failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(not(target_os = "linux"))]
fn copy_image_to_clipboard(_frame: &Frame) -> Result<(), String> {
    Err("clipboard copy unavailable: not wired on this platform yet".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_model::{FakeChatModel, FakeReply};
    use sky_platform::{FakeDriver, RecordedAction, WindowInfo};

    fn demo_window(app: &str, title: &str) -> WindowInfo {
        WindowInfo {
            app: app.into(),
            title: title.into(),
            bounds: None,
        }
    }

    fn approval_test_driver() -> Arc<FakeDriver> {
        let driver = Arc::new(FakeDriver::new());
        driver.set_frames(vec![Frame::solid(8, 8, [10, 20, 30, 255])]);
        driver.set_active_window(Some(demo_window("Demo", "Document")));
        driver
    }

    fn start_approval_turn(
        replies: Vec<FakeReply>,
        driver: &Arc<FakeDriver>,
        approval_timeout_ms: u64,
    ) -> (TurnEngine, EventQueue, Session) {
        let fake = Arc::new(FakeChatModel::new(replies));
        let adapter: Arc<dyn AgentModel> = Arc::new(ChatModelAdapter::new(fake));
        let queue = EventQueue::new();
        let settings = AgentSettings {
            watch_takeover: false,
            approval_timeout_ms,
            max_rounds: 3,
            ..AgentSettings::default()
        };
        let engine = TurnEngine::spawn(
            adapter,
            driver.clone(),
            settings.clone(),
            queue.clone(),
            UiWake::none(),
        );
        let session = Session::new();
        engine.submit(
            1,
            session.current(),
            "fill out the text field",
            &session,
            Instant::now(),
            settings,
        );
        (engine, queue, session)
    }

    fn wait_event(queue: &EventQueue, mut matches: impl FnMut(&AppEvent) -> bool) -> AppEvent {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            for event in queue.drain() {
                if matches(&event) {
                    return event;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for worker event"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_approval_request(queue: &EventQueue) -> u64 {
        match wait_event(queue, |e| matches!(e, AppEvent::ApprovalRequest { .. })) {
            AppEvent::ApprovalRequest { pending, .. } => pending.id,
            _ => unreachable!(),
        }
    }

    fn wait_turn_outcome(queue: &EventQueue) -> Result<sky_agent::TurnOutcome, String> {
        match wait_event(queue, |e| matches!(e, AppEvent::TurnFinished { .. })) {
            AppEvent::TurnFinished { outcome, .. } => outcome,
            _ => unreachable!(),
        }
    }

    #[test]
    fn no_endpoint_builds_honest_offline_model() {
        let slot = ModelSlot::new();
        let (model, info) = production_agent_model("linux_fast", slot);
        assert!(!info.configured);
        let err = model
            .complete("s", "u", None, None, 10, &|| false)
            .unwrap_err();
        assert!(err.to_string().contains("offline"));
    }

    #[test]
    fn dynamic_endpoint_is_resolved_from_slot() {
        use crate::services::models::ModelEndpoint;
        let slot = ModelSlot::new();
        let (_, info) = production_agent_model("linux_fast", slot.clone());
        assert!(!info.configured);
        slot.set_loaded(ModelEndpoint {
            model_id: "lfm3_vl_2b".into(),
            url: "http://127.0.0.1:43210/v1".into(),
            port: 43210,
        });
        let (_, info) = production_agent_model("linux_fast", slot.clone());
        assert!(info.configured);
        assert!(info.label.contains("43210"), "{}", info.label);
        assert_eq!(slot.endpoint().unwrap().port, 43210);
    }

    #[test]
    fn dynamic_endpoint_serves_chat_without_restarting_engine() {
        use crate::services::models::ModelEndpoint;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body =
                r#"{"choices":[{"message":{"content":"dynamic ok"},"finish_reason":"stop"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        let slot = ModelSlot::new();
        let (model, info) = production_agent_model("linux_fast", slot.clone());
        assert!(!info.configured);
        slot.set_loaded(ModelEndpoint {
            model_id: "lfm3_vl_2b".into(),
            url: format!("http://127.0.0.1:{port}/v1"),
            port,
        });
        let (_, info) = production_agent_model("linux_fast", slot.clone());
        assert!(info.configured);
        let answer = model.complete("s", "u", None, None, 10, &|| false).unwrap();
        handle.join().unwrap();
        assert_eq!(answer, "dynamic ok");
        slot.clear_loaded();
        let err = model
            .complete("s", "u", None, None, 10, &|| false)
            .unwrap_err();
        assert!(err.to_string().contains("offline"));
    }

    #[test]
    fn chat_model_adapter_fake_works_through_production_builder() {
        let fake = Arc::new(FakeChatModel::new(vec![FakeReply::text("ok")]));
        let adapter: Arc<dyn AgentModel> = Arc::new(ChatModelAdapter::new(fake.clone()));
        let queue = EventQueue::new();
        let driver = Arc::new(sky_platform::FakeDriver::new());
        let session = Session::new();
        let settings = AgentSettings {
            watch_takeover: false,
            ..AgentSettings::default()
        };
        let engine = TurnEngine::spawn(
            adapter,
            driver,
            settings.clone(),
            queue.clone(),
            UiWake::none(),
        );
        let submit_at = Instant::now();
        engine.submit(1, session.current(), "hello", &session, submit_at, settings);
        let deadline = Instant::now() + Duration::from_secs(2);
        let outcome = loop {
            let events = queue.drain();
            let mut found = None;
            for event in events {
                if let AppEvent::TurnFinished { outcome, .. } = event {
                    found = Some(outcome);
                }
            }
            if let Some(outcome) = found {
                break outcome;
            }
            assert!(Instant::now() < deadline, "worker turn timed out");
            std::thread::sleep(Duration::from_millis(2));
        };
        let outcome = outcome.unwrap();
        assert_eq!(outcome.answer, "ok");
        assert_eq!(fake.call_count(), 1);
    }

    #[test]
    fn matching_window_still_waits_for_local_allow() {
        let driver = approval_test_driver();
        let (engine, queue, _session) = start_approval_turn(
            vec![
                FakeReply::text(r#"{"steps":[{"action":"type","text":"hello"}]}"#),
                FakeReply::text(r#"{"answer":"typed"}"#),
            ],
            &driver,
            1000,
        );
        let id = wait_approval_request(&queue);
        std::thread::sleep(Duration::from_millis(150));
        // Same active window: the gate must stay armed until the local decision.
        let events = queue.drain();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AppEvent::TurnFinished { .. })),
            "approval resolved without a decision: {events:?}"
        );
        engine.resolve_approval(id, ApprovalDecision::AllowOnce);
        let outcome = wait_turn_outcome(&queue).expect("turn should finish");
        assert_eq!(outcome.kind, sky_agent::OutcomeKind::Done);
        assert_eq!(outcome.answer, "typed");
        assert_eq!(driver.actions(), vec![RecordedAction::Type("hello".into())]);
    }

    #[test]
    fn changed_active_window_cancels_promptly_without_execution() {
        let driver = approval_test_driver();
        let (engine, queue, _session) = start_approval_turn(
            vec![
                FakeReply::text(r#"{"steps":[{"action":"type","text":"hello"}]}"#),
                FakeReply::text(r#"{"answer":"should not run"}"#),
            ],
            &driver,
            1000,
        );
        let _id = wait_approval_request(&queue);
        let changed_at = Instant::now();
        driver.set_active_window(Some(demo_window("Other", "Elsewhere")));
        let outcome = wait_turn_outcome(&queue).expect("turn should finish after cancel");
        let elapsed = changed_at.elapsed();
        assert_eq!(outcome.kind, sky_agent::OutcomeKind::Denied);
        assert!(
            outcome.error.as_deref().unwrap_or("").contains("cancel"),
            "expected cancel, got {:?}",
            outcome.error
        );
        assert!(
            driver.actions().is_empty(),
            "window change must not execute the action"
        );
        assert!(
            elapsed < Duration::from_millis(900),
            "window change cancellation was not prompt: {elapsed:?}"
        );
        drop(engine);
    }

    #[test]
    fn session_bump_cancels_pending_approval_without_execution() {
        let driver = approval_test_driver();
        let (engine, queue, session) = start_approval_turn(
            vec![FakeReply::text(
                r#"{"steps":[{"action":"type","text":"hello"}]}"#,
            )],
            &driver,
            1000,
        );
        let _id = wait_approval_request(&queue);
        session.bump();
        let outcome = wait_turn_outcome(&queue).expect("turn should finish after session bump");
        assert_eq!(outcome.kind, sky_agent::OutcomeKind::Denied);
        assert!(
            outcome.error.as_deref().unwrap_or("").contains("cancel"),
            "expected cancel, got {:?}",
            outcome.error
        );
        assert!(
            driver.actions().is_empty(),
            "cancelled turn must not execute the action"
        );
        drop(engine);
    }
}
