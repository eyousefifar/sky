//! User takeover detection: pointer movement limits ported from Opensky
//! `input-guard.js`. While waiting for a model the limit is max(6, profile
//! limit); during an action it is the profile limit measured from the target.
//! `Controller` allows slow stick drift up to 25 px/s with a hard 64 px cap.

use sky_core::config::PointerMode;

pub fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = a.0 as f64 - b.0 as f64;
    let dy = a.1 as f64 - b.1 as f64;
    (dx * dx + dy * dy).sqrt() as f32
}

/// Did the pointer move further than allowed from the intended action target?
pub fn moved_during_action(mode: PointerMode, expected: (f32, f32), current: (f32, f32)) -> bool {
    distance(expected, current) > mode.action_limit_px()
}

/// Stateful watcher for movement while waiting for a model/action.
#[derive(Debug, Clone)]
pub struct PointerWatcher {
    mode: PointerMode,
    origin: Option<(f32, f32)>,
    anchor: Option<(f32, f32)>,
    previous_ms: Option<f64>,
}

impl PointerWatcher {
    pub fn new(mode: PointerMode) -> Self {
        Self {
            mode,
            origin: None,
            anchor: None,
            previous_ms: None,
        }
    }

    pub fn reset(&mut self) {
        self.origin = None;
        self.anchor = None;
        self.previous_ms = None;
    }

    /// Sample a pointer position at monotonic `now_ms`. Returns true when the
    /// user has taken over.
    pub fn sample(&mut self, point: (f32, f32), now_ms: f64) -> bool {
        if self.origin.is_none() {
            self.origin = Some(point);
            self.anchor = Some(point);
            self.previous_ms = Some(now_ms);
            return false;
        }
        let origin = self.origin.unwrap();
        let anchor = self.anchor.unwrap();
        let limit = self.mode.wait_limit_px().max(6.0);
        let offset = distance(anchor, point);
        if offset > limit {
            return true;
        }
        if self.mode == PointerMode::Controller {
            if distance(origin, point) > 64.0 {
                return true;
            }
            let prev = self.previous_ms.unwrap_or(now_ms);
            let allowance = (now_ms - prev).clamp(0.0, 150.0) / 40.0;
            self.previous_ms = Some(now_ms);
            let fraction = if offset > 0.0 {
                ((allowance as f32) / offset).min(1.0)
            } else {
                0.0
            };
            self.anchor = Some((
                anchor.0 + (point.0 - anchor.0) * fraction,
                anchor.1 + (point.1 - anchor.1) * fraction,
            ));
        }
        false
    }
}

pub fn watch_movement(mode: PointerMode) -> PointerWatcher {
    PointerWatcher::new(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_limits_per_profile() {
        assert!(!moved_during_action(
            PointerMode::Sensitive,
            (0.0, 0.0),
            (5.0, 0.0)
        ));
        assert!(moved_during_action(
            PointerMode::Sensitive,
            (0.0, 0.0),
            (5.1, 0.0)
        ));
        assert!(!moved_during_action(
            PointerMode::Standard,
            (0.0, 0.0),
            (10.0, 0.0)
        ));
        assert!(moved_during_action(
            PointerMode::Standard,
            (0.0, 0.0),
            (10.1, 0.0)
        ));
        assert!(!moved_during_action(
            PointerMode::Controller,
            (0.0, 0.0),
            (16.0, 0.0)
        ));
        assert!(moved_during_action(
            PointerMode::Controller,
            (0.0, 0.0),
            (16.5, 0.0)
        ));
    }

    #[test]
    fn wait_limits_per_profile() {
        // Sensitive/Standard wait thresholds: exact limit allowed, over trips.
        for (mode, limit) in [
            (PointerMode::Sensitive, 6.0f32),
            (PointerMode::Standard, 10.0),
        ] {
            let mut w = watch_movement(mode);
            assert!(!w.sample((50.0, 50.0), 0.0));
            assert!(
                !w.sample((50.0 + limit, 50.0), 16.0),
                "{mode:?} limit {limit}"
            );
            assert!(
                w.sample((50.0 + limit + 0.01, 50.0), 32.0),
                "{mode:?} trips over {limit}"
            );
        }
        // Controller: a fresh jump over 16 px trips; gradual drift is covered below.
        let mut controller = watch_movement(PointerMode::Controller);
        assert!(!controller.sample((50.0, 50.0), 0.0));
        assert!(controller.sample((50.0 + 16.01, 50.0), 16.0));
        let mut controller = watch_movement(PointerMode::Controller);
        assert!(!controller.sample((50.0, 50.0), 0.0));
        assert!(!controller.sample((50.0 + 16.0, 50.0), 16.0));
    }

    #[test]
    fn controller_drift_above_threshold_trips_before_hard_cap() {
        let mut w = watch_movement(PointerMode::Controller);
        assert!(!w.sample((0.0, 0.0), 0.0));
        // 40 px/s = 0.64 px per 16 ms sample, above the 25 px/s drift allowance.
        let mut x = 0.0f32;
        let mut tripped_at = None;
        for i in 1..=80 {
            x += 0.64;
            if w.sample((x, 0.0), i as f64 * 16.0) {
                tripped_at = Some(x);
                break;
            }
        }
        let x = tripped_at.expect("controller should trip on sustained 40 px/s drift");
        assert!(
            x < 64.0,
            "slow-drift threshold should trip before 64 px cap, at {x}"
        );
    }

    #[test]
    fn controller_large_time_gap_is_capped() {
        let mut w = watch_movement(PointerMode::Controller);
        assert!(!w.sample((0.0, 0.0), 0.0));
        // A 2 s stall gives at most 150 ms / 40 = 3.75 px drift allowance,
        // not the full 50 px, so a 10 px move advances the anchor only 3.75 px.
        assert!(!w.sample((10.0, 0.0), 2000.0));
        let anchor = w.anchor.expect("anchored after first sample");
        assert!((anchor.0 - 3.75).abs() < 1e-4, "anchor {anchor:?}");
        assert_eq!(anchor.1, 0.0);
    }

    #[test]
    fn sensitive_watcher_trips_on_movement() {
        let mut w = watch_movement(PointerMode::Sensitive);
        assert!(!w.sample((100.0, 100.0), 0.0));
        assert!(!w.sample((105.0, 100.0), 16.0));
        assert!(w.sample((107.0, 100.0), 32.0));
    }

    #[test]
    fn standard_watcher_allows_ten_pixels() {
        let mut w = watch_movement(PointerMode::Standard);
        assert!(!w.sample((0.0, 0.0), 0.0));
        assert!(!w.sample((10.0, 0.0), 16.0));
        assert!(w.sample((10.5, 0.0), 32.0));
    }

    #[test]
    fn controller_follows_slow_drift_but_caps_total() {
        let mut w = watch_movement(PointerMode::Controller);
        assert!(!w.sample((0.0, 0.0), 0.0));
        // Simulate 25 px/s drift (0.4 px per 16 ms) for 40 samples = 640ms => 16px
        let mut x = 0.0f32;
        for i in 1..=40 {
            x += 0.4;
            assert!(!w.sample((x, 0.0), i as f64 * 16.0), "sample {i} x={x}");
        }
        // A sudden jump triggers; a long stall allowance is capped at 150ms.
        assert!(w.sample((x + 20.0, 0.0), 700.0));
        // Hard total cap 64px even with slow drift: force giant gap then keep
        // the anchor following slowly; origin check still trips beyond 64.
        let mut w2 = watch_movement(PointerMode::Controller);
        assert!(!w2.sample((0.0, 0.0), 0.0));
        let mut x = 0.0f32;
        for i in 1..=200 {
            x += 0.4;
            // 25 px/s at 16ms is 0.4px, exactly the drift allowance.
            let tripped = w2.sample((x, 0.0), i as f64 * 16.0);
            if tripped {
                assert!(x > 64.0, "tripped early at {x}");
                return;
            }
        }
        panic!("controller watcher never tripped beyond 64 px");
    }

    #[test]
    fn reset_starts_fresh() {
        let mut w = watch_movement(PointerMode::Sensitive);
        assert!(!w.sample((0.0, 0.0), 0.0));
        assert!(w.sample((10.0, 0.0), 16.0));
        w.reset();
        assert!(!w.sample((10.0, 0.0), 32.0));
    }
}
