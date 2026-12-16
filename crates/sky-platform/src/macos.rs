//! macOS backend skeleton. Uses the same traits as Linux; native
//! ScreenCaptureKit + CGEvent + AXUIElement bindings require a Mac with full
//! Xcode to compile and test, so this build reports an explicit error instead
//! of silently pretending to work.

use crate::geometry::DisplayGeometry;
use crate::traits::{ClickKind, Frame, PermissionState, Permissions, PlatformDriver, WindowInfo};
use sky_core::SkyError;

pub struct MacDriver;

impl MacDriver {
    pub fn detect() -> Result<Self, SkyError> {
        Err(SkyError::Unavailable(
            "macOS backend is not compiled into this Linux build; build on macOS with Xcode for ScreenCaptureKit/CGEvent/AXUIElement support".into(),
        ))
    }
}

impl PlatformDriver for MacDriver {
    fn name(&self) -> &'static str {
        "macos"
    }
    fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
        Err(SkyError::Unavailable(
            "macOS backend unavailable in this build".into(),
        ))
    }
    fn capture_screen(&self) -> Result<Frame, SkyError> {
        Err(SkyError::Unavailable(
            "macOS capture requires Screen Recording TCC permission".into(),
        ))
    }
    fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
        Err(SkyError::Unavailable(
            "macOS backend unavailable in this build".into(),
        ))
    }
    fn move_pointer(&self, _nx: f32, _ny: f32) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "macOS input requires Accessibility TCC permission".into(),
        ))
    }
    fn click(&self, _kind: ClickKind, _at: Option<(f32, f32)>) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "macOS input requires Accessibility TCC permission".into(),
        ))
    }
    fn scroll(&self, _dy: i64) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "macOS input requires Accessibility TCC permission".into(),
        ))
    }
    fn press(&self, _chord: &str) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "macOS input requires Accessibility TCC permission".into(),
        ))
    }
    fn type_text(&self, _text: &str) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "macOS input requires Accessibility TCC permission".into(),
        ))
    }
    fn open_app(&self, _app: &str) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(
            "macOS backend unavailable in this build".into(),
        ))
    }
    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
        Ok(None)
    }
    fn control_map(&self) -> Result<Option<crate::controls::ControlMap>, SkyError> {
        Ok(None)
    }
    fn permissions(&self) -> Permissions {
        Permissions {
            screen_capture: PermissionState::Unknown,
            input_control: PermissionState::Unknown,
            microphone: PermissionState::Unknown,
            accessibility: PermissionState::Unknown,
        }
    }
}
