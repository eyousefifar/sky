//! Deterministic in-memory platform driver for unit/integration tests and the
//! benchmark harness. Records every action and serves scripted frames.

use crate::controls::ControlMap;
use crate::geometry::{DisplayGeometry, NormRect};
use crate::traits::{ClickKind, Frame, PermissionState, Permissions, PlatformDriver, WindowInfo};
use sky_core::SkyError;
use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub enum RecordedAction {
    Move(f32, f32),
    Click {
        kind: ClickKind,
        at: Option<(u32, u32)>,
    },
    Scroll(i64),
    Press(String),
    Type(String),
    Open(String),
    CopyImage(NormRect),
    RecordScreen(u8),
}

#[derive(Debug, Default)]
struct FakeState {
    display: Option<DisplayGeometry>,
    frames: Vec<Frame>,
    frame_pos: usize,
    pointer: (f32, f32),
    pointer_script: VecDeque<(f32, f32)>,
    actions: Vec<RecordedAction>,
    pointer_after_actions: Option<(f32, f32)>,
    active_window: Option<WindowInfo>,
    control_map: Option<ControlMap>,
    permissions: Option<Permissions>,
    fail_capture: Option<String>,
    fail_input: Option<String>,
    fail_open: Option<String>,
    capture_count: usize,
}

pub struct FakeDriver {
    state: Mutex<FakeState>,
}

impl Default for FakeDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDriver {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeState::default()),
        }
    }

    pub fn set_display(&self, d: DisplayGeometry) {
        self.state.lock().unwrap().display = Some(d);
    }

    pub fn set_frames(&self, frames: Vec<Frame>) {
        let mut s = self.state.lock().unwrap();
        s.frames = frames;
        s.frame_pos = 0;
    }

    pub fn push_frame(&self, frame: Frame) {
        self.state.lock().unwrap().frames.push(frame);
    }

    pub fn set_pointer(&self, x: f32, y: f32) {
        self.state.lock().unwrap().pointer = (x, y);
    }

    /// Script pointer positions returned by `pointer_position()` in order.
    pub fn script_pointer(&self, points: Vec<(f32, f32)>) {
        let mut s = self.state.lock().unwrap();
        s.pointer_script = points.into();
    }

    pub fn actions(&self) -> Vec<RecordedAction> {
        self.state.lock().unwrap().actions.clone()
    }

    pub fn clear_actions(&self) {
        self.state.lock().unwrap().actions.clear();
    }

    pub fn capture_count(&self) -> usize {
        self.state.lock().unwrap().capture_count
    }

    pub fn set_active_window(&self, w: Option<WindowInfo>) {
        self.state.lock().unwrap().active_window = w;
    }

    pub fn set_control_map(&self, map: Option<ControlMap>) {
        self.state.lock().unwrap().control_map = map;
    }

    pub fn set_permissions(&self, p: Permissions) {
        self.state.lock().unwrap().permissions = Some(p);
    }

    pub fn fail_capture(&self, reason: Option<&str>) {
        self.state.lock().unwrap().fail_capture = reason.map(str::to_string);
    }

    pub fn fail_input(&self, reason: Option<&str>) {
        self.state.lock().unwrap().fail_input = reason.map(str::to_string);
    }

    pub fn fail_open(&self, reason: Option<&str>) {
        self.state.lock().unwrap().fail_open = reason.map(str::to_string);
    }

    /// Auto-move pointer to a given normalized position after each input action
    /// (useful for takeover simulation tests).
    pub fn pointer_after_actions(&self, pos: Option<(f32, f32)>) {
        self.state.lock().unwrap().pointer_after_actions = pos;
    }

    fn record(s: &mut FakeState, action: RecordedAction) -> Result<(), SkyError> {
        if let Some(reason) = &s.fail_input {
            return Err(SkyError::Backend(reason.clone()));
        }
        s.actions.push(action);
        if let Some(p) = s.pointer_after_actions {
            s.pointer = p;
        }
        Ok(())
    }
}

impl PlatformDriver for FakeDriver {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .display
            .clone()
            .unwrap_or_default())
    }

    fn capture_screen(&self) -> Result<Frame, SkyError> {
        let mut s = self.state.lock().unwrap();
        if let Some(reason) = &s.fail_capture {
            return Err(SkyError::Backend(reason.clone()));
        }
        s.capture_count += 1;
        if s.frames.is_empty() {
            return Err(SkyError::Backend("no scripted frames".into()));
        }
        let frame = s.frames[s.frame_pos.min(s.frames.len() - 1)].clone();
        if s.frame_pos + 1 < s.frames.len() {
            s.frame_pos += 1;
        }
        Ok(frame)
    }

    fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
        let mut s = self.state.lock().unwrap();
        if let Some(p) = s.pointer_script.pop_front() {
            return Ok(p);
        }
        Ok(s.pointer)
    }

    fn move_pointer(&self, nx: f32, ny: f32) -> Result<(), SkyError> {
        let mut s = self.state.lock().unwrap();
        Self::record(&mut s, RecordedAction::Move(nx, ny))?;
        if s.pointer_after_actions.is_none() {
            s.pointer = (nx, ny);
        }
        Ok(())
    }

    fn click(&self, kind: ClickKind, at: Option<(f32, f32)>) -> Result<(), SkyError> {
        let mut s = self.state.lock().unwrap();
        let at = at.map(|(x, y)| (x.round() as u32, y.round() as u32));
        Self::record(&mut s, RecordedAction::Click { kind, at })?;
        if let Some((x, y)) = at {
            if s.pointer_after_actions.is_none() {
                s.pointer = (x as f32, y as f32);
            }
        }
        Ok(())
    }

    fn scroll(&self, dy: i64) -> Result<(), SkyError> {
        let mut s = self.state.lock().unwrap();
        Self::record(&mut s, RecordedAction::Scroll(dy))
    }

    fn press(&self, chord: &str) -> Result<(), SkyError> {
        let mut s = self.state.lock().unwrap();
        Self::record(&mut s, RecordedAction::Press(chord.to_string()))
    }

    fn type_text(&self, text: &str) -> Result<(), SkyError> {
        let mut s = self.state.lock().unwrap();
        Self::record(&mut s, RecordedAction::Type(text.to_string()))
    }

    fn open_app(&self, app: &str) -> Result<(), SkyError> {
        let mut s = self.state.lock().unwrap();
        if let Some(reason) = &s.fail_open {
            return Err(SkyError::Backend(reason.clone()));
        }
        s.actions.push(RecordedAction::Open(app.to_string()));
        Ok(())
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
        Ok(self.state.lock().unwrap().active_window.clone())
    }

    fn control_map(&self) -> Result<Option<ControlMap>, SkyError> {
        Ok(self.state.lock().unwrap().control_map.clone())
    }

    fn permissions(&self) -> Permissions {
        self.state
            .lock()
            .unwrap()
            .permissions
            .unwrap_or(Permissions {
                screen_capture: PermissionState::Granted,
                input_control: PermissionState::Granted,
                microphone: PermissionState::Unknown,
                accessibility: PermissionState::Unknown,
            })
    }

    fn copy_image(&self, region: NormRect) -> Result<(), SkyError> {
        if !region.is_valid() {
            return Err(SkyError::Backend(format!(
                "invalid copy region: {region:?}"
            )));
        }
        let mut s = self.state.lock().unwrap();
        Self::record(&mut s, RecordedAction::CopyImage(region))
    }

    fn record_screen(&self, seconds: u8) -> Result<(), SkyError> {
        if !(1..=15).contains(&seconds) {
            return Err(SkyError::Backend(format!(
                "invalid record duration: {seconds}s (expected 1..=15)"
            )));
        }
        let mut s = self.state.lock().unwrap();
        Self::record(&mut s, RecordedAction::RecordScreen(seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_actions_and_scripts_frames() {
        let d = FakeDriver::new();
        let a = Frame::solid(4, 4, [255, 0, 0, 255]);
        let b = Frame::solid(4, 4, [0, 0, 255, 255]);
        d.set_frames(vec![a.clone(), b.clone()]);
        assert_eq!(d.capture_screen().unwrap(), a);
        assert_eq!(d.capture_screen().unwrap(), b);
        assert_eq!(d.capture_screen().unwrap(), b);
        assert_eq!(d.capture_count(), 3);

        d.move_pointer(100.0, 200.0).unwrap();
        d.click(ClickKind::Left, None).unwrap();
        d.scroll(600).unwrap();
        d.press("primary+t").unwrap();
        d.type_text("Hello").unwrap();
        d.open_app("calculator").unwrap();
        assert_eq!(
            d.actions(),
            vec![
                RecordedAction::Move(100.0, 200.0),
                RecordedAction::Click {
                    kind: ClickKind::Left,
                    at: None
                },
                RecordedAction::Scroll(600),
                RecordedAction::Press("primary+t".into()),
                RecordedAction::Type("Hello".into()),
                RecordedAction::Open("calculator".into()),
            ]
        );
        assert_eq!(d.pointer_position().unwrap(), (100.0, 200.0));
    }

    #[test]
    fn failure_injection_and_pointer_script() {
        let d = FakeDriver::new();
        d.set_frames(vec![Frame::solid(2, 2, [1, 2, 3, 255])]);
        d.fail_capture(Some("denied"));
        assert!(d.capture_screen().is_err());
        d.fail_capture(None);
        assert!(d.capture_screen().is_ok());
        d.script_pointer(vec![(1.0, 2.0), (3.0, 4.0)]);
        assert_eq!(d.pointer_position().unwrap(), (1.0, 2.0));
        assert_eq!(d.pointer_position().unwrap(), (3.0, 4.0));
        d.fail_input(Some("no input"));
        assert!(d.click(ClickKind::Left, None).is_err());
        assert!(d.actions().is_empty());
    }

    #[test]
    fn permissions_default_and_override() {
        let d = FakeDriver::new();
        let default = d.permissions();
        assert_eq!(default.screen_capture, PermissionState::Granted);
        assert_eq!(default.input_control, PermissionState::Granted);
        assert_eq!(default.microphone, PermissionState::Unknown);
        assert_eq!(default.accessibility, PermissionState::Unknown);

        let custom = Permissions {
            screen_capture: PermissionState::Denied,
            input_control: PermissionState::Granted,
            microphone: PermissionState::NotRequired,
            accessibility: PermissionState::Unknown,
        };
        d.set_permissions(custom);
        assert_eq!(d.permissions(), custom);
    }

    #[test]
    fn active_window_control_map_and_display_are_scriptable() {
        let d = FakeDriver::new();
        assert_eq!(d.display_info().unwrap(), DisplayGeometry::default());
        assert!(d.active_window().unwrap().is_none());
        assert!(d.control_map().unwrap().is_none());
        assert!(d.active_window_bounds().unwrap().is_none());

        d.set_display(DisplayGeometry::new(100, 50, 800, 600, 2.0));
        let window = WindowInfo {
            app: "Demo".into(),
            title: "Demo window".into(),
            bounds: Some(crate::traits::RectPx {
                x: 180,
                y: 110,
                w: 160,
                h: 120,
            }),
        };
        d.set_active_window(Some(window.clone()));
        assert_eq!(d.active_window().unwrap(), Some(window));
        assert_eq!(
            d.active_window_bounds().unwrap(),
            Some(NormRect {
                x: 100.0,
                y: 100.0,
                w: 200.0,
                h: 200.0
            })
        );

        let map = ControlMap {
            app: "Demo".into(),
            window: "Demo window".into(),
            controls: vec![],
        };
        d.set_control_map(Some(map.clone()));
        assert_eq!(d.control_map().unwrap(), Some(map));
    }

    #[test]
    fn click_rounding_failures_and_pointer_override() {
        let d = FakeDriver::new();
        d.click(ClickKind::Right, Some((12.4, 99.6))).unwrap();
        d.click(ClickKind::Double, None).unwrap();
        assert_eq!(
            d.actions(),
            vec![
                RecordedAction::Click {
                    kind: ClickKind::Right,
                    at: Some((12, 100))
                },
                RecordedAction::Click {
                    kind: ClickKind::Double,
                    at: None
                },
            ]
        );
        assert_eq!(d.pointer_position().unwrap(), (12.0, 100.0));

        d.fail_open(Some("no launcher"));
        let err = d.open_app("calculator").unwrap_err();
        assert!(err.to_string().contains("no launcher"));
        d.fail_open(None);
        d.open_app("calculator").unwrap();

        // pointer_after_actions overrides the pointer state after input.
        let d = FakeDriver::new();
        d.pointer_after_actions(Some((42.0, 77.0)));
        d.move_pointer(10.0, 20.0).unwrap();
        assert_eq!(d.pointer_position().unwrap(), (42.0, 77.0));
    }

    #[test]
    fn copy_image_record_screen_and_takeover_polling() {
        let d = FakeDriver::new();
        let region = NormRect {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 50.0,
        };
        d.copy_image(region).unwrap();
        assert!(d
            .copy_image(NormRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 10.0
            })
            .is_err());
        d.record_screen(5).unwrap();
        assert!(d.record_screen(0).is_err());
        assert!(d.record_screen(16).is_err());
        assert_eq!(
            d.actions(),
            vec![
                RecordedAction::CopyImage(region),
                RecordedAction::RecordScreen(5)
            ]
        );

        d.script_pointer(vec![(100.0, 100.0), (105.0, 100.0), (130.0, 100.0)]);
        let mut watcher = d.watch_takeover(sky_core::config::PointerMode::Sensitive);
        assert!(!d.poll_takeover(&mut watcher, 0.0).unwrap());
        assert!(!d.poll_takeover(&mut watcher, 16.0).unwrap());
        assert!(d.poll_takeover(&mut watcher, 32.0).unwrap());

        d.fail_input(Some("no input"));
        assert!(d.copy_image(region).is_err());
        assert!(d.record_screen(2).is_err());
    }

    #[test]
    fn empty_frame_script_errors_clearly() {
        let d = FakeDriver::new();
        let err = d.capture_screen().unwrap_err();
        assert!(err.to_string().contains("no scripted frames"));
        assert_eq!(d.capture_count(), 1);
    }

    #[test]
    fn frame_hash_and_downscale() {
        let big = Frame::from_rgba(200, 100, &vec![128u8; 200 * 100 * 4]).unwrap();
        let h = big.hash_hex();
        assert_eq!(h.len(), 64);
        let small = big.downscale_jpeg(64, 78).unwrap();
        assert_eq!(small.width, 64);
        assert_eq!(small.height, 32);
        assert_eq!(small.format, crate::traits::ImageFormat::Jpeg);
        assert_ne!(small.hash, big.hash);
        assert!(small
            .base64_data_url()
            .starts_with("data:image/jpeg;base64,"));
        let rgb = big.decode_rgb().unwrap();
        assert_eq!(rgb.dimensions(), (200, 100));
    }
}
