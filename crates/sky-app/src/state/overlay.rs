//! Overlay mark state (labels, boxes, lines). Coordinates are normalized
//! 0..1000 on the primary display, matching `sky-core` actions.

use sky_core::Action;
use std::time::{Duration, Instant};

pub const OVERLAY_TTL: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, PartialEq)]
pub struct BoxMark {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineMark {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    Label { text: String, x: f32, y: f32 },
    Box(BoxMark),
    Line(LineMark),
}

#[derive(Debug, Clone)]
pub struct OverlayState {
    marks: Vec<Mark>,
    generation: u64,
    submit_at: Option<Instant>,
    updated_at: Option<Instant>,
    last_update_latency_us: Option<u64>,
    expires_at: Option<Instant>,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayState {
    pub fn new() -> Self {
        Self {
            marks: Vec::new(),
            generation: 1,
            submit_at: None,
            updated_at: None,
            last_update_latency_us: None,
            expires_at: None,
        }
    }

    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn submit_at(&self) -> Option<Instant> {
        self.submit_at
    }

    pub fn updated_at(&self) -> Option<Instant> {
        self.updated_at
    }

    /// In-app submit → overlay-state-updated latency in microseconds.
    pub fn last_update_latency_us(&self) -> Option<u64> {
        self.last_update_latency_us
    }

    pub fn expires_at(&self) -> Option<Instant> {
        self.expires_at
    }

    /// Remember when the user submitted the turn that may draw marks.
    pub fn record_submit(&mut self, at: Instant) {
        self.submit_at = Some(at);
    }

    /// Apply an overlay-producing action. Returns true when the action drew
    /// something; non-visual actions are ignored (they run in the driver).
    pub fn apply_action(&mut self, action: &Action, now: Instant) -> bool {
        let mark = match action {
            Action::Label { text, x, y } => Mark::Label {
                text: text.clone(),
                x: *x,
                y: *y,
            },
            Action::Box { x, y, w, h, text } => Mark::Box(BoxMark {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
                text: text.clone(),
            }),
            Action::Line { x, y, w, h, text } => Mark::Line(LineMark {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
                text: text.clone(),
            }),
            _ => return false,
        };
        // A new command replaces previous marks.
        self.marks.clear();
        self.marks.push(mark);
        self.touch(now);
        true
    }

    fn touch(&mut self, now: Instant) {
        self.generation = self.generation.wrapping_add(1);
        self.updated_at = Some(now);
        if let Some(start) = self.submit_at {
            let micros = now.saturating_duration_since(start).as_micros();
            self.last_update_latency_us = Some(micros.min(u64::MAX as u128) as u64);
            // Keep submit_at for any follow-up marks in the same turn.
        }
        self.expires_at = Some(now + OVERLAY_TTL);
    }

    pub fn clear(&mut self) {
        if !self.marks.is_empty() {
            self.marks.clear();
            self.generation = self.generation.wrapping_add(1);
        }
        self.expires_at = None;
    }

    /// Auto-dismiss marks after `OVERLAY_TTL`. Returns true if cleared.
    pub fn expire(&mut self, now: Instant) -> bool {
        if let Some(exp) = self.expires_at {
            if now >= exp && !self.marks.is_empty() {
                self.marks.clear();
                self.generation = self.generation.wrapping_add(1);
                self.expires_at = None;
                return true;
            }
        }
        false
    }
}

/// Estimated pill size in logical pixels for a label (CJK/Farsi glyphs can be
/// wider; render-time clamp uses measured text bounds when available).
pub fn estimated_label_size(text: &str) -> (f32, f32) {
    let chars = text.chars().count() as f32;
    let width = (chars * 8.5 + 24.0).clamp(36.0, 520.0);
    (width, 30.0)
}

/// Clamp a label pill next to its anchor point so it stays inside the display.
/// Returns `(anchor_x, anchor_y, pill_x, pill_y, pill_w, pill_h)` in pixels.
pub fn clamp_label_pill(
    text: &str,
    nx: f32,
    ny: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32, f32, f32, f32, f32) {
    let vw = viewport_w.max(1.0);
    let vh = viewport_h.max(1.0);
    let (mut pw, mut ph) = estimated_label_size(text);
    pw = pw.min((vw - 8.0).max(24.0));
    ph = ph.min((vh - 8.0).max(16.0));
    let ax = (nx.clamp(0.0, 1000.0) / 1000.0 * vw).clamp(2.0, vw - 2.0);
    let ay = (ny.clamp(0.0, 1000.0) / 1000.0 * vh).clamp(2.0, vh - 2.0);
    let px = (ax + 12.0).clamp(4.0, (vw - pw - 4.0).max(4.0));
    let py = (ay - ph / 2.0).clamp(4.0, (vh - ph - 4.0).max(4.0));
    (ax, ay, px, py, pw, ph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_action_sets_mark_at_default_point() {
        let mut o = OverlayState::new();
        let t0 = Instant::now();
        o.record_submit(t0);
        let t1 = t0 + Duration::from_millis(4);
        assert!(o.apply_action(&Action::label("Hello"), t1));
        assert_eq!(
            o.marks(),
            &[Mark::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0
            }]
        );
        assert_eq!(o.last_update_latency_us(), Some(4_000));
        let gen = o.generation();
        // Next visual command replaces previous marks.
        assert!(o.apply_action(
            &Action::Box {
                x: 10.0,
                y: 20.0,
                w: 100.0,
                h: 50.0,
                text: Some("ok".into())
            },
            t1
        ));
        assert_eq!(o.marks().len(), 1);
        assert!(matches!(o.marks()[0], Mark::Box(_)));
        assert_ne!(o.generation(), gen);
    }

    #[test]
    fn non_visual_actions_do_not_touch_overlay() {
        let mut o = OverlayState::new();
        let gen = o.generation();
        assert!(!o.apply_action(&Action::Scroll { dy: 600 }, Instant::now()));
        assert!(!o.apply_action(&Action::Type { text: "x".into() }, Instant::now()));
        assert!(o.marks().is_empty());
        assert_eq!(o.generation(), gen);
    }

    #[test]
    fn marks_clear_and_expire() {
        let mut o = OverlayState::new();
        let t0 = Instant::now();
        o.apply_action(&Action::label("Hello"), t0);
        assert!(!o.expire(t0 + Duration::from_secs(1)));
        assert_eq!(o.marks().len(), 1);
        assert!(o.expire(t0 + OVERLAY_TTL));
        assert!(o.marks().is_empty());
        o.apply_action(&Action::label("Hi"), t0 + Duration::from_secs(5));
        o.clear();
        assert!(o.marks().is_empty());
        assert!(o.expires_at().is_none());
    }

    #[test]
    fn label_edge_clamping_keeps_pill_on_screen() {
        // Top-left corner.
        let (_, _, px, py, _pw, _ph) = clamp_label_pill("Hello", 0.0, 0.0, 1920.0, 1080.0);
        assert!(px >= 4.0 && py >= 4.0);
        // Bottom-right corner.
        let (_, _, px, py, pw2, ph2) = clamp_label_pill("Hello", 1000.0, 1000.0, 1920.0, 1080.0);
        assert!(px + pw2 <= 1920.0 - 4.0 + 0.1);
        assert!(py + ph2 <= 1080.0 - 4.0 + 0.1);
        // Center default.
        let (ax, ay, px, py, _, _) = clamp_label_pill("Hello", 500.0, 400.0, 1920.0, 1080.0);
        assert!((ax - 960.0).abs() < 0.1);
        assert!((ay - 432.0).abs() < 0.1);
        assert!(px > ax);
        assert!(py < ay);
        // Long text stays inside narrow viewport.
        let (_, _, px, _, pw, ph) =
            clamp_label_pill(&"very long label ".repeat(20), 950.0, 500.0, 320.0, 200.0);
        assert!(px + pw <= 320.0 - 4.0 + 0.1);
        assert!(ph <= 200.0);
    }
}
