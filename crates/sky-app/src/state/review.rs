//! Review/approval store. Approval is Rust-owned, one-shot, in-memory; the
//! model output can never set "confirmed". Uses `sky-agent`'s single guard so
//! there is exactly one approval state machine in the app.

use crate::i18n;
use sky_agent::{action_summary, ApprovalDecision, Guard, GuardDecision, PendingAction};
use sky_core::config::LanguageSetting;
use sky_core::{Action, ActionError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFocus {
    AllowOnce,
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReviewOutcome {
    /// Non-risky action (or safe) may run without review.
    ExecuteNow(Action),
    /// Risky action is waiting for local approval; nothing has executed.
    NeedsApproval(PendingAction),
}

#[derive(Debug, Clone)]
pub struct ReviewState {
    guard: Guard,
    pending: Option<PendingAction>,
    focus: ReviewFocus,
    last_error: Option<String>,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self::new()
    }
}

impl ReviewState {
    pub fn new() -> Self {
        Self {
            guard: Guard::default(),
            pending: None,
            focus: ReviewFocus::AllowOnce,
            last_error: None,
        }
    }

    pub fn with_timeout_ms(timeout_ms: u64) -> Self {
        Self {
            guard: Guard::new(timeout_ms),
            pending: None,
            focus: ReviewFocus::AllowOnce,
            last_error: None,
        }
    }

    pub fn pending(&self) -> Option<&PendingAction> {
        self.pending.as_ref()
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn focus(&self) -> ReviewFocus {
        self.focus
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Localized review error for rendering. Our own states use stable error
    /// codes; backend errors from the guard are passed through unchanged.
    pub fn last_error_localized(&self, lang: LanguageSetting) -> Option<String> {
        match self.last_error.as_deref()? {
            "review.no_pending" => Some(i18n::review_error_no_pending(lang).to_string()),
            "review.denied" => Some(i18n::review_error_denied(lang).to_string()),
            "review.timeout" => Some(i18n::review_error_timeout(lang).to_string()),
            "review.window_changed" => Some(i18n::review_error_window_changed(lang).to_string()),
            other => Some(other.to_string()),
        }
    }

    pub fn timeout_ms(&self) -> u64 {
        self.guard.timeout_ms()
    }

    /// Present a pending action owned by the production `sky_agent::Agent`
    /// guard. The UI only displays it and reports the local decision back to
    /// the agent's `Approver`; the agent guard remains the single authority and
    /// consumes the decision exactly once.
    pub fn present_pending(&mut self, pending: PendingAction) {
        self.pending = Some(pending);
        self.focus = ReviewFocus::AllowOnce;
        self.last_error = None;
    }

    /// Clear local pending display without touching the agent guard.
    pub fn dismiss(&mut self) {
        self.pending = None;
    }

    /// Propose an action from the model. Risky actions become a pending review;
    /// nothing is executed here. Invalid actions are rejected.
    pub fn propose_model_action(
        &mut self,
        action: Action,
        now_ms: u64,
    ) -> Result<ReviewOutcome, ActionError> {
        self.expire(now_ms);
        let original = action.clone();
        let decision = self.guard.propose_model_action(action, now_ms)?;
        match decision {
            GuardDecision::ExecuteNow => Ok(ReviewOutcome::ExecuteNow(original)),
            GuardDecision::NeedsApproval(pending) => {
                self.pending = Some(pending.clone());
                self.focus = ReviewFocus::AllowOnce;
                self.last_error = None;
                Ok(ReviewOutcome::NeedsApproval(pending))
            }
        }
    }

    pub fn focus_next(&mut self) {
        self.focus = match self.focus {
            ReviewFocus::AllowOnce => ReviewFocus::Cancel,
            ReviewFocus::Cancel => ReviewFocus::AllowOnce,
        };
    }

    pub fn focus_prev(&mut self) {
        self.focus_next();
    }

    pub fn set_focus(&mut self, focus: ReviewFocus) {
        self.focus = focus;
    }

    /// Local UI action: activate the focused button.
    pub fn activate(&mut self, now_ms: u64) -> Result<Option<Action>, String> {
        match self.focus {
            ReviewFocus::AllowOnce => self.approve_once(now_ms).map(Some),
            ReviewFocus::Cancel => {
                self.cancel();
                Ok(None)
            }
        }
    }

    /// Local UI `Allow once`. Consumes the pending action exactly once.
    pub fn approve_once(&mut self, now_ms: u64) -> Result<Action, String> {
        let Some(pending) = self.pending.clone() else {
            self.last_error = Some("review.no_pending".into());
            return Err("review.no_pending".into());
        };
        match self
            .guard
            .decide(pending.id, ApprovalDecision::AllowOnce, now_ms)
        {
            Ok(sky_agent::GuardOutcome::Allowed(action)) => {
                self.pending = None;
                self.last_error = None;
                Ok(action)
            }
            Ok(sky_agent::GuardOutcome::Denied(_)) => {
                self.pending = None;
                let msg = "review.denied".to_string();
                self.last_error = Some(msg.clone());
                Err(msg)
            }
            Err(err) => {
                self.pending = self.guard.pending().cloned();
                let msg = err.to_string();
                self.last_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    /// Local UI `Cancel` / Esc.
    pub fn cancel(&mut self) {
        if let Some(p) = self.pending.take() {
            let _ = self.guard.cancel_pending(Some(p.id));
        } else {
            self.guard.cancel();
        }
    }

    /// How the focused button maps to a local decision in the production
    /// approval flow (the agent guard consumes this one-shot decision).
    pub fn focused_decision(&self) -> ApprovalDecision {
        match self.focus {
            ReviewFocus::AllowOnce => ApprovalDecision::AllowOnce,
            ReviewFocus::Cancel => ApprovalDecision::Cancel,
        }
    }

    /// Drop an expired pending action.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        if let Some(p) = &self.pending {
            if now_ms >= p.expires_ms {
                self.pending = None;
                self.guard.expire(now_ms);
                self.last_error = Some("review.timeout".into());
                return true;
            }
        }
        false
    }

    /// Active window changed while waiting: cancel (target may have moved).
    pub fn set_window(&mut self, window: Option<String>) -> bool {
        let changed = self.guard.set_window(window);
        if changed {
            self.pending = None;
            self.last_error = Some("review.window_changed".into());
        }
        changed
    }
}

/// One-line summary for the review sheet (no secrets beyond the action itself).
pub fn summary_for(action: &Action) -> String {
    action_summary(action)
}

/// Localized one-line summary rendered by the review sheet. Display-only:
/// the action itself is still validated and owned by the Rust guard.
pub fn summary_for_lang(action: &Action, lang: LanguageSetting) -> String {
    fn short(text: &str, max: usize) -> String {
        let cleaned: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let cleaned = cleaned.trim();
        if cleaned.chars().count() <= max {
            cleaned.to_string()
        } else {
            let mut out: String = cleaned.chars().take(max.saturating_sub(1)).collect();
            out.push('…');
            out
        }
    }
    match action {
        Action::Click { x, y } => i18n::review_summary_click(lang, *x, *y),
        Action::DoubleClick { x, y } => i18n::review_summary_double_click(lang, *x, *y),
        Action::RightClick { x, y } => i18n::review_summary_right_click(lang, *x, *y),
        Action::Type { text } => i18n::review_summary_type(lang, &short(text, 60)),
        Action::Press { text } => i18n::review_summary_press(lang, &short(text, 40)),
        Action::Open { text } => i18n::review_summary_open(lang, &short(text, 40)),
        Action::Record { seconds } => i18n::review_summary_record(lang, *seconds),
        Action::CopyRegion { x, y, w, h } => {
            if *x == 0.0 && *y == 0.0 && *w == 1000.0 && *h == 1000.0 {
                i18n::review_summary_copy_screen(lang)
            } else {
                i18n::review_summary_copy_region(lang, *x, *y, *w, *h)
            }
        }
        Action::Scroll { dy } => i18n::review_summary_scroll(lang, *dy),
        Action::Move { x, y } => i18n::review_summary_move(lang, *x, *y),
        Action::Label { text, x, y } => i18n::review_summary_label(lang, &short(text, 40), *x, *y),
        Action::Box { text, .. } => {
            i18n::review_summary_box(lang, text.as_deref().map(|t| short(t, 40)).as_deref())
        }
        Action::Line { .. } => i18n::review_summary_line(lang),
        Action::Wait { seconds } => i18n::review_summary_wait(lang, *seconds),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click() -> Action {
        Action::Click {
            x: Some(500.0),
            y: Some(250.0),
        }
    }

    #[test]
    fn model_click_requires_review_and_approves_once() {
        let mut r = ReviewState::with_timeout_ms(10_000);
        let out = r.propose_model_action(click(), 1_000).unwrap();
        assert!(matches!(out, ReviewOutcome::NeedsApproval(_)));
        assert!(r.is_pending());
        assert_eq!(r.focus(), ReviewFocus::AllowOnce);
        // Enter on focused Allow once returns the action once.
        let action = r.activate(1_100).unwrap().unwrap();
        assert_eq!(action, click());
        assert!(!r.is_pending());
        // Second activation cannot re-run.
        assert!(r.activate(1_200).is_err());
    }

    #[test]
    fn cancel_and_timeout_drop_pending() {
        let mut r = ReviewState::with_timeout_ms(1_000);
        r.propose_model_action(click(), 100).unwrap();
        r.focus_next();
        assert_eq!(r.focus(), ReviewFocus::Cancel);
        assert!(r.activate(200).unwrap().is_none());
        assert!(!r.is_pending());
        r.propose_model_action(click(), 300).unwrap();
        assert!(r.expire(2_000));
        assert!(!r.is_pending());
        assert_eq!(r.last_error(), Some("review.timeout"));
        assert!(r
            .last_error_localized(LanguageSetting::En)
            .unwrap()
            .contains("timed out"));
        assert!(r
            .last_error_localized(LanguageSetting::Fa)
            .unwrap()
            .contains("منقضی"));
    }

    #[test]
    fn window_change_cancels_and_model_cannot_self_confirm() {
        let mut r = ReviewState::with_timeout_ms(10_000);
        r.set_window(Some("Writer".into()));
        let out = r
            .propose_model_action(Action::Type { text: "hi".into() }, 0)
            .unwrap();
        let ReviewOutcome::NeedsApproval(p) = out else {
            panic!()
        };
        assert_eq!(p.window.as_deref(), Some("Writer"));
        assert!(r.set_window(Some("Terminal".into())));
        assert!(!r.is_pending());
        // Invalid actions never reach pending.
        assert!(r
            .propose_model_action(
                Action::Click {
                    x: Some(5000.0),
                    y: Some(1.0)
                },
                10
            )
            .is_err());
        assert!(!r.is_pending());
    }

    #[test]
    fn safe_action_executes_without_review() {
        let mut r = ReviewState::new();
        let out = r
            .propose_model_action(Action::Scroll { dy: 600 }, 0)
            .unwrap();
        assert_eq!(out, ReviewOutcome::ExecuteNow(Action::Scroll { dy: 600 }));
        assert!(!r.is_pending());
    }

    #[test]
    fn summaries_are_concise() {
        assert!(summary_for(&click()).contains("Click"));
        assert!(summary_for(&Action::Type {
            text: "hello".into()
        })
        .contains("hello"));
        let fa = summary_for_lang(&click(), LanguageSetting::Fa);
        assert!(fa.contains("کلیک"));
        let en = summary_for_lang(
            &Action::Type {
                text: "hello\nworld".into(),
            },
            LanguageSetting::En,
        );
        assert!(en.contains("hello world"));
        assert!(!en.contains('\n'));
        let long = summary_for_lang(
            &Action::Type {
                text: "x".repeat(200),
            },
            LanguageSetting::Fa,
        );
        assert!(long.chars().count() < 120);
        assert!(summary_for_lang(
            &Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0
            },
            LanguageSetting::Fa
        )
        .contains("کپی"));
    }
}
