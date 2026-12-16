//! Overlay mark state (labels, boxes, lines, points). Coordinates are
//! normalized 0..1000 on the primary display, matching `sky-core` actions.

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
    Label {
        text: String,
        x: f32,
        y: f32,
    },
    Box(BoxMark),
    Line(LineMark),
    Point {
        x: f32,
        y: f32,
        label: Option<String>,
    },
}

/// Overlay-facing update emitted by the production `Agent`'s `OverlaySink`
/// adapter and applied on the GPUI foreground thread.
#[derive(Debug, Clone, PartialEq)]
pub enum OverlayUpdate {
    Label {
        text: String,
        x: f32,
        y: f32,
    },
    Box {
        text: Option<String>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Line {
        text: Option<String>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Point {
        x: f32,
        y: f32,
        label: Option<String>,
    },
    Clear,
}

impl OverlayUpdate {
    fn into_mark(self) -> Option<Mark> {
        match self {
            OverlayUpdate::Label { text, x, y } => Some(Mark::Label { text, x, y }),
            OverlayUpdate::Box { text, x, y, w, h } => {
                Some(Mark::Box(BoxMark { x, y, w, h, text }))
            }
            OverlayUpdate::Line { text, x, y, w, h } => {
                Some(Mark::Line(LineMark { x, y, w, h, text }))
            }
            OverlayUpdate::Point { x, y, label } => Some(Mark::Point { x, y, label }),
            OverlayUpdate::Clear => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            OverlayUpdate::Label { .. } => "label",
            OverlayUpdate::Box { .. } => "box",
            OverlayUpdate::Line { .. } => "line",
            OverlayUpdate::Point { .. } => "point",
            OverlayUpdate::Clear => "clear",
        }
    }
}

/// Render/paint timing hooks for the real GPUI overlay. The overlay callback
/// latency (`OverlayState::last_callback_latency_us`) is measured when the
/// agent's `OverlaySink` adapter receives the draw call on the worker thread;
/// `last_render_latency_us` is measured in `OverlayRoot::render`; and
/// `last_paint_latency_us` is measured in the window's next-frame callback
/// scheduled from render (after the frame containing the mark was presented).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverlayPaintMetrics {
    pub last_render_latency_us: Option<u64>,
    pub last_paint_latency_us: Option<u64>,
    pub render_count: u64,
    pub paint_count: u64,
}

impl OverlayPaintMetrics {
    pub fn record_render(&mut self, submit_at: Instant, now: Instant) -> Option<u64> {
        let micros = now
            .saturating_duration_since(submit_at)
            .as_micros()
            .min(u64::MAX as u128) as u64;
        self.last_render_latency_us = Some(micros);
        self.render_count = self.render_count.saturating_add(1);
        Some(micros)
    }

    pub fn record_paint(&mut self, submit_at: Instant, now: Instant) -> Option<u64> {
        let micros = now
            .saturating_duration_since(submit_at)
            .as_micros()
            .min(u64::MAX as u128) as u64;
        self.last_paint_latency_us = Some(micros);
        self.paint_count = self.paint_count.saturating_add(1);
        Some(micros)
    }
}

#[derive(Debug, Clone)]
pub struct OverlayState {
    marks: Vec<Mark>,
    generation: u64,
    submit_at: Option<Instant>,
    updated_at: Option<Instant>,
    last_callback_latency_us: Option<u64>,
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
            last_callback_latency_us: None,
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

    /// Submit → `OverlaySink` callback latency in microseconds (measured on
    /// the production Agent worker thread).
    pub fn last_callback_latency_us(&self) -> Option<u64> {
        self.last_callback_latency_us
    }

    /// Submit → overlay state updated on the foreground in microseconds.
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

    /// Apply an update produced by the production `Agent`'s `OverlaySink`.
    /// `callback_at` is the instant the worker received the draw call;
    /// `now` is the foreground application time. Returns true when the
    /// overlay changed visually.
    pub fn apply_update(
        &mut self,
        update: OverlayUpdate,
        callback_at: Instant,
        now: Instant,
    ) -> bool {
        match update {
            OverlayUpdate::Clear => {
                self.clear();
                true
            }
            other => {
                let Some(mark) = other.into_mark() else {
                    return false;
                };
                self.marks.clear();
                self.marks.push(mark);
                self.touch(now);
                if let Some(start) = self.submit_at {
                    let callback = callback_at
                        .saturating_duration_since(start)
                        .as_micros()
                        .min(u64::MAX as u128) as u64;
                    self.last_callback_latency_us = Some(callback);
                }
                true
            }
        }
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
        if let Some(start) = self.submit_at {
            let micros = now.saturating_duration_since(start).as_micros();
            self.last_callback_latency_us = Some(micros.min(u64::MAX as u128) as u64);
        }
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

/// Widest a single label pill grows before wrapping (logical pixels).
pub const LABEL_MAX_WIDTH: f32 = 420.0;
/// Maximum wrapped lines shown in one label pill before clamping.
pub const LABEL_MAX_LINES: usize = 4;
const LABEL_CHAR_WIDTH: f32 = 8.5;
const LABEL_PAD_X: f32 = 20.0;
const LABEL_LINE_HEIGHT: f32 = 18.0;
const LABEL_PAD_Y: f32 = 12.0;

/// How many wrapped lines `text` needs in a pill of `pill_width` pixels
/// (bounded to `LABEL_MAX_LINES`).
pub fn wrapped_label_lines(text: &str, pill_width: f32) -> usize {
    let usable = (pill_width - LABEL_PAD_X).max(8.0);
    let per_line = (usable / LABEL_CHAR_WIDTH).floor().max(1.0) as usize;
    let chars = text.chars().count().max(1);
    chars.div_ceil(per_line).clamp(1, LABEL_MAX_LINES)
}

/// Pill height needed for `text` at `pill_width` (grows up to 4 lines).
pub fn label_pill_height(text: &str, pill_width: f32) -> f32 {
    LABEL_PAD_Y + wrapped_label_lines(text, pill_width) as f32 * LABEL_LINE_HEIGHT
}

/// Estimated pill size in logical pixels for a label. Farsi/Latin glyphs are
/// approximated with the same average advance; long labels wrap instead of
/// running off screen or clipping on one line.
pub fn estimated_label_size(text: &str) -> (f32, f32) {
    let chars = text.chars().count() as f32;
    let width = (chars * LABEL_CHAR_WIDTH + 24.0).clamp(36.0, LABEL_MAX_WIDTH);
    let height = label_pill_height(text, width);
    (width, height)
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
    let (mut pw, _) = estimated_label_size(text);
    pw = pw.min((vw - 8.0).max(24.0));
    let mut ph = label_pill_height(text, pw);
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
    fn worker_update_records_callback_and_state_latency() {
        let mut o = OverlayState::new();
        let t0 = Instant::now();
        o.record_submit(t0);
        let callback = t0 + Duration::from_micros(250);
        let applied = t0 + Duration::from_micros(900);
        assert!(o.apply_update(
            OverlayUpdate::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0
            },
            callback,
            applied
        ));
        assert_eq!(o.last_callback_latency_us(), Some(250));
        assert_eq!(o.last_update_latency_us(), Some(900));
    }

    #[test]
    fn point_update_sets_point_mark() {
        let mut o = OverlayState::new();
        o.record_submit(Instant::now());
        assert!(o.apply_update(
            OverlayUpdate::Point {
                x: 250.0,
                y: 750.0,
                label: Some("Send".into())
            },
            Instant::now(),
            Instant::now()
        ));
        assert_eq!(
            o.marks(),
            &[Mark::Point {
                x: 250.0,
                y: 750.0,
                label: Some("Send".into())
            }]
        );
    }

    #[test]
    fn paint_metrics_record_render_and_paint_latency() {
        let t0 = Instant::now();
        let mut m = OverlayPaintMetrics::default();
        assert_eq!(
            m.record_render(t0, t0 + Duration::from_micros(500)),
            Some(500)
        );
        assert_eq!(
            m.record_paint(t0, t0 + Duration::from_micros(1200)),
            Some(1200)
        );
        assert_eq!(m.render_count, 1);
        assert_eq!(m.paint_count, 1);
        assert_eq!(m.last_render_latency_us, Some(500));
        assert_eq!(m.last_paint_latency_us, Some(1200));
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
    fn long_labels_wrap_and_grow_vertically() {
        let (w, h) = estimated_label_size("Hello");
        assert_eq!(h, 30.0);
        assert!((36.0..=LABEL_MAX_WIDTH).contains(&w));
        let long = "یک برچسب بسیار طولانی برای آزمایش شکستن خط و ماندن داخل صفحه";
        let (w2, h2) = estimated_label_size(long);
        assert!(w2 <= LABEL_MAX_WIDTH);
        assert!(h2 > 30.0, "wrapped label should be taller: {h2}");
        assert!(h2 <= LABEL_PAD_Y + LABEL_MAX_LINES as f32 * LABEL_LINE_HEIGHT);
        assert_eq!(wrapped_label_lines("abc", 420.0), 1);
        assert!(wrapped_label_lines(long, 120.0) >= 2);
        // RTL/Persian text still clamps inside a narrow viewport.
        let (ax, ay, px, py, pw, ph) = clamp_label_pill(long, 1000.0, 1000.0, 320.0, 200.0);
        assert!(ax <= 320.0 && ay <= 200.0);
        assert!(px >= 4.0 && px + pw <= 320.0 - 4.0 + 0.1);
        assert!(py >= 4.0 && py + ph <= 200.0 - 4.0 + 0.1);
        // Top-right corner with RTL label stays on screen too.
        let (_, _, px, py, pw, ph) = clamp_label_pill("سلام دنیا", 1000.0, 0.0, 400.0, 300.0);
        assert!(px >= 4.0 && px + pw <= 396.1);
        assert!(py >= 4.0 && py + ph <= 296.1);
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
