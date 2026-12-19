//! Rust-owned approval guard for model-proposed actions.
//!
//! Model output can never mark itself confirmed: approval is a one-shot,
//! in-memory decision owned by this state machine and triggered by the local UI
//! (`Allow once` / `Cancel`). Explicit local fast-path commands are the only
//! actions allowed to execute without review (documented allowlist below).

use sky_core::{needs_review, validate_action, Action, ActionError};
use thiserror::Error;

pub const DEFAULT_APPROVAL_TIMEOUT_MS: u64 = 45_000;

#[derive(Debug, Clone, PartialEq)]
pub struct PendingAction {
    pub id: u64,
    pub action: Action,
    pub summary: String,
    pub created_ms: u64,
    pub expires_ms: u64,
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GuardDecision {
    /// Action is safe/non-mutating or an explicit local fast-path command.
    ExecuteNow,
    /// Risky model action: nothing runs until local `Allow once`.
    NeedsApproval(PendingAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    AllowOnce,
    Cancel,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum GuardError {
    #[error("no action is waiting for approval")]
    NoPending,
    #[error("approval id does not match the pending action")]
    IdMismatch,
    #[error("approval request timed out")]
    Timeout,
    #[error("approval was cancelled")]
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GuardOutcome {
    Allowed(Action),
    Denied(ApprovalDecision),
}

#[derive(Debug, Clone)]
pub struct Guard {
    next_id: u64,
    pending: Option<PendingAction>,
    timeout_ms: u64,
    window: Option<String>,
}

impl Default for Guard {
    fn default() -> Self {
        Self::new(DEFAULT_APPROVAL_TIMEOUT_MS)
    }
}

impl Guard {
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            next_id: 1,
            pending: None,
            timeout_ms,
            window: None,
        }
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    pub fn pending(&self) -> Option<&PendingAction> {
        self.pending.as_ref()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Track the active window. If the window changes while an approval is
    /// pending, the pending action is cancelled (the target may have moved).
    pub fn set_window(&mut self, window: Option<String>) -> bool {
        let changed = self.window != window;
        if changed {
            self.window = window;
            if self.pending.is_some() {
                self.pending = None;
                return true;
            }
        }
        false
    }

    /// Drop an expired pending action. Returns true if one was removed.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        if let Some(p) = &self.pending {
            if now_ms >= p.expires_ms {
                self.pending = None;
                return true;
            }
        }
        false
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// Decide what to do with an action proposed by the model.
    /// Invalid actions are rejected before they can ever reach approval.
    pub fn propose_model_action(
        &mut self,
        action: Action,
        now_ms: u64,
    ) -> Result<GuardDecision, ActionError> {
        validate_action(&action)?;
        if !needs_review(&action) {
            return Ok(GuardDecision::ExecuteNow);
        }
        // Drop an expired pending request, then replace any older pending one.
        self.expire(now_ms);
        let id = self.next_id;
        self.next_id += 1;
        let pending = PendingAction {
            id,
            summary: action_summary(&action),
            action,
            created_ms: now_ms,
            expires_ms: now_ms.saturating_add(self.timeout_ms),
            window: self.window.clone(),
        };
        self.pending = Some(pending.clone());
        Ok(GuardDecision::NeedsApproval(pending))
    }

    /// Handle an explicit local fast-path command (user typed/spoke it).
    /// Only the documented built-in command set is trusted without review.
    pub fn propose_fast_path(&mut self, action: Action) -> Result<GuardDecision, ActionError> {
        validate_action(&action)?;
        if is_fast_path_trusted(&action) {
            Ok(GuardDecision::ExecuteNow)
        } else {
            Err(ActionError::UnknownAction(action.name().to_string()))
        }
    }

    /// Local UI approval. Consumes the pending action exactly once.
    pub fn approve_once(&mut self, id: u64, now_ms: u64) -> Result<Action, GuardError> {
        let Some(pending) = self.pending.as_ref() else {
            return Err(GuardError::NoPending);
        };
        if pending.id != id {
            return Err(GuardError::IdMismatch);
        }
        if now_ms >= pending.expires_ms {
            self.pending = None;
            return Err(GuardError::Timeout);
        }
        let action = pending.action.clone();
        self.pending = None;
        Ok(action)
    }

    /// Local UI cancel (id must match if provided).
    pub fn cancel_pending(&mut self, id: Option<u64>) -> Result<(), GuardError> {
        let Some(pending) = self.pending.as_ref() else {
            return Err(GuardError::NoPending);
        };
        if let Some(id) = id {
            if pending.id != id {
                return Err(GuardError::IdMismatch);
            }
        }
        self.pending = None;
        Ok(())
    }

    /// Apply the local approver's decision to a pending action.
    pub fn decide(
        &mut self,
        id: u64,
        decision: ApprovalDecision,
        now_ms: u64,
    ) -> Result<GuardOutcome, GuardError> {
        match decision {
            ApprovalDecision::AllowOnce => self.approve_once(id, now_ms).map(GuardOutcome::Allowed),
            ApprovalDecision::Cancel => {
                self.cancel_pending(Some(id))?;
                Ok(GuardOutcome::Denied(ApprovalDecision::Cancel))
            }
            ApprovalDecision::Timeout => {
                self.cancel_pending(Some(id))?;
                Ok(GuardOutcome::Denied(ApprovalDecision::Timeout))
            }
        }
    }
}

/// Explicit built-in local fast-path commands that may run without approval.
/// This mirrors what `sky-core`'s deterministic parser can produce from the
/// user's own typed/spoken input. Model-proposed actions never use this path.
pub fn is_fast_path_trusted(action: &Action) -> bool {
    match action {
        Action::Scroll { .. }
        | Action::Move { .. }
        | Action::Click { .. }
        | Action::DoubleClick { .. }
        | Action::RightClick { .. }
        | Action::Press { .. }
        | Action::Type { .. }
        | Action::Label { .. }
        | Action::Wait { .. } => validate_action(action).is_ok(),
        Action::Open { text } => sky_core::is_known_app(text),
        Action::CopyRegion { x, y, w, h } => *x == 0.0 && *y == 0.0 && *w == 1000.0 && *h == 1000.0,
        Action::Box { .. } | Action::Line { .. } => false,
        Action::Record { .. } => false,
    }
}

/// Human-readable one-line summary for the local review sheet.
pub fn action_summary(action: &Action) -> String {
    fn short(text: &str, max: usize) -> String {
        // Control characters (including newlines) collapse to spaces so the
        // approval line stays one line; when truncated, state how many
        // characters are hidden instead of silently dropping the tail.
        let cleaned: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let cleaned = cleaned.trim();
        let total = cleaned.chars().count();
        if total <= max {
            cleaned.to_string()
        } else {
            let mut out: String = cleaned.chars().take(max).collect();
            out.push('…');
            out.push_str(&format!(" (+{} chars)", total - max));
            out
        }
    }
    match action {
        Action::Click { x, y } => match (x, y) {
            (Some(x), Some(y)) => format!("Click at ({x:.0}, {y:.0})"),
            _ => "Click at the pointer".into(),
        },
        Action::DoubleClick { x, y } => match (x, y) {
            (Some(x), Some(y)) => format!("Double-click at ({x:.0}, {y:.0})"),
            _ => "Double-click at the pointer".into(),
        },
        Action::RightClick { x, y } => match (x, y) {
            (Some(x), Some(y)) => format!("Right-click at ({x:.0}, {y:.0})"),
            _ => "Right-click at the pointer".into(),
        },
        Action::Type { text } => format!("Type “{}”", short(text, 60)),
        Action::Press { text } => format!("Press {}", short(text, 40)),
        Action::Open { text } => format!("Open {}", short(text, 40)),
        Action::Record { seconds } => format!("Record the screen for {seconds} s"),
        Action::CopyRegion { x, y, w, h } => {
            if *x == 0.0 && *y == 0.0 && *w == 1000.0 && *h == 1000.0 {
                "Copy a screenshot of the screen".into()
            } else {
                format!("Copy region ({x:.0}, {y:.0}, {w:.0}×{h:.0})")
            }
        }
        Action::Scroll { dy } => format!("Scroll {dy}"),
        Action::Move { x, y } => format!("Move pointer to ({x:.0}, {y:.0})"),
        Action::Label { text, x, y } => {
            format!("Label “{}” at ({x:.0}, {y:.0})", short(text, 40))
        }
        Action::Box { text, .. } => match text {
            Some(t) => format!("Draw box “{}”", short(t, 40)),
            None => "Draw box".into(),
        },
        Action::Line { .. } => "Draw line".into(),
        Action::Wait { seconds } => format!("Wait {seconds:.1} s"),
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
    fn model_click_requires_approval_and_executes_once() {
        let mut g = Guard::new(10_000);
        let decision = g.propose_model_action(click(), 1_000).unwrap();
        let GuardDecision::NeedsApproval(p) = decision else {
            panic!("click must require approval");
        };
        assert_eq!(p.id, 1);
        assert_eq!(p.expires_ms, 11_000);
        assert!(g.has_pending());
        // Nothing has executed yet; only local approval returns the action.
        let action = g.approve_once(p.id, 1_500).unwrap();
        assert_eq!(action, click());
        assert!(!g.has_pending());
        // One-shot: a second approval fails.
        assert_eq!(g.approve_once(p.id, 1_600), Err(GuardError::NoPending));
    }

    #[test]
    fn every_risky_action_requires_review() {
        let cases = [
            Action::Type {
                text: "hello".into(),
            },
            Action::Press {
                text: "ctrl+shift+s".into(),
            },
            Action::Record { seconds: 3 },
            Action::CopyRegion {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 100.0,
            },
            Action::Open {
                text: "calculator".into(),
            },
            Action::RightClick { x: None, y: None },
            Action::DoubleClick { x: None, y: None },
        ];
        for action in cases {
            let mut g = Guard::new(10_000);
            let d = g.propose_model_action(action.clone(), 0).unwrap();
            assert!(matches!(d, GuardDecision::NeedsApproval(_)), "{action:?}");
        }
        // Non-risky actions run immediately.
        for action in [
            Action::Scroll { dy: 600 },
            Action::Wait { seconds: 1.0 },
            Action::Label {
                text: "hi".into(),
                x: 500.0,
                y: 400.0,
            },
            Action::Press { text: "tab".into() },
        ] {
            let mut g = Guard::new(10_000);
            assert_eq!(
                g.propose_model_action(action, 0).unwrap(),
                GuardDecision::ExecuteNow
            );
        }
    }

    #[test]
    fn model_cannot_bypass_validation_or_self_confirm() {
        let mut g = Guard::new(10_000);
        let bad = Action::Click {
            x: Some(5000.0),
            y: Some(1.0),
        };
        assert!(g.propose_model_action(bad, 0).is_err());
        assert!(!g.has_pending());
        // Only the local guard ID can approve; wrong IDs fail and leave pending.
        let GuardDecision::NeedsApproval(p) = g.propose_model_action(click(), 0).unwrap() else {
            panic!()
        };
        assert_eq!(g.approve_once(p.id + 1, 1), Err(GuardError::IdMismatch));
        assert!(g.has_pending());
        assert!(g.approve_once(p.id, 2).is_ok());
    }

    #[test]
    fn cancel_timeout_and_window_change_cancel_pending() {
        let mut g = Guard::new(1_000);
        let GuardDecision::NeedsApproval(p) = g.propose_model_action(click(), 100).unwrap() else {
            panic!()
        };
        assert_eq!(g.cancel_pending(Some(p.id)), Ok(()));
        assert!(!g.has_pending());

        let GuardDecision::NeedsApproval(p2) = g.propose_model_action(click(), 200).unwrap() else {
            panic!()
        };
        assert_eq!(g.approve_once(p2.id, 1_200), Err(GuardError::Timeout));
        assert!(!g.has_pending());

        g.set_window(Some("app:window-a".into()));
        let GuardDecision::NeedsApproval(p3) = g.propose_model_action(click(), 1_300).unwrap()
        else {
            panic!()
        };
        assert_eq!(p3.window.as_deref(), Some("app:window-a"));
        assert!(g.set_window(Some("app:window-b".into())));
        assert!(!g.has_pending());
        assert_eq!(g.approve_once(p3.id, 1_400), Err(GuardError::NoPending));
    }

    #[test]
    fn second_risky_call_after_approval_needs_new_approval() {
        let mut g = Guard::new(10_000);
        let GuardDecision::NeedsApproval(p1) = g.propose_model_action(click(), 0).unwrap() else {
            panic!()
        };
        assert!(g.approve_once(p1.id, 10).is_ok());
        let GuardDecision::NeedsApproval(p2) = g.propose_model_action(click(), 20).unwrap() else {
            panic!()
        };
        assert_ne!(p1.id, p2.id);
        assert!(g.has_pending());
    }

    #[test]
    fn decide_maps_local_ui_choices() {
        let mut g = Guard::new(10_000);
        let GuardDecision::NeedsApproval(p) = g.propose_model_action(click(), 0).unwrap() else {
            panic!()
        };
        let out = g.decide(p.id, ApprovalDecision::Cancel, 1).unwrap();
        assert_eq!(out, GuardOutcome::Denied(ApprovalDecision::Cancel));
        let GuardDecision::NeedsApproval(p2) = g.propose_model_action(click(), 2).unwrap() else {
            panic!()
        };
        let out = g.decide(p2.id, ApprovalDecision::AllowOnce, 3).unwrap();
        assert_eq!(out, GuardOutcome::Allowed(click()));
    }

    #[test]
    fn fast_path_allowlist_is_explicit() {
        let mut g = Guard::new(10_000);
        for action in [
            Action::Scroll { dy: 600 },
            Action::Open {
                text: "calculator".into(),
            },
            Action::Press {
                text: "primary+t".into(),
            },
            Action::Type {
                text: "Hello".into(),
            },
            Action::label("Hello"),
            Action::Click { x: None, y: None },
            Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0,
            },
        ] {
            assert_eq!(
                g.propose_fast_path(action).unwrap(),
                GuardDecision::ExecuteNow
            );
        }
        for action in [
            Action::Record { seconds: 3 },
            Action::CopyRegion {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 100.0,
            },
            Action::Box {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                text: None,
            },
        ] {
            assert!(g.propose_fast_path(action).is_err());
        }
        assert!(!is_fast_path_trusted(&Action::Open {
            text: "terminal".into()
        }));
    }

    #[test]
    fn summaries_are_readable_and_bounded() {
        assert_eq!(action_summary(&click()), "Click at (500, 250)");
        assert_eq!(
            action_summary(&Action::Press {
                text: "primary+t".into()
            }),
            "Press primary+t"
        );
        assert_eq!(
            action_summary(&Action::Type {
                text: "hello\nworld".into()
            }),
            "Type “hello world”"
        );
        assert_eq!(
            action_summary(&Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0
            }),
            "Copy a screenshot of the screen"
        );
        let long = action_summary(&Action::Type {
            text: "x".repeat(200),
        });
        assert!(long.chars().count() <= 100, "{long}");
        assert!(long.contains("(+140 chars)"), "{long}");
        assert!(long.ends_with('”'), "{long}");
        let typed = action_summary(&Action::Type {
            text: "line one\nline two".into(),
        });
        assert_eq!(typed, "Type “line one line two”");
    }
}
