//! Capsule bar state machine: Idle / Listening / Thinking / Answer / Error /
//! Paused plus Esc / Stop semantics and local-only input history.

use std::time::{Duration, Instant};

pub const DOUBLE_ESC_WINDOW: Duration = Duration::from_secs(1);
const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarPhase {
    Idle,
    Listening,
    Thinking,
    Answer,
    Error,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscAction {
    /// Cancelled a pending review (Rust-owned).
    CancelReview,
    /// Stopped an active turn or cleared a result.
    Stopped,
    /// Nothing visible to stop; first Esc armed the hide window.
    ArmedHide,
    /// Second Esc within `DOUBLE_ESC_WINDOW`: hide the bar.
    Hide,
}

#[derive(Debug, Clone)]
pub struct BarState {
    pub phase: BarPhase,
    pub status: String,
    pub answer: String,
    pub error: String,
    escape_stopped: bool,
    last_esc: Option<Instant>,
}

impl Default for BarState {
    fn default() -> Self {
        Self::new()
    }
}

impl BarState {
    pub fn new() -> Self {
        Self {
            phase: BarPhase::Idle,
            status: String::new(),
            answer: String::new(),
            error: String::new(),
            escape_stopped: false,
            last_esc: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.phase, BarPhase::Listening | BarPhase::Thinking)
    }

    pub fn set_idle(&mut self, status: impl Into<String>) {
        self.escape_stopped = false;
        self.phase = BarPhase::Idle;
        self.status = status.into();
        self.answer.clear();
        self.error.clear();
    }

    pub fn begin_listening(&mut self, status: impl Into<String>) {
        self.escape_stopped = false;
        self.phase = BarPhase::Listening;
        self.status = status.into();
        self.answer.clear();
        self.error.clear();
    }

    pub fn begin_thinking(&mut self, status: impl Into<String>) {
        self.escape_stopped = false;
        self.phase = BarPhase::Thinking;
        self.status = status.into();
        self.answer.clear();
        self.error.clear();
    }

    pub fn answer(&mut self, text: impl Into<String>, status: impl Into<String>) {
        self.escape_stopped = false;
        self.phase = BarPhase::Answer;
        self.answer = text.into();
        self.status = status.into();
        self.error.clear();
    }

    pub fn error(&mut self, text: impl Into<String>, status: impl Into<String>) {
        self.escape_stopped = false;
        self.phase = BarPhase::Error;
        self.error = text.into();
        self.status = status.into();
        self.answer.clear();
    }

    pub fn pause(&mut self, status: impl Into<String>) {
        self.escape_stopped = false;
        self.phase = BarPhase::Paused;
        self.status = status.into();
        self.answer.clear();
        self.error.clear();
    }

    /// Explicit Stop button / `--stop` / Stop action. Returns true if work was
    /// active or a result was visible.
    pub fn stop(&mut self, now: Instant, status: impl Into<String>) -> bool {
        let was_active = self.phase != BarPhase::Idle;
        self.escape_stopped = false;
        self.phase = BarPhase::Idle;
        self.status = status.into();
        self.answer.clear();
        self.error.clear();
        self.last_esc = Some(now);
        was_active
    }

    /// Esc handling: cancels review, stops busy work, clears a result, and a
    /// second Esc within one second hides the bar.
    pub fn escape(&mut self, now: Instant, has_review: bool) -> EscAction {
        if has_review {
            self.escape_stopped = false;
            self.phase = BarPhase::Idle;
            self.status = String::new();
            self.answer.clear();
            self.error.clear();
            self.last_esc = Some(now);
            return EscAction::CancelReview;
        }
        match self.phase {
            BarPhase::Listening | BarPhase::Thinking => {
                self.escape_stopped = true;
                self.phase = BarPhase::Idle;
                self.status = String::new();
                self.answer.clear();
                self.error.clear();
                self.last_esc = Some(now);
                EscAction::Stopped
            }
            BarPhase::Answer | BarPhase::Error | BarPhase::Paused => {
                self.escape_stopped = false;
                self.phase = BarPhase::Idle;
                self.status = String::new();
                self.answer.clear();
                self.error.clear();
                self.last_esc = Some(now);
                EscAction::Stopped
            }
            BarPhase::Idle => {
                if let Some(t) = self.last_esc {
                    if now.saturating_duration_since(t) <= DOUBLE_ESC_WINDOW {
                        self.last_esc = None;
                        return EscAction::Hide;
                    }
                }
                self.last_esc = Some(now);
                EscAction::ArmedHide
            }
        }
    }

    /// True when Esc stopped busy work and the localized `Stopped` label
    /// should be rendered while `status` is empty.
    pub fn was_escape_stopped(&self) -> bool {
        self.escape_stopped
    }

    pub fn clear_escape_arm(&mut self) {
        self.last_esc = None;
    }

    pub fn last_esc(&self) -> Option<Instant> {
        self.last_esc
    }
}

/// Local-only input history with draft preservation while browsing.
#[derive(Debug, Clone)]
pub struct History {
    entries: Vec<String>,
    cursor: Option<usize>,
    draft: String,
    max: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::new(MAX_HISTORY)
    }
}

impl History {
    pub fn new(max: usize) -> Self {
        Self {
            entries: Vec::new(),
            cursor: None,
            draft: String::new(),
            max: max.max(1),
        }
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn push(&mut self, text: impl Into<String>) {
        let text = text.into();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.entries.last().map(|s| s.as_str()) != Some(text.as_str()) {
            self.entries.push(text);
            if self.entries.len() > self.max {
                let overflow = self.entries.len() - self.max;
                self.entries.drain(0..overflow);
            }
        }
        self.cursor = None;
        self.draft.clear();
    }

    pub fn reset_browse(&mut self) {
        self.cursor = None;
        self.draft.clear();
    }

    /// Recall an older entry; `current` is saved as a draft on first press.
    pub fn prev(&mut self, current: &str) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        match self.cursor {
            None => {
                self.draft = current.to_string();
                let idx = self.entries.len() - 1;
                self.cursor = Some(idx);
                Some(self.entries[idx].clone())
            }
            Some(0) => Some(self.entries[0].clone()),
            Some(idx) => {
                let idx = idx - 1;
                self.cursor = Some(idx);
                Some(self.entries[idx].clone())
            }
        }
    }

    /// Recall a newer entry, restoring the saved draft when past the newest.
    pub fn next(&mut self) -> Option<String> {
        let idx = self.cursor?;
        if idx + 1 < self.entries.len() {
            let next = idx + 1;
            self.cursor = Some(next);
            Some(self.entries[next].clone())
        } else {
            self.cursor = None;
            Some(std::mem::take(&mut self.draft))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_transitions_follow_pipeline() {
        let mut b = BarState::new();
        assert_eq!(b.phase, BarPhase::Idle);
        b.begin_listening("Listening…");
        assert!(b.is_busy());
        b.begin_thinking("Thinking locally…");
        assert_eq!(b.phase, BarPhase::Thinking);
        assert!(b.is_busy());
        b.answer("Done", "Done");
        assert_eq!(b.phase, BarPhase::Answer);
        assert!(!b.is_busy());
        assert_eq!(b.answer, "Done");
        b.error("offline", "Error");
        assert_eq!(b.phase, BarPhase::Error);
        assert!(b.answer.is_empty());
        assert_eq!(b.error, "offline");
        b.pause("Paused · you took control");
        assert_eq!(b.phase, BarPhase::Paused);
        b.stop(Instant::now(), "Stopped");
        assert_eq!(b.phase, BarPhase::Idle);
    }

    #[test]
    fn esc_cancels_review_then_arms_then_hides() {
        let mut b = BarState::new();
        let t0 = Instant::now();
        assert_eq!(b.escape(t0, false), EscAction::ArmedHide);
        assert_eq!(b.phase, BarPhase::Idle);
        // Second Esc within one second hides.
        assert_eq!(
            b.escape(t0 + Duration::from_millis(400), false),
            EscAction::Hide
        );
        // After hide the arm is cleared.
        assert_eq!(
            b.escape(t0 + Duration::from_millis(500), false),
            EscAction::ArmedHide
        );
        // Too late for hide.
        assert_eq!(
            b.escape(t0 + Duration::from_millis(2000), false),
            EscAction::ArmedHide
        );
        // Review pending: Esc cancels review instead of hiding.
        b.begin_thinking("Waiting for your approval…");
        assert_eq!(
            b.escape(t0 + Duration::from_millis(2100), true),
            EscAction::CancelReview
        );
        assert_eq!(b.phase, BarPhase::Idle);
    }

    #[test]
    fn esc_stops_busy_turn_first() {
        let mut b = BarState::new();
        let t0 = Instant::now();
        b.begin_thinking("Thinking locally…");
        assert_eq!(b.escape(t0, false), EscAction::Stopped);
        assert_eq!(b.phase, BarPhase::Idle);
        assert!(b.status.is_empty());
        assert!(b.was_escape_stopped());
        let mut other = BarState::new();
        other.begin_listening("Listening…");
        assert!(!other.was_escape_stopped());
        // Immediate second Esc hides.
        assert_eq!(
            b.escape(t0 + Duration::from_millis(100), false),
            EscAction::Hide
        );
    }

    #[test]
    fn esc_clears_answer_before_hiding() {
        let mut b = BarState::new();
        let t0 = Instant::now();
        b.answer("hello", "Done");
        assert_eq!(b.escape(t0, false), EscAction::Stopped);
        assert_eq!(b.phase, BarPhase::Idle);
        assert!(b.answer.is_empty());
    }

    #[test]
    fn history_recalls_and_restores_draft() {
        let mut h = History::new(3);
        h.push("one");
        h.push("two");
        h.push("two"); // duplicate consecutive ignored
        h.push("three");
        h.push("four"); // cap at 3
        assert_eq!(h.entries(), &["two", "three", "four"]);
        assert_eq!(h.prev("draft"), Some("four".into()));
        assert_eq!(h.prev("ignored"), Some("three".into()));
        assert_eq!(h.prev("ignored"), Some("two".into()));
        assert_eq!(h.prev("ignored"), Some("two".into()));
        assert_eq!(h.next(), Some("three".into()));
        assert_eq!(h.next(), Some("four".into()));
        assert_eq!(h.next(), Some("draft".into()));
        assert_eq!(h.next(), None);
    }

    #[test]
    fn history_ignores_blank() {
        let mut h = History::new(5);
        h.push("   ");
        assert!(h.entries().is_empty());
        assert_eq!(h.prev("x"), None);
    }
}
