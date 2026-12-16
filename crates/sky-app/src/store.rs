//! Application store: one GPUI entity shared by the bar and overlay windows.
//! Pure state machines live in `state/`; this module wires them together with
//! the single production `sky_agent::Agent` turn engine. All typed/voice-ready
//! input goes through `TurnEngine` (worker thread + event queue); results,
//! overlay draws and approval requests are applied on the foreground only
//! while the turn/epoch is current.

use crate::i18n;
use crate::services::{
    agent_settings, spawn_worker, AppEvent, EventQueue, ModelBackend, ModelInfo, ModelUiStatus,
    TurnEngine,
};
use crate::state::overlay::OverlayPaintMetrics;
use crate::state::settings_state::{
    cycle_appearance, cycle_language, cycle_pointer_mode, cycle_profile, profile_summary,
    ProfileSummary,
};
use crate::state::{BarPhase, BarState, EscAction, History, OverlayState, ReviewState};
use sky_agent::{ApprovalDecision, OutcomeKind, TurnOutcome};
use sky_core::config::LanguageSetting;
use sky_core::{Language, ModelsConfig, Session, Settings};
use sky_platform::PlatformDriver;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Bar,
    Settings,
    Onboarding,
}

pub const SETTINGS_ROWS: usize = 10;
pub const SETTINGS_ROW_BACK: usize = 9;
pub const SETTINGS_ROW_MODEL_ACTION: usize = 8;
pub const ONBOARDING_STEPS: usize = 4;

pub struct AppStore {
    pub session: Session,
    pub settings: Settings,
    pub settings_path: PathBuf,
    pub models: ModelsConfig,
    pub view: ViewMode,
    pub bar: BarState,
    pub history: History,
    pub overlay: OverlayState,
    pub overlay_paint: Rc<RefCell<OverlayPaintMetrics>>,
    pub review: ReviewState,
    pub driver: Arc<dyn PlatformDriver>,
    pub engine: TurnEngine,
    pub model_info: ModelInfo,
    pub model_backend: Arc<dyn ModelBackend>,
    pub queue: EventQueue,
    pub model_status: BTreeMap<String, ModelUiStatus>,
    pub permissions: sky_platform::Permissions,
    pub settings_focus: usize,
    pub onboarding_step: usize,
    pub model_operation: Option<(String, bool)>,
    pub settings_error: Option<String>,
    pub last_action_latency_us: Option<u64>,
    pub input_draft: String,
    pub backend_online: bool,
    pub active_turn: u64,
    pub completed_turns: u64,
    pub last_turn_kind: Option<OutcomeKind>,
}

impl AppStore {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        settings: Settings,
        settings_path: PathBuf,
        models: ModelsConfig,
        driver: Arc<dyn PlatformDriver>,
        engine: TurnEngine,
        model_info: ModelInfo,
        model_backend: Arc<dyn ModelBackend>,
        queue: EventQueue,
    ) -> Self {
        let permissions = driver.permissions();
        let model_status =
            crate::services::models::initial_status_map(&models, model_backend.as_ref());
        let view = if settings.onboarding_done {
            ViewMode::Bar
        } else {
            ViewMode::Onboarding
        };
        let onboarding_step = 0;
        let backend_online = model_info.configured;
        Self {
            session: Session::new(),
            settings,
            settings_path,
            models,
            view,
            bar: BarState::new(),
            history: History::default(),
            overlay: OverlayState::new(),
            overlay_paint: Rc::new(RefCell::new(OverlayPaintMetrics::default())),
            review: ReviewState::new(),
            driver,
            engine,
            model_info,
            model_backend,
            queue,
            model_status,
            permissions,
            settings_focus: 0,
            onboarding_step,
            model_operation: None,
            settings_error: None,
            last_action_latency_us: None,
            input_draft: String::new(),
            backend_online,
            active_turn: 0,
            completed_turns: 0,
            last_turn_kind: None,
        }
    }

    pub fn language(&self) -> LanguageSetting {
        self.settings.language
    }

    pub fn parser_language(&self) -> Language {
        match self.settings.language {
            LanguageSetting::Auto => Language::Auto,
            LanguageSetting::En => Language::En,
            LanguageSetting::Fa => Language::Fa,
        }
    }

    pub fn desired_window_size(&self) -> (f32, f32) {
        match self.view {
            ViewMode::Settings => (620.0, 640.0),
            ViewMode::Onboarding => (560.0, 540.0),
            ViewMode::Bar => {
                let expanded = self.review.is_pending()
                    || matches!(self.bar.phase, BarPhase::Answer | BarPhase::Error)
                    || !self.bar.answer.is_empty()
                    || !self.bar.error.is_empty();
                if expanded {
                    (380.0, 132.0)
                } else {
                    (380.0, 64.0)
                }
            }
        }
    }

    pub fn save_settings(&mut self) {
        match self.settings.save_to(&self.settings_path) {
            Ok(()) => self.settings_error = None,
            Err(e) => self.settings_error = Some(e.to_string()),
        }
    }

    pub fn refresh_model_status(&mut self) {
        self.model_status =
            crate::services::models::initial_status_map(&self.models, self.model_backend.as_ref());
    }

    pub fn current_profile_summary(&self) -> Option<ProfileSummary> {
        profile_summary(&self.models, &self.settings.model_profile)
    }

    pub fn backend_chip(&self) -> String {
        if self.backend_online {
            self.model_info.label.clone()
        } else {
            format!("Local · {} · offline", self.settings.model_profile)
        }
    }

    pub fn mic_available(&self) -> bool {
        // Speech wiring lands in S3; never advertise a working mic before then.
        false
    }

    pub fn model_operations_available(&self) -> bool {
        self.model_backend.operations_available()
    }

    // ------------------------------------------------------------------
    // Turn submission: all input goes through the single production Agent
    // ------------------------------------------------------------------

    fn submit_inner(&mut self, raw: &str) -> bool {
        let text = raw.trim();
        if text.is_empty() {
            return false;
        }
        let now = Instant::now();
        let epoch = self.session.bump();
        self.active_turn = self.active_turn.wrapping_add(1);
        let turn_id = self.active_turn;
        self.history.push(text.to_string());
        self.overlay.record_submit(now);
        self.review.cancel();
        self.engine.cancel_approval();
        self.input_draft.clear();
        self.bar
            .begin_thinking(i18n::status_thinking(self.settings.language));
        crate::services::log::log_event(
            "turn",
            serde_json::json!({
                "route": "submitted",
                "chars": text.chars().count(),
                "epoch": epoch,
                "turn": turn_id,
            }),
        );
        let session = self.session.clone();
        let settings = agent_settings(&self.settings);
        self.engine
            .submit(turn_id, epoch, text, &session, now, settings);
        true
    }

    /// Submit typed text. Every turn (fast path, point, model) is routed by
    /// the production `sky_agent::Agent` on its worker thread.
    pub fn submit_text(&mut self, raw: &str, cx: &mut gpui::Context<Self>) {
        if self.submit_inner(raw) {
            cx.notify();
        }
    }

    pub fn submit_text_no_cx(&mut self, raw: &str) {
        self.submit_inner(raw);
    }

    /// Cancel current work, wake any pending approval, cancel pending review,
    /// clear marks and reset the agent parser. Bumps the session epoch.
    fn stop_inner(&mut self, now: Instant, source: &str) -> bool {
        self.session.bump();
        self.review.cancel();
        self.engine.cancel_approval();
        self.overlay.clear();
        self.engine.reset();
        self.bar
            .stop(now, i18n::status_stopped(self.settings.language));
        crate::services::log::log_event("stop", serde_json::json!({"source": source}));
        true
    }

    pub fn stop_internal(&mut self, now: Instant, cx: &mut gpui::Context<Self>) {
        self.stop_inner(now, "stop");
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut gpui::Context<Self>) {
        self.stop_internal(Instant::now(), cx);
    }

    pub fn stop_no_cx(&mut self) {
        self.stop_inner(Instant::now(), "stop");
    }

    /// Esc key. Returns what the view should do (hide window etc.).
    pub fn handle_escape(&mut self, now: Instant, cx: &mut gpui::Context<Self>) -> EscAction {
        let has_review = self.review.is_pending();
        if has_review {
            self.review.cancel();
            self.engine.cancel_approval();
            self.session.bump();
            crate::services::log::log_event("review", serde_json::json!({"decision": "cancel"}));
        }
        let action = self.bar.escape(now, has_review);
        match action {
            EscAction::CancelReview => {
                self.overlay.clear();
            }
            EscAction::Stopped => {
                self.session.bump();
                self.review.cancel();
                self.engine.cancel_approval();
                self.overlay.clear();
                self.engine.reset();
                crate::services::log::log_event("stop", serde_json::json!({"source": "escape"}));
            }
            EscAction::Hide => {
                self.session.bump();
                self.review.cancel();
                self.engine.cancel_approval();
                self.overlay.clear();
                self.engine.reset();
                self.history.reset_browse();
                self.input_draft.clear();
                crate::services::log::log_event(
                    "bar_hide",
                    serde_json::json!({"source": "escape"}),
                );
            }
            EscAction::ArmedHide => {}
        }
        cx.notify();
        action
    }

    // ------------------------------------------------------------------
    // Mic / PTT (honest disabled state until sky-speech lands in S3)
    // ------------------------------------------------------------------

    pub fn toggle_mic(&mut self, cx: &mut gpui::Context<Self>) {
        if self.bar.phase == BarPhase::Listening {
            self.stop_internal(Instant::now(), cx);
            return;
        }
        // Speech engines are implemented in sky-speech; until the adapter is
        // wired we refuse to fake a listening session.
        self.bar.error(
            i18n::voice_unavailable(self.settings.language),
            i18n::status_error(self.settings.language),
        );
        crate::services::log::log_event("mic", serde_json::json!({"available": false}));
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Review / approval (Agent guard owns one-shot; UI only reports decision)
    // ------------------------------------------------------------------

    pub fn review_focus_next_internal(&mut self) -> bool {
        if !self.review.is_pending() {
            return false;
        }
        self.review.focus_next();
        true
    }

    pub fn review_focus_next(&mut self, cx: &mut gpui::Context<Self>) {
        if self.review_focus_next_internal() {
            cx.notify();
        }
    }

    pub fn review_activate_internal(&mut self) -> bool {
        let Some(pending) = self.review.pending().cloned() else {
            return false;
        };
        let now_ms = now_ms();
        let lang = self.settings.language;
        if now_ms >= pending.expires_ms {
            self.review.expire(now_ms);
            self.engine
                .resolve_approval(pending.id, ApprovalDecision::Timeout);
            self.bar.error(
                "Approval request timed out — nothing was executed",
                i18n::status_error(lang),
            );
            crate::services::log::log_event("review", serde_json::json!({"decision": "timeout"}));
            return true;
        }
        let decision = self.review.focused_decision();
        self.review.dismiss();
        match decision {
            ApprovalDecision::AllowOnce => {
                crate::services::log::log_event(
                    "review",
                    serde_json::json!({
                        "decision": "allow_once",
                        "action": pending.action.name(),
                    }),
                );
                self.engine
                    .resolve_approval(pending.id, ApprovalDecision::AllowOnce);
                self.bar.begin_thinking(i18n::status_thinking(lang));
            }
            ApprovalDecision::Cancel | ApprovalDecision::Timeout => {
                crate::services::log::log_event(
                    "review",
                    serde_json::json!({
                        "decision": "cancel",
                        "action": pending.action.name(),
                    }),
                );
                self.engine
                    .resolve_approval(pending.id, ApprovalDecision::Cancel);
                self.session.bump();
                self.bar.set_idle(i18n::status_stopped(lang));
            }
        }
        true
    }

    pub fn review_activate(&mut self, cx: &mut gpui::Context<Self>) {
        if self.review_activate_internal() {
            cx.notify();
        }
    }

    pub fn cancel_review_internal(&mut self) -> bool {
        let Some(pending) = self.review.pending().cloned() else {
            return false;
        };
        let lang = self.settings.language;
        self.review.cancel();
        self.engine
            .resolve_approval(pending.id, ApprovalDecision::Cancel);
        self.session.bump();
        self.bar.set_idle(i18n::status_stopped(lang));
        crate::services::log::log_event(
            "review",
            serde_json::json!({"decision": "cancel", "action": pending.action.name()}),
        );
        true
    }

    pub fn cancel_review(&mut self, cx: &mut gpui::Context<Self>) {
        if self.cancel_review_internal() {
            cx.notify();
        }
    }

    // ------------------------------------------------------------------
    // Events from the production turn worker / IPC
    // ------------------------------------------------------------------

    pub fn handle_event(
        &mut self,
        event: AppEvent,
        now: Instant,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let changed = self.handle_event_no_cx(event, now);
        if changed {
            cx.notify();
        }
        changed
    }

    /// Drain queued worker events on the foreground. Returns true if any
    /// UI-visible state changed.
    pub fn pump_queue(&mut self, now: Instant, cx: &mut gpui::Context<Self>) -> bool {
        let events = self.queue.drain();
        let mut changed = false;
        for event in events {
            changed |= self.handle_event(event, now, cx);
        }
        changed
    }

    pub fn handle_event_no_cx(&mut self, event: AppEvent, now: Instant) -> bool {
        let lang = self.settings.language;
        match event {
            AppEvent::OverlayUpdate {
                turn_id,
                epoch,
                update,
                callback_at,
            } => {
                if turn_id != self.active_turn || !self.session.is_current(epoch) {
                    crate::services::log::log_event(
                        "stale_result_dropped",
                        serde_json::json!({
                            "overlay": update.kind(),
                            "epoch": epoch,
                            "turn": turn_id,
                        }),
                    );
                    return false;
                }
                let kind = update.kind();
                if self.overlay.apply_update(update, callback_at, now) {
                    let callback_latency = self.overlay.last_callback_latency_us().unwrap_or(0);
                    let update_latency = self.overlay.last_update_latency_us().unwrap_or(0);
                    self.last_action_latency_us = Some(update_latency);
                    crate::services::log::log_event(
                        "overlay_update",
                        serde_json::json!({
                            "action": kind,
                            "generation": self.overlay.generation(),
                            "callback_latency_us": callback_latency,
                            "update_latency_us": update_latency,
                        }),
                    );
                    true
                } else {
                    false
                }
            }
            AppEvent::ApprovalRequest {
                turn_id,
                epoch,
                pending,
            } => {
                if turn_id != self.active_turn || !self.session.is_current(epoch) {
                    crate::services::log::log_event(
                        "stale_result_dropped",
                        serde_json::json!({
                            "approval": pending.action.name(),
                            "epoch": epoch,
                            "turn": turn_id,
                        }),
                    );
                    return false;
                }
                crate::services::log::log_event(
                    "review",
                    serde_json::json!({
                        "decision": "pending",
                        "action": pending.action.name(),
                    }),
                );
                self.review.present_pending(pending);
                self.bar.begin_thinking(i18n::status_waiting_approval(lang));
                true
            }
            AppEvent::TurnFinished {
                turn_id,
                epoch,
                outcome,
                elapsed_us,
            } => {
                if turn_id != self.active_turn {
                    crate::services::log::log_event(
                        "stale_result_dropped",
                        serde_json::json!({"turn": turn_id, "epoch": epoch}),
                    );
                    return false;
                }
                match outcome {
                    Ok(outcome) => {
                        let fresh = self.session.is_current(epoch);
                        let terminal_ok = matches!(
                            outcome.kind,
                            OutcomeKind::Stopped | OutcomeKind::Cancelled | OutcomeKind::Denied
                        );
                        if !fresh && !terminal_ok {
                            crate::services::log::log_event(
                                "stale_result_dropped",
                                serde_json::json!({"turn": turn_id, "epoch": epoch}),
                            );
                            return false;
                        }
                        self.apply_turn_outcome(outcome, elapsed_us)
                    }
                    Err(err) => {
                        if !self.session.is_current(epoch) {
                            crate::services::log::log_event(
                                "stale_result_dropped",
                                serde_json::json!({"turn": turn_id, "epoch": epoch}),
                            );
                            return false;
                        }
                        self.review.cancel();
                        let message = self.honest_error(&err);
                        self.bar.error(message, i18n::status_error(lang));
                        self.completed_turns = self.completed_turns.saturating_add(1);
                        self.last_turn_kind = None;
                        crate::services::log::log_event(
                            "turn_done",
                            serde_json::json!({
                                "ok": false,
                                "latency_us": elapsed_us,
                                "turn": turn_id,
                            }),
                        );
                        true
                    }
                }
            }
            AppEvent::ModelOperation {
                message,
                ok,
                refresh_status,
            } => {
                self.model_operation = Some((message.clone(), ok));
                if refresh_status {
                    self.refresh_model_status();
                }
                crate::services::log::log_event("model_operation", serde_json::json!({"ok": ok}));
                true
            }
        }
    }

    fn apply_turn_outcome(&mut self, outcome: TurnOutcome, elapsed_us: u64) -> bool {
        let lang = self.settings.language;
        self.last_action_latency_us = Some(elapsed_us);
        self.completed_turns = self.completed_turns.saturating_add(1);
        self.last_turn_kind = Some(outcome.kind);
        let kind = format!("{:?}", outcome.kind).to_lowercase();
        let log_fields = serde_json::json!({
            "ok": outcome.kind == OutcomeKind::Done,
            "kind": kind,
            "route": outcome.route,
            "rounds": outcome.rounds,
            "actions": outcome.actions.len(),
            "latency_us": elapsed_us,
        });
        crate::services::log::log_event("turn_done", log_fields);
        match outcome.kind {
            OutcomeKind::Done => {
                self.review.dismiss();
                if outcome.answer.is_empty() {
                    if self.bar.is_busy() {
                        self.bar.set_idle(i18n::status_done(lang));
                    }
                } else {
                    self.bar.answer(outcome.answer, i18n::status_done(lang));
                }
                true
            }
            OutcomeKind::Stopped => {
                self.review.cancel();
                self.overlay.clear();
                self.bar.set_idle(i18n::status_stopped(lang));
                true
            }
            OutcomeKind::Cancelled => {
                self.review.dismiss();
                if self.bar.is_busy() {
                    self.review.cancel();
                    self.overlay.clear();
                    self.bar.set_idle(i18n::status_stopped(lang));
                }
                true
            }
            OutcomeKind::Denied => {
                self.review.dismiss();
                if self.bar.is_busy() {
                    let msg = if outcome.answer.is_empty() {
                        "Action not approved".to_string()
                    } else {
                        outcome.answer
                    };
                    self.bar.error(msg, i18n::status_error(lang));
                }
                true
            }
        }
    }

    fn honest_error(&self, err: &str) -> String {
        let lower = err.to_lowercase();
        if lower.contains("offline") || lower.contains("model request failed") {
            return i18n::offline_message(self.settings.language).to_string();
        }
        if lower.contains("record") && !self.settings.record_enabled {
            return "Screen recording is off — enable it in Settings".to_string();
        }
        err.to_string()
    }

    /// Periodic UI tick: auto-dismiss overlay marks and expire stale review.
    /// Returns true if something changed.
    pub fn tick(&mut self, now: Instant, cx: &mut gpui::Context<Self>) -> bool {
        let mut changed = false;
        if self.overlay.expire(now) {
            changed = true;
        }
        let now_ms = now_ms();
        if self.review.is_pending() {
            if let Some(pending) = self.review.pending().cloned() {
                if self.review.expire(now_ms) {
                    self.engine
                        .resolve_approval(pending.id, ApprovalDecision::Timeout);
                    self.bar.error(
                        "Approval request timed out — nothing was executed",
                        i18n::status_error(self.settings.language),
                    );
                    crate::services::log::log_event(
                        "review",
                        serde_json::json!({"decision": "timeout"}),
                    );
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
        changed
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    pub fn open_settings(&mut self, cx: &mut gpui::Context<Self>) {
        self.view = ViewMode::Settings;
        self.settings_focus = 0;
        self.settings_error = None;
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut gpui::Context<Self>) {
        self.view = ViewMode::Bar;
        self.save_settings();
        cx.notify();
    }

    pub fn settings_up(&mut self, cx: &mut gpui::Context<Self>) {
        if self.view == ViewMode::Onboarding {
            self.onboarding_back();
            cx.notify();
            return;
        }
        if self.settings_focus > 0 {
            self.settings_focus -= 1;
        } else {
            self.settings_focus = SETTINGS_ROWS - 1;
        }
        cx.notify();
    }

    pub fn settings_down(&mut self, cx: &mut gpui::Context<Self>) {
        if self.view == ViewMode::Onboarding {
            self.onboarding_next(cx);
            return;
        }
        self.settings_focus = (self.settings_focus + 1) % SETTINGS_ROWS;
        cx.notify();
    }

    pub fn settings_left(&mut self, delta: i32, cx: &mut gpui::Context<Self>) {
        if self.view == ViewMode::Onboarding {
            if delta < 0 {
                self.onboarding_back();
                cx.notify();
            } else {
                self.onboarding_next(cx);
            }
            return;
        }
        self.apply_settings_delta(delta, cx);
    }

    pub fn settings_right(&mut self, cx: &mut gpui::Context<Self>) {
        if self.view == ViewMode::Onboarding {
            let step = self.onboarding_step;
            if step == 2 {
                // Model setup: Right advances to test commands without download.
                self.onboarding_step = 3;
                cx.notify();
            } else {
                self.onboarding_next(cx);
            }
            return;
        }
        self.apply_settings_delta(1, cx);
    }

    fn apply_settings_delta(&mut self, delta: i32, cx: &mut gpui::Context<Self>) {
        let changed = match self.settings_focus {
            0 => cycle_profile(&mut self.settings, &self.models, delta),
            1 => cycle_language(&mut self.settings, delta),
            2 => cycle_appearance(&mut self.settings, delta),
            3 => {
                self.settings.share_control_names = !self.settings.share_control_names;
                true
            }
            4 => {
                self.settings.reduced_motion = !self.settings.reduced_motion;
                true
            }
            5 => {
                self.settings.tts_enabled = !self.settings.tts_enabled;
                true
            }
            6 => cycle_pointer_mode(&mut self.settings, delta),
            7 => {
                self.settings.logs_enabled = !self.settings.logs_enabled;
                true
            }
            _ => false,
        };
        if changed {
            self.save_settings();
            if self.settings_focus == 0 {
                self.model_operation = None;
            }
        }
        cx.notify();
    }

    pub fn settings_activate(&mut self, cx: &mut gpui::Context<Self>) {
        if self.view == ViewMode::Onboarding {
            match self.onboarding_step {
                0 | 1 => self.onboarding_next(cx),
                2 => {
                    self.onboarding_step = 3;
                    cx.notify();
                }
                3 => self.onboarding_finish(cx),
                _ => {}
            }
            return;
        }
        match self.settings_focus {
            3..=7 => self.apply_settings_delta(1, cx),
            SETTINGS_ROW_MODEL_ACTION => self.settings_model_primary(cx),
            SETTINGS_ROW_BACK => self.close_settings(cx),
            _ => self.apply_settings_delta(1, cx),
        }
    }

    /// Mouse click / Enter on a settings row.
    pub fn settings_click_row(&mut self, row: usize, cx: &mut gpui::Context<Self>) {
        if row >= SETTINGS_ROWS {
            return;
        }
        self.settings_focus = row;
        match row {
            0..=2 | 6 => self.apply_settings_delta(1, cx),
            3..=5 | 7 => self.apply_settings_delta(1, cx),
            SETTINGS_ROW_MODEL_ACTION => self.settings_model_primary(cx),
            SETTINGS_ROW_BACK => self.close_settings(cx),
            _ => cx.notify(),
        }
    }

    pub fn settings_toggle_share(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings.share_control_names = !self.settings.share_control_names;
        self.save_settings();
        cx.notify();
    }

    pub fn settings_toggle_reduced_motion(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings.reduced_motion = !self.settings.reduced_motion;
        self.save_settings();
        cx.notify();
    }

    pub fn settings_toggle_tts(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings.tts_enabled = !self.settings.tts_enabled;
        self.save_settings();
        cx.notify();
    }

    pub fn settings_toggle_logs(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings.logs_enabled = !self.settings.logs_enabled;
        self.save_settings();
        cx.notify();
    }

    fn model_operations_unavailable(&mut self, action: &str, profile: &str) -> bool {
        let msg = match action {
            "download" => {
                format!("Model download is not available in this build yet ({profile})")
            }
            "load" => {
                format!("Starting a local model is not available in this build yet ({profile})")
            }
            "stop" => "Stopping a model server is not available in this build yet".to_string(),
            _ => format!("Model actions are not available in this build yet ({profile})"),
        };
        self.model_operation = Some((msg, false));
        crate::services::log::log_event(
            "model_operation_unavailable",
            serde_json::json!({"action": action, "profile": profile}),
        );
        true
    }

    /// Primary model button: download when files are missing, load when ready.
    /// Until S2 wires the model service, report an explicit unavailable state.
    pub fn settings_model_primary_internal(&mut self) -> bool {
        let profile_id = self.settings.model_profile.clone();
        if !self.model_backend.operations_available() {
            return self.model_operations_unavailable("primary", &profile_id);
        }
        let Some(summary) = profile_summary(&self.models, &profile_id) else {
            self.model_operation = Some(("Unknown profile".into(), false));
            return true;
        };
        let ready = summary.model_ids.iter().all(|id| {
            self.model_status
                .get(id)
                .map(|s| s.is_ready())
                .unwrap_or(false)
        });
        if ready {
            self.settings_load_profile_internal(profile_id)
        } else {
            self.settings_download_selected_internal()
        }
    }

    pub fn settings_model_primary(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings_model_primary_internal();
        cx.notify();
    }

    pub fn settings_download_selected_internal(&mut self) -> bool {
        let profile_id = self.settings.model_profile.clone();
        if !self.model_backend.operations_available() {
            return self.model_operations_unavailable("download", &profile_id);
        }
        let Some(summary) = profile_summary(&self.models, &profile_id) else {
            return false;
        };
        let pending: Vec<String> = summary
            .model_ids
            .iter()
            .filter(|id| {
                !self
                    .model_status
                    .get(*id)
                    .map(|s| s.is_ready())
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        if pending.is_empty() {
            self.model_operation = Some(("All model files are already on disk".into(), true));
            return true;
        }
        let pending_count = pending.len();
        for id in &pending {
            self.model_status
                .insert(id.clone(), ModelUiStatus::Downloading);
        }
        self.model_operation = Some(("Download in progress…".into(), true));
        let queue = self.queue.clone();
        let backend = self.model_backend.clone();
        let models = self.models.clone();
        spawn_worker(queue, move || {
            let mut errors = Vec::new();
            for id in &pending {
                if let Some(spec) = models.models.get(id) {
                    if let Err(e) = backend.download(id, spec) {
                        errors.push(e);
                    }
                }
            }
            let (message, ok) = if errors.is_empty() {
                (
                    format!("Download complete for {}", pending.join(", ")),
                    true,
                )
            } else {
                (errors.join(" · "), false)
            };
            AppEvent::ModelOperation {
                message,
                ok,
                refresh_status: true,
            }
        });
        crate::services::log::log_event(
            "model_download_requested",
            serde_json::json!({"count": pending_count, "profile": profile_id}),
        );
        true
    }

    pub fn settings_download_selected(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings_download_selected_internal();
        cx.notify();
    }

    pub fn settings_load_profile_internal(&mut self, profile_id: String) -> bool {
        if !self.model_backend.operations_available() {
            return self.model_operations_unavailable("load", &profile_id);
        }
        self.model_operation = Some(("Starting local model…".into(), true));
        let queue = self.queue.clone();
        let backend = self.model_backend.clone();
        let profile = profile_id.clone();
        spawn_worker(queue, move || match backend.load_profile(&profile) {
            Ok(msg) => AppEvent::ModelOperation {
                message: msg,
                ok: true,
                refresh_status: false,
            },
            Err(e) => AppEvent::ModelOperation {
                message: e,
                ok: false,
                refresh_status: false,
            },
        });
        true
    }

    pub fn settings_load_profile(&mut self, profile_id: String, cx: &mut gpui::Context<Self>) {
        self.settings_load_profile_internal(profile_id);
        cx.notify();
    }

    pub fn settings_stop_model_internal(&mut self) -> bool {
        if !self.model_backend.operations_available() {
            return self.model_operations_unavailable("stop", "");
        }
        let queue = self.queue.clone();
        let backend = self.model_backend.clone();
        spawn_worker(queue, move || match backend.stop() {
            Ok(msg) => AppEvent::ModelOperation {
                message: msg,
                ok: true,
                refresh_status: true,
            },
            Err(e) => AppEvent::ModelOperation {
                message: e,
                ok: false,
                refresh_status: false,
            },
        });
        true
    }

    pub fn settings_stop_model(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings_stop_model_internal();
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Onboarding
    // ------------------------------------------------------------------

    pub fn onboarding_next(&mut self, cx: &mut gpui::Context<Self>) {
        if self.onboarding_step + 1 < ONBOARDING_STEPS {
            self.onboarding_step += 1;
        }
        cx.notify();
    }

    pub fn onboarding_back(&mut self) {
        self.onboarding_step = self.onboarding_step.saturating_sub(1);
    }

    pub fn onboarding_skip(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings.onboarding_done = true;
        self.save_settings();
        self.view = ViewMode::Bar;
        crate::services::log::log_event("onboarding", serde_json::json!({"outcome": "skipped"}));
        cx.notify();
    }

    pub fn onboarding_finish(&mut self, cx: &mut gpui::Context<Self>) {
        self.settings.onboarding_done = true;
        self.save_settings();
        self.view = ViewMode::Bar;
        crate::services::log::log_event("onboarding", serde_json::json!({"outcome": "finished"}));
        cx.notify();
    }

    /// Run one of the onboarding test inputs (switches to the bar).
    pub fn onboarding_try_command(&mut self, command: &str, cx: &mut gpui::Context<Self>) {
        self.settings.onboarding_done = true;
        self.save_settings();
        self.view = ViewMode::Bar;
        self.submit_text(command, cx);
    }

    // ------------------------------------------------------------------
    // Auto-hide / layout helpers
    // ------------------------------------------------------------------

    pub fn handle_ipc_stop(&mut self, cx: &mut gpui::Context<Self>) {
        self.stop_internal(Instant::now(), cx);
    }

    pub fn set_window_hidden_state(&mut self, cx: &mut gpui::Context<Self>) {
        self.stop_internal(Instant::now(), cx);
        self.input_draft.clear();
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{LocalModelBackend, ModelBackend};
    use sky_agent::ChatModelAdapter;
    use sky_core::Action;
    use sky_core::Settings;
    use sky_model::{ChatModel, ChatRequest, ChatResponse, FakeChatModel, FakeReply};
    use sky_platform::{FakeDriver, Frame, PlatformDriver, RecordedAction};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn temp_settings_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sky-app-store-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("settings.json")
    }

    fn store_with_chat(chat: Arc<dyn ChatModel>, configured: bool) -> (AppStore, Arc<FakeDriver>) {
        let driver = Arc::new(FakeDriver::new());
        let adapter: Arc<dyn sky_agent::AgentModel> = Arc::new(ChatModelAdapter::new(chat));
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let queue = EventQueue::new();
        let engine = TurnEngine::spawn(
            adapter,
            driver.clone(),
            agent_settings(&settings),
            queue.clone(),
            crate::services::UiWake::none(),
        );
        let models = ModelsConfig::embedded().unwrap();
        let model_info = ModelInfo {
            configured,
            label: "Local · linux_fast (test)".into(),
        };
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-app-no-models"),
        ));
        let store = AppStore::new(
            settings,
            temp_settings_path("store"),
            models,
            driver.clone() as Arc<dyn PlatformDriver>,
            engine,
            model_info,
            model_backend,
            queue,
        );
        (store, driver)
    }

    fn offline_fake() -> Arc<dyn ChatModel> {
        Arc::new(FakeChatModel::new(vec![FakeReply::error(
            "Local model offline — fast commands still work",
        )]))
    }

    fn fake_chat(replies: Vec<FakeReply>) -> Arc<FakeChatModel> {
        Arc::new(FakeChatModel::new(replies))
    }

    fn pump_until<F>(store: &mut AppStore, mut pred: F)
    where
        F: FnMut(&AppStore) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let events = store.queue.drain();
            for event in events {
                store.handle_event_no_cx(event, Instant::now());
            }
            if pred(store) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for store state (phase={:?}, error={:?}, review={})",
                store.bar.phase,
                store.bar.error,
                store.review.is_pending()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn production_path_label_hello_fast_path_uses_agent_with_zero_model_or_capture() {
        let fake = fake_chat(vec![]);
        let (mut store, driver) = store_with_chat(fake.clone(), true);
        store.submit_text_no_cx("label Hello");
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });
        assert_eq!(store.overlay.marks().len(), 1);
        assert_eq!(
            store.overlay.marks()[0],
            crate::state::overlay::Mark::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0
            }
        );
        assert_eq!(fake.call_count(), 0, "fast path must not call model");
        assert_eq!(driver.capture_count(), 0);
        assert_eq!(store.last_turn_kind, Some(OutcomeKind::Done));
        let callback = store.overlay.last_callback_latency_us().unwrap();
        let update = store.overlay.last_update_latency_us().unwrap();
        assert!(callback < 15_000, "overlay callback latency {callback}us");
        assert!(update < 20_000, "overlay update latency {update}us");
        assert_eq!(store.bar.error, "");
    }

    #[test]
    fn production_path_scroll_executes_through_driver_with_zero_model() {
        let fake = fake_chat(vec![]);
        let (mut store, driver) = store_with_chat(fake.clone(), true);
        store.submit_text_no_cx("scroll down");
        pump_until(&mut store, |s| s.completed_turns >= 1);
        assert_eq!(fake.call_count(), 0);
        assert_eq!(driver.capture_count(), 0);
        assert!(driver.actions().contains(&RecordedAction::Scroll(600)));
        assert_eq!(store.bar.phase, BarPhase::Answer);
    }

    #[test]
    fn production_path_model_chat_routes_through_agent_chat_model_adapter() {
        let fake = fake_chat(vec![FakeReply::text("Hello from the local model.")]);
        let (mut store, driver) = store_with_chat(fake.clone(), true);
        store.submit_text_no_cx("hello there");
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });
        assert_eq!(fake.call_count(), 1);
        assert_eq!(store.bar.answer, "Hello from the local model.");
        assert_eq!(driver.capture_count(), 0);
        let req = &fake.requests()[0];
        // System prompt comes from sky-agent prompt.rs; no raw app prompt.
        assert!(matches!(req.messages[0].role, sky_model::Role::System));
        assert!(!req.messages.is_empty());
        let user_text: String = req.messages[1]
            .content
            .iter()
            .filter_map(|p| match p {
                sky_model::ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(user_text.contains("hello there"));
        assert!(req.response_format.is_none(), "Chat route sends no schema");
    }

    #[test]
    fn production_path_review_allow_once_executes_exactly_once() {
        let fake = fake_chat(vec![
            FakeReply::text(
                serde_json::json!({
                    "steps": [{"action": "click", "x": 500, "y": 500}]
                })
                .to_string(),
            ),
            FakeReply::text(serde_json::json!({"answer": "Clicked."}).to_string()),
        ]);
        let (mut store, driver) = store_with_chat(fake.clone(), true);
        driver.set_frames(vec![Frame::solid(8, 8, [10, 20, 30, 255])]);
        store.submit_text_no_cx("click the Save button");
        pump_until(&mut store, |s| s.review.is_pending());
        assert_eq!(
            store.review.pending().unwrap().action,
            Action::Click {
                x: Some(500.0),
                y: Some(500.0)
            }
        );
        assert_eq!(store.bar.phase, BarPhase::Thinking);
        assert_eq!(store.review.focus(), crate::state::ReviewFocus::AllowOnce);
        // Model cannot self-confirm; nothing executed before Allow once.
        assert!(driver.actions().is_empty());
        assert!(store.review_activate_internal());
        assert!(!store.review.is_pending());
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });
        assert_eq!(
            driver.actions(),
            vec![RecordedAction::Click {
                kind: sky_platform::ClickKind::Left,
                at: Some((500, 500))
            }]
        );
        assert_eq!(
            driver.capture_count(),
            2,
            "initial + fresh verification frame"
        );
        assert_eq!(fake.call_count(), 2);
        // One-shot: a second activation does nothing and cannot re-execute.
        assert!(!store.review_activate_internal());
        assert_eq!(driver.actions().len(), 1);
    }

    #[test]
    fn production_path_review_cancel_executes_nothing() {
        let fake = fake_chat(vec![FakeReply::text(
            serde_json::json!({
                "steps": [{"action": "type", "text": "hello"}]
            })
            .to_string(),
        )]);
        let (mut store, driver) = store_with_chat(fake.clone(), true);
        driver.set_frames(vec![Frame::solid(8, 8, [10, 20, 30, 255])]);
        store.submit_text_no_cx("fill in the field with hello on screen");
        pump_until(&mut store, |s| s.review.is_pending());
        assert!(store.cancel_review_internal());
        assert!(!store.review.is_pending());
        pump_until(&mut store, |s| s.completed_turns >= 1);
        assert_eq!(store.last_turn_kind, Some(OutcomeKind::Denied));
        assert!(driver.actions().is_empty());
        assert_eq!(fake.call_count(), 1);
        assert!(!store.review_activate_internal());
    }

    #[test]
    fn production_path_stop_fast_command_clears_overlay_and_bumps_epoch() {
        let fake = fake_chat(vec![]);
        let (mut store, _driver) = store_with_chat(fake.clone(), true);
        store.submit_text_no_cx("label Hello");
        pump_until(&mut store, |s| s.completed_turns >= 1);
        assert_eq!(store.overlay.marks().len(), 1);
        let before = store.session.current();
        store.submit_text_no_cx("stop");
        pump_until(&mut store, |s| s.completed_turns >= 2);
        assert!(store.session.current() > before);
        assert!(store.overlay.marks().is_empty());
        assert_eq!(store.bar.phase, BarPhase::Idle);
        assert_eq!(fake.call_count(), 0);
    }

    #[test]
    fn offline_model_route_fails_honestly_never_fake_success() {
        let (mut store, driver) = store_with_chat(offline_fake(), false);
        assert!(!store.backend_online);
        store.submit_text_no_cx("summarize this");
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Error
        });
        assert!(store.bar.error.contains("Local model offline"));
        assert!(store.bar.answer.is_empty());
        assert!(store.overlay.marks().is_empty());
        assert!(driver.actions().is_empty());
        assert_eq!(driver.capture_count(), 0);
    }

    #[test]
    fn unmatched_request_does_not_call_driver_or_capture() {
        let (mut store, driver) = store_with_chat(offline_fake(), false);
        store.submit_text_no_cx("hello there");
        pump_until(&mut store, |s| s.completed_turns >= 1);
        assert_eq!(store.bar.phase, BarPhase::Error);
        assert!(driver.actions().is_empty());
        assert_eq!(driver.capture_count(), 0);
    }

    #[test]
    fn stop_clears_answer_and_bumps_epoch() {
        let fake = fake_chat(vec![]);
        let (mut store, _driver) = store_with_chat(fake, true);
        store.submit_text_no_cx("label Hello");
        pump_until(&mut store, |s| s.completed_turns >= 1);
        let epoch = store.session.current();
        store.stop_no_cx();
        assert_eq!(store.bar.phase, BarPhase::Idle);
        assert!(!store.session.is_current(epoch));
        assert!(store.overlay.marks().is_empty());
    }

    #[test]
    fn record_is_opt_in_and_does_not_execute_when_disabled() {
        let fake = fake_chat(vec![]);
        let (mut store, driver) = store_with_chat(fake.clone(), true);
        assert!(!store.settings.record_enabled);
        store.submit_text_no_cx("record 3");
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Error
        });
        assert!(store.bar.error.to_lowercase().contains("recording"));
        assert!(driver.actions().is_empty());
        assert_eq!(fake.call_count(), 0);
    }

    #[test]
    fn review_state_is_rust_owned_and_approves_once() {
        let (mut store, _driver) = store_with_chat(offline_fake(), true);
        store.settings.record_enabled = false;
        let now_ms = 1_000;
        let out = store
            .review
            .propose_model_action(
                sky_core::Action::Click {
                    x: Some(500.0),
                    y: Some(250.0),
                },
                now_ms,
            )
            .unwrap();
        assert!(matches!(
            out,
            crate::state::review::ReviewOutcome::NeedsApproval(_)
        ));
        store.bar.begin_thinking("Waiting for your approval…");
        let action = store.review.approve_once(1_500).unwrap();
        assert_eq!(
            action,
            sky_core::Action::Click {
                x: Some(500.0),
                y: Some(250.0)
            }
        );
        assert!(store.review.approve_once(1_600).is_err());
    }

    #[test]
    fn model_download_load_stop_are_honestly_unavailable() {
        let (mut store, _driver) = store_with_chat(offline_fake(), false);
        assert!(!store.model_operations_available());
        assert!(store.settings_download_selected_internal());
        let (msg, ok) = store.model_operation.clone().unwrap();
        assert!(!ok);
        assert!(msg.contains("not available"));
        assert!(store
            .model_status
            .values()
            .all(|s| *s != ModelUiStatus::Downloading));
        assert!(store.settings_load_profile_internal("linux_fast".to_string()));
        let (msg, ok) = store.model_operation.clone().unwrap();
        assert!(!ok);
        assert!(msg.contains("not available"));
        assert!(store.settings_stop_model_internal());
        let (msg, ok) = store.model_operation.clone().unwrap();
        assert!(!ok);
        assert!(msg.contains("not available"));
        assert!(store.settings_model_primary_internal());
        let (msg, ok) = store.model_operation.clone().unwrap();
        assert!(!ok);
        assert!(msg.contains("not available"));
    }

    #[test]
    fn window_sizes_follow_view_and_result_state() {
        let fake = fake_chat(vec![]);
        let (mut store, _driver) = store_with_chat(fake, true);
        assert_eq!(store.desired_window_size(), (380.0, 64.0));
        store.submit_text_no_cx("label Hello");
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });
        assert_eq!(store.desired_window_size(), (380.0, 132.0));
        store.view = ViewMode::Settings;
        assert_eq!(store.desired_window_size(), (620.0, 640.0));
        store.view = ViewMode::Onboarding;
        assert_eq!(store.desired_window_size(), (560.0, 540.0));
    }

    // Blocking fake ChatModel used to verify cancellation through ChatModelAdapter.
    struct BlockingChatModel {
        started: Arc<(Mutex<bool>, std::sync::Condvar)>,
        cancelled: Arc<AtomicBool>,
    }

    impl ChatModel for BlockingChatModel {
        fn model_name(&self) -> &str {
            "fake-blocking"
        }

        fn chat(
            &self,
            _request: &ChatRequest,
            cancel: &(dyn Fn() -> bool + Send + Sync),
            _on_delta: &mut dyn FnMut(&str),
        ) -> Result<ChatResponse, sky_core::SkyError> {
            let (lock, cv) = &*self.started;
            *lock.lock().unwrap() = true;
            cv.notify_all();
            loop {
                if cancel() {
                    self.cancelled.store(true, Ordering::SeqCst);
                    return Err(sky_core::SkyError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    #[test]
    fn production_path_stop_cancels_inflight_model_turn_via_epoch() {
        let started = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let model = Arc::new(BlockingChatModel {
            started: started.clone(),
            cancelled: cancelled.clone(),
        });
        let (mut store, driver) = store_with_chat(model, true);
        let epoch_before = store.session.current();
        store.submit_text_no_cx("hello there");
        let deadline = Instant::now() + Duration::from_secs(3);
        {
            let (lock, cv) = &*started;
            let mut running = lock.lock().unwrap();
            while !*running {
                let (g, res) = cv.wait_timeout(running, Duration::from_millis(10)).unwrap();
                running = g;
                if Instant::now() >= deadline {
                    break;
                }
                let _ = res;
            }
            assert!(*running, "model call did not start");
        }
        store.stop_no_cx();
        pump_until(&mut store, |s| s.completed_turns >= 1);
        assert!(store.session.current() > epoch_before);
        assert!(cancelled.load(Ordering::SeqCst));
        assert_eq!(store.bar.phase, BarPhase::Idle);
        assert_eq!(store.bar.answer, "");
        assert!(driver.actions().is_empty());
        assert_eq!(driver.capture_count(), 0);
    }

    #[test]
    fn new_submission_drops_stale_turn_result() {
        let started = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let model = Arc::new(BlockingChatModel {
            started: started.clone(),
            cancelled: cancelled.clone(),
        });
        let (mut store, _driver) = store_with_chat(model, true);
        store.submit_text_no_cx("hello there");
        let deadline = Instant::now() + Duration::from_secs(3);
        let (lock, cv) = &*started;
        let mut running = lock.lock().unwrap();
        while !*running && Instant::now() < deadline {
            let (g, _) = cv.wait_timeout(running, Duration::from_millis(10)).unwrap();
            running = g;
        }
        assert!(*running, "model call did not start");
        drop(running);
        // Second submit bumps session; old model cancels and its finished event
        // must not overwrite the new turn's result.
        store.submit_text_no_cx("label New");
        pump_until(&mut store, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });
        assert!(cancelled.load(Ordering::SeqCst));
        assert_eq!(store.bar.answer, "Label shown");
        assert_eq!(
            store.overlay.marks()[0],
            crate::state::overlay::Mark::Label {
                text: "New".into(),
                x: 500.0,
                y: 400.0
            }
        );
    }
}
