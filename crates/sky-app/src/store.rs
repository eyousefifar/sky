//! Application store: one GPUI entity shared by the bar and overlay windows.
//! Pure state machines live in `state/`; this module wires them together with
//! usecase-style methods that spawn blocking work on OS threads and apply
//! results only while the session epoch is current.

use crate::i18n;
use crate::services::{
    describe_action, execute_driver_action, spawn_worker, AppEvent, AssistantBackend, EventQueue,
    ModelBackend, ModelUiStatus,
};
use crate::state::settings_state::{
    cycle_appearance, cycle_language, cycle_pointer_mode, cycle_profile, profile_summary,
    ProfileSummary,
};
use crate::state::{BarPhase, BarState, EscAction, History, OverlayState, ReviewState};
use sky_core::config::LanguageSetting;
use sky_core::{Language, LocalCommand, LocalCommandParser, ModelsConfig, Session, Settings};
use sky_platform::PlatformDriver;
use std::collections::BTreeMap;
use std::path::PathBuf;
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
    pub parser: LocalCommandParser,
    pub view: ViewMode,
    pub bar: BarState,
    pub history: History,
    pub overlay: OverlayState,
    pub review: ReviewState,
    pub driver: Arc<dyn PlatformDriver>,
    pub backend: Arc<dyn AssistantBackend>,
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
}

impl AppStore {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        settings: Settings,
        settings_path: PathBuf,
        models: ModelsConfig,
        driver: Arc<dyn PlatformDriver>,
        backend: Arc<dyn AssistantBackend>,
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
        let backend_online = backend.is_online();
        Self {
            session: Session::new(),
            settings,
            settings_path,
            models,
            parser: LocalCommandParser::new(),
            view,
            bar: BarState::new(),
            history: History::default(),
            overlay: OverlayState::new(),
            review: ReviewState::new(),
            driver,
            backend,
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
            self.backend.label()
        } else {
            format!("Local · {} · offline", self.settings.model_profile)
        }
    }

    // ------------------------------------------------------------------
    // Turn submission & local fast path
    // ------------------------------------------------------------------

    /// Submit typed text. Fast path runs with zero model/screenshot calls;
    /// unmatched text goes to the local model backend and reports offline
    /// honestly when no server is reachable.
    pub fn submit_text(&mut self, raw: &str, cx: &mut gpui::Context<Self>) {
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }
        let now = Instant::now();
        let epoch = self.session.bump();
        let guard = self.session.guard();
        self.history.push(text.clone());
        self.overlay.record_submit(now);
        self.review.cancel();
        self.input_draft.clear();
        let lang = self.settings.language;
        let matched = self.parser.match_command(&text, self.parser_language());
        match matched {
            Some(LocalCommand::Stop) => {
                self.stop_internal(now, cx);
            }
            Some(LocalCommand::Action(action)) => {
                crate::services::log::log_event(
                    "turn",
                    serde_json::json!({
                        "route": "fast",
                        "action": action.name(),
                        "chars": text.chars().count(),
                        "epoch": epoch,
                    }),
                );
                self.dispatch_action(action, guard, now, cx);
            }
            None => {
                if self.backend_online {
                    self.bar.begin_thinking(i18n::status_thinking(lang));
                    let queue = self.queue.clone();
                    let backend = self.backend.clone();
                    let guard2 = guard.clone();
                    let prompt = text.clone();
                    crate::services::log::log_event(
                        "turn",
                        serde_json::json!({
                            "route": "model",
                            "chars": text.chars().count(),
                            "epoch": epoch,
                        }),
                    );
                    spawn_worker(queue, move || {
                        let result = backend.ask(&prompt, &guard2);
                        AppEvent::AssistantResult { epoch, result }
                    });
                } else {
                    self.bar
                        .error(i18n::offline_message(lang), i18n::status_error(lang));
                    crate::services::log::log_event(
                        "turn",
                        serde_json::json!({
                            "route": "model_offline",
                            "chars": text.chars().count(),
                            "epoch": epoch,
                        }),
                    );
                }
            }
        }
        cx.notify();
    }

    pub fn submit_text_no_cx(&mut self, raw: &str) {
        // Test/helper path: same as submit_text without notifying.
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }
        let now = Instant::now();
        let epoch = self.session.bump();
        let guard = self.session.guard();
        self.history.push(text.clone());
        self.overlay.record_submit(now);
        self.input_draft.clear();
        let lang = self.settings.language;
        let matched = self.parser.match_command(&text, self.parser_language());
        match matched {
            Some(LocalCommand::Stop) => {
                self.session.bump();
                self.review.cancel();
                self.overlay.clear();
                self.bar.stop(now, i18n::status_stopped(lang));
            }
            Some(LocalCommand::Action(action)) => {
                if self.overlay.apply_action(&action, now) {
                    let latency = self.overlay.last_update_latency_us().unwrap_or(0);
                    self.last_action_latency_us = Some(latency);
                    self.parser.completed(&action);
                    self.bar
                        .answer(describe_action(&action), i18n::status_done(lang));
                    crate::services::log::log_event(
                        "overlay_update",
                        serde_json::json!({
                            "latency_us": latency,
                            "generation": self.overlay.generation(),
                            "action": action.name(),
                        }),
                    );
                } else if matches!(action, sky_core::Action::Record { .. })
                    && !self.settings.record_enabled
                {
                    self.bar.error(
                        "Screen recording is off — enable it in Settings".to_string(),
                        i18n::status_error(lang),
                    );
                } else {
                    self.bar.begin_thinking(i18n::status_thinking(lang));
                }
            }
            None => {
                if self.backend_online {
                    self.bar.begin_thinking(i18n::status_thinking(lang));
                } else {
                    self.bar
                        .error(i18n::offline_message(lang), i18n::status_error(lang));
                }
            }
        }
        let _ = (epoch, guard);
    }

    fn dispatch_action(
        &mut self,
        action: sky_core::Action,
        guard: sky_core::EpochGuard,
        now: Instant,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.overlay.apply_action(&action, now) {
            let latency = self.overlay.last_update_latency_us().unwrap_or(0);
            self.last_action_latency_us = Some(latency);
            self.parser.completed(&action);
            self.bar.answer(
                describe_action(&action),
                i18n::status_done(self.settings.language),
            );
            crate::services::log::log_event(
                "overlay_update",
                serde_json::json!({
                    "latency_us": latency,
                    "generation": self.overlay.generation(),
                    "action": action.name(),
                }),
            );
            cx.notify();
            return;
        }
        if matches!(action, sky_core::Action::Record { .. }) && !self.settings.record_enabled {
            self.bar.error(
                "Screen recording is off — enable it in Settings",
                i18n::status_error(self.settings.language),
            );
            cx.notify();
            return;
        }
        self.bar
            .begin_thinking(i18n::status_thinking(self.settings.language));
        let epoch = guard.epoch();
        let queue = self.queue.clone();
        let driver = self.driver.clone();
        let action2 = action.clone();
        spawn_worker(queue, move || {
            let started = Instant::now();
            let result = execute_driver_action(driver.as_ref(), &action2, &guard);
            AppEvent::ActionResult {
                epoch,
                action: action2,
                result,
                elapsed_us: started.elapsed().as_micros().min(u64::MAX as u128) as u64,
            }
        });
        crate::services::log::log_event(
            "action_dispatch",
            serde_json::json!({"action": action.name(), "epoch": epoch}),
        );
    }

    /// Cancel current work, cancel pending review, clear marks. Bumps epoch.
    pub fn stop_internal(&mut self, now: Instant, cx: &mut gpui::Context<Self>) {
        self.session.bump();
        self.review.cancel();
        self.overlay.clear();
        self.parser.reset();
        self.bar
            .stop(now, i18n::status_stopped(self.settings.language));
        crate::services::log::log_event("stop", serde_json::json!({"source": "stop"}));
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut gpui::Context<Self>) {
        self.stop_internal(Instant::now(), cx);
    }

    /// Esc key. Returns what the view should do (hide window etc.).
    pub fn handle_escape(&mut self, now: Instant, cx: &mut gpui::Context<Self>) -> EscAction {
        let has_review = self.review.is_pending();
        if has_review {
            self.review.cancel();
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
                self.overlay.clear();
                crate::services::log::log_event("stop", serde_json::json!({"source": "escape"}));
            }
            EscAction::Hide => {
                self.session.bump();
                self.review.cancel();
                self.overlay.clear();
                self.parser.reset();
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
    // Mic / PTT (honest stub until sky-speech lands)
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
    // Review / approval (Rust-owned; model cannot self-confirm)
    // ------------------------------------------------------------------

    /// Propose a model action; risky actions open the review sheet. Returns
    /// true if a review is now pending.
    pub fn propose_model_action(
        &mut self,
        action: sky_core::Action,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let now_ms = now_ms();
        match self.review.propose_model_action(action, now_ms) {
            Ok(crate::state::ReviewOutcome::NeedsApproval(pending)) => {
                self.bar
                    .begin_thinking(i18n::status_waiting_approval(self.settings.language));
                crate::services::log::log_event(
                    "review",
                    serde_json::json!({
                        "decision": "pending",
                        "action": pending.action.name(),
                    }),
                );
                cx.notify();
                true
            }
            Ok(crate::state::ReviewOutcome::ExecuteNow(action)) => {
                let guard = self.session.guard();
                self.dispatch_action(action, guard, Instant::now(), cx);
                false
            }
            Err(e) => {
                self.bar.error(
                    format!("Rejected unsafe action: {e}"),
                    i18n::status_error(self.settings.language),
                );
                cx.notify();
                false
            }
        }
    }

    pub fn review_focus_next(&mut self, cx: &mut gpui::Context<Self>) {
        self.review.focus_next();
        cx.notify();
    }

    pub fn review_activate(&mut self, cx: &mut gpui::Context<Self>) {
        let now_ms = now_ms();
        match self.review.activate(now_ms) {
            Ok(Some(action)) => {
                crate::services::log::log_event(
                    "review",
                    serde_json::json!({"decision": "allow_once", "action": action.name()}),
                );
                let guard = self.session.guard();
                self.dispatch_action(action, guard, Instant::now(), cx);
            }
            Ok(None) => {
                crate::services::log::log_event(
                    "review",
                    serde_json::json!({"decision": "cancel"}),
                );
                self.session.bump();
                self.bar
                    .set_idle(i18n::status_stopped(self.settings.language));
                cx.notify();
            }
            Err(e) => {
                self.bar
                    .error(e, i18n::status_error(self.settings.language));
                cx.notify();
            }
        }
    }

    pub fn cancel_review(&mut self, cx: &mut gpui::Context<Self>) {
        if self.review.is_pending() {
            self.review.cancel();
            self.session.bump();
            self.bar
                .set_idle(i18n::status_stopped(self.settings.language));
            crate::services::log::log_event("review", serde_json::json!({"decision": "cancel"}));
            cx.notify();
        }
    }

    // ------------------------------------------------------------------
    // Events from worker threads / IPC
    // ------------------------------------------------------------------

    /// Apply one background event. Stale epoch results are dropped. Returns
    /// true if UI-visible state changed.
    pub fn handle_event(
        &mut self,
        event: AppEvent,
        _now: Instant,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let lang = self.settings.language;
        match event {
            AppEvent::ActionResult {
                epoch,
                action,
                result,
                elapsed_us,
            } => {
                if !self.session.is_current(epoch) {
                    crate::services::log::log_event(
                        "stale_result_dropped",
                        serde_json::json!({"action": action.name(), "epoch": epoch}),
                    );
                    return false;
                }
                self.last_action_latency_us = Some(elapsed_us);
                match result {
                    Ok(summary) => {
                        self.parser.completed(&action);
                        self.bar.answer(summary, i18n::status_done(lang));
                        crate::services::log::log_event(
                            "action_done",
                            serde_json::json!({
                                "action": action.name(),
                                "ok": true,
                                "latency_us": elapsed_us,
                            }),
                        );
                    }
                    Err(err) => {
                        self.bar.error(err.clone(), i18n::status_error(lang));
                        crate::services::log::log_event(
                            "action_done",
                            serde_json::json!({
                                "action": action.name(),
                                "ok": false,
                                "error": err,
                                "latency_us": elapsed_us,
                            }),
                        );
                    }
                }
                cx.notify();
                true
            }
            AppEvent::AssistantResult { epoch, result } => {
                if !self.session.is_current(epoch) {
                    crate::services::log::log_event(
                        "stale_result_dropped",
                        serde_json::json!({"route": "model", "epoch": epoch}),
                    );
                    return false;
                }
                match result {
                    Ok(answer) => {
                        self.bar.answer(answer, i18n::status_done(lang));
                        crate::services::log::log_event(
                            "model_done",
                            serde_json::json!({"ok": true}),
                        );
                    }
                    Err(err) => {
                        self.bar.error(err, i18n::status_error(lang));
                        crate::services::log::log_event(
                            "model_done",
                            serde_json::json!({"ok": false}),
                        );
                    }
                }
                cx.notify();
                true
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
                cx.notify();
                true
            }
        }
    }

    /// Periodic UI tick: auto-dismiss overlay marks and expire stale review.
    /// Returns true if something changed.
    pub fn tick(&mut self, now: Instant, cx: &mut gpui::Context<Self>) -> bool {
        let mut changed = false;
        if self.overlay.expire(now) {
            changed = true;
        }
        let now_ms = now_ms();
        if self.review.is_pending() && self.review.expire(now_ms) {
            self.bar.error(
                "Approval request timed out — nothing was executed",
                i18n::status_error(self.settings.language),
            );
            crate::services::log::log_event("review", serde_json::json!({"decision": "timeout"}));
            changed = true;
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
            // Update backend profile label via refresh hook if needed.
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

    /// Primary model button: download when files are missing, load when ready.
    pub fn settings_model_primary(&mut self, cx: &mut gpui::Context<Self>) {
        let profile_id = self.settings.model_profile.clone();
        let Some(summary) = profile_summary(&self.models, &profile_id) else {
            self.model_operation = Some(("Unknown profile".into(), false));
            cx.notify();
            return;
        };
        let ready = summary.model_ids.iter().all(|id| {
            self.model_status
                .get(id)
                .map(|s| s.is_ready())
                .unwrap_or(false)
        });
        if ready {
            self.settings_load_profile(profile_id, cx);
        } else {
            self.settings_download_selected(cx);
        }
    }

    pub fn settings_download_selected(&mut self, cx: &mut gpui::Context<Self>) {
        let profile_id = self.settings.model_profile.clone();
        let Some(summary) = profile_summary(&self.models, &profile_id) else {
            return;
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
            cx.notify();
            return;
        }
        let pending_count = pending.len();
        for id in &pending {
            self.model_status
                .insert(id.clone(), ModelUiStatus::Downloading);
        }
        self.model_operation = Some(("Download requested…".into(), true));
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
        cx.notify();
    }

    pub fn settings_load_profile(&mut self, profile_id: String, cx: &mut gpui::Context<Self>) {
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
        cx.notify();
    }

    pub fn settings_stop_model(&mut self, cx: &mut gpui::Context<Self>) {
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
    use crate::services::{LocalModelBackend, LocalModelHttpBackend};
    use sky_core::Settings;
    use sky_platform::{FakeDriver, PlatformDriver};
    use std::sync::Arc;

    fn store_with(backend_online: bool) -> (AppStore, Arc<FakeDriver>) {
        let driver = Arc::new(FakeDriver::new());
        let models = ModelsConfig::embedded().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "sky-app-store-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let settings_path = dir.join("settings.json");
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let backend: Arc<dyn AssistantBackend> = if backend_online {
            Arc::new(LocalModelHttpBackend::from_env("linux_fast"))
        } else {
            Arc::new(LocalModelHttpBackend::with_port(1, "linux_fast"))
        };
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-app-no-models"),
        ));
        let store = AppStore::new(
            settings,
            settings_path,
            models,
            driver.clone() as Arc<dyn PlatformDriver>,
            backend,
            model_backend,
            EventQueue::new(),
        );
        (store, driver)
    }

    #[test]
    fn label_hello_fast_path_updates_overlay_with_latency() {
        let (mut store, _driver) = store_with(true);
        store.submit_text_no_cx("label Hello");
        assert_eq!(store.bar.phase, BarPhase::Answer);
        assert_eq!(store.overlay.marks().len(), 1);
        assert_eq!(
            store.overlay.marks()[0],
            crate::state::overlay::Mark::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0
            }
        );
        let latency = store.overlay.last_update_latency_us().unwrap();
        assert!(
            latency < 15_000,
            "in-app latency {latency}us should be well under 15ms"
        );
    }

    #[test]
    fn unmatched_request_is_honestly_offline_never_fake_success() {
        let (mut store, _driver) = store_with(true);
        assert!(!store.backend_online);
        store.submit_text_no_cx("summarize this screen");
        assert_eq!(store.bar.phase, BarPhase::Error);
        assert!(store.bar.error.contains("Local model offline"));
        assert!(store.bar.answer.is_empty());
        assert!(store.overlay.marks().is_empty());
    }

    #[test]
    fn stop_clears_answer_and_bumps_epoch() {
        let (mut store, _driver) = store_with(true);
        store.submit_text_no_cx("label Hello");
        let epoch = store.session.current();
        // Direct state stop via same logic as stop_internal without cx.
        store.session.bump();
        store.review.cancel();
        store.overlay.clear();
        store.parser.reset();
        store.bar.stop(Instant::now(), "Stopped");
        assert_eq!(store.bar.phase, BarPhase::Idle);
        assert!(!store.session.is_current(epoch));
        assert!(store.overlay.marks().is_empty());
    }

    #[test]
    fn unmatched_request_does_not_call_driver() {
        let (mut store, driver) = store_with(true);
        store.submit_text_no_cx("hello there");
        assert_eq!(store.bar.phase, BarPhase::Error);
        assert!(driver.actions().is_empty());
        assert_eq!(driver.capture_count(), 0);
    }

    #[test]
    fn record_is_opt_in_and_does_not_execute_when_disabled() {
        let (mut store, _driver) = store_with(true);
        assert!(!store.settings.record_enabled);
        store.submit_text_no_cx("record 3");
        assert_eq!(store.bar.phase, BarPhase::Error);
        assert!(store.bar.error.to_lowercase().contains("recording"));
    }

    #[test]
    fn review_state_is_rust_owned_and_approves_once() {
        let (mut store, _driver) = store_with(true);
        store.settings.record_enabled = false;
        // propose_model_action requires Context; exercise the review store directly.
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
        assert!(matches!(out, crate::state::ReviewOutcome::NeedsApproval(_)));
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
    fn window_sizes_follow_view_and_result_state() {
        let (mut store, _driver) = store_with(true);
        assert_eq!(store.desired_window_size(), (380.0, 64.0));
        store.submit_text_no_cx("label Hello");
        assert_eq!(store.desired_window_size(), (380.0, 132.0));
        store.view = ViewMode::Settings;
        assert_eq!(store.desired_window_size(), (620.0, 640.0));
        store.view = ViewMode::Onboarding;
        assert_eq!(store.desired_window_size(), (560.0, 540.0));
    }
}
