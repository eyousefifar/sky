//! `sky-platform` — display geometry, platform traits, safety controls and
//! concrete Linux (X11/XWayland + COSMIC/Wayland portals + AT-SPI) / macOS
//! backends plus deterministic fakes.

pub mod controls;
pub mod fake;
pub mod geometry;
pub mod input_monitor;
pub mod ipc;
pub mod takeover;
pub mod traits;

#[cfg(target_os = "linux")]
pub mod atspi;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "linux")]
pub mod portal;

#[cfg(target_os = "macos")]
pub mod macos;

pub use controls::{
    clean_name, find_label, point_target, Control, ControlMap, ControlRole, ControlSnapshot,
    PointTarget, RawControl,
};
pub use fake::{FakeDriver, RecordedAction};
pub use geometry::{DisplayGeometry, NormRect};
pub use ipc::{IpcClient, IpcCommand, IpcServer};
pub use takeover::{moved_during_action, watch_movement, PointerWatcher};
pub use traits::*;

use sky_core::SkyError;

/// Detect and construct the best available platform driver for this session.
///
/// On Linux Wayland/COSMIC sessions the XDG portal backend (`linux-portal`) is
/// selected only when Screenshot + RemoteDesktop portals are reachable; it
/// falls back to the X11/XWayland driver (`linux-x11`) otherwise. Set
/// `SKY_PLATFORM_BACKEND=x11` or `portal` to override selection.
pub fn detect() -> std::sync::Arc<dyn PlatformDriver> {
    #[cfg(target_os = "linux")]
    {
        let choice = std::env::var("SKY_PLATFORM_BACKEND")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let mut reasons = Vec::new();
        if choice == "portal" {
            return match portal::CosmicPortalDriver::detect() {
                Ok(driver) => std::sync::Arc::new(driver),
                Err(err) => std::sync::Arc::new(UnavailableDriver {
                    reason: err.to_string(),
                }),
            };
        }
        if choice != "x11" {
            let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            let wayland = std::env::var("WAYLAND_DISPLAY").ok();
            if portal::is_wayland_session(&session_type, wayland.as_deref()) {
                match portal::CosmicPortalDriver::detect() {
                    Ok(driver) => return std::sync::Arc::new(driver),
                    Err(err) => reasons.push(format!("portal: {err}")),
                }
            }
        }
        match linux::LinuxDriver::detect() {
            Ok(driver) => return std::sync::Arc::new(driver),
            Err(err) => {
                reasons.push(format!("x11: {err}"));
                return std::sync::Arc::new(UnavailableDriver {
                    reason: reasons.join("; "),
                });
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        match macos::MacDriver::detect() {
            Ok(driver) => return std::sync::Arc::new(driver),
            Err(err) => {
                return std::sync::Arc::new(UnavailableDriver {
                    reason: err.to_string(),
                })
            }
        }
    }
    #[allow(unreachable_code)]
    std::sync::Arc::new(UnavailableDriver {
        reason: "unsupported platform".into(),
    })
}

/// Fallback driver that reports explicit errors instead of failing silently.
pub struct UnavailableDriver {
    pub reason: String,
}

impl PlatformDriver for UnavailableDriver {
    fn name(&self) -> &'static str {
        "unavailable"
    }
    fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn capture_screen(&self) -> Result<Frame, SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn move_pointer(&self, _nx: f32, _ny: f32) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn click(&self, _kind: ClickKind, _at: Option<(f32, f32)>) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn scroll(&self, _dy: i64) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn press(&self, _chord: &str) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn type_text(&self, _text: &str) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn open_app(&self, _app: &str) -> Result<(), SkyError> {
        Err(SkyError::Unavailable(self.reason.clone()))
    }
    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
        Ok(None)
    }
    fn control_map(&self) -> Result<Option<ControlMap>, SkyError> {
        Ok(None)
    }
    fn permissions(&self) -> Permissions {
        Permissions::unknown()
    }
}
