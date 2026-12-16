//! Platform driver traits and frame/permission types.

use crate::controls::ControlMap;
use crate::geometry::{DisplayGeometry, NormRect};
use crate::takeover::PointerWatcher;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sky_core::config::PointerMode;
use sky_core::SkyError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClickKind {
    Left,
    Double,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

/// A captured primary-display frame. Pixels are never logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub bytes: Vec<u8>,
    pub hash: [u8; 32],
}

impl Frame {
    pub fn from_encoded(width: u32, height: u32, format: ImageFormat, bytes: Vec<u8>) -> Self {
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        Self {
            width,
            height,
            format,
            bytes,
            hash,
        }
    }

    /// Create a PNG frame from raw RGBA pixels.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, SkyError> {
        let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
            .ok_or_else(|| SkyError::Backend("invalid RGBA buffer size".into()))?;
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| SkyError::Backend(format!("png encode: {e}")))?;
        Ok(Self::from_encoded(
            width,
            height,
            ImageFormat::Png,
            cursor.into_inner(),
        ))
    }

    /// Solid-color PNG frame (useful for tests and fixtures).
    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            buf.extend_from_slice(&rgba);
        }
        Self::from_rgba(width, height, &buf).expect("solid frame encodes")
    }

    pub fn hash_hex(&self) -> String {
        self.hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn mime(&self) -> &'static str {
        match self.format {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
        }
    }

    pub fn base64_data_url(&self) -> String {
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        format!("data:{};base64,{}", self.mime(), encoded)
    }

    /// Decode to RGB8 (used by eval/scoring or image preprocessing).
    pub fn decode_rgb(&self) -> Result<image::RgbImage, SkyError> {
        let img = image::load_from_memory(&self.bytes)
            .map_err(|e| SkyError::Backend(format!("decode image: {e}")))?;
        Ok(img.to_rgb8())
    }

    /// Resize long edge to `max_edge` and re-encode as JPEG at `quality`
    /// (1..=100). Returns the original frame if it already fits.
    pub fn downscale_jpeg(&self, max_edge: u32, quality: u8) -> Result<Frame, SkyError> {
        let img = image::load_from_memory(&self.bytes)
            .map_err(|e| SkyError::Backend(format!("decode image: {e}")))?;
        let (w, h) = (img.width(), img.height());
        let long = w.max(h);
        let out_img = if long > max_edge {
            let scale = max_edge as f32 / long as f32;
            let nw = ((w as f32 * scale).round() as u32).max(1);
            let nh = ((h as f32 * scale).round() as u32).max(1);
            image::DynamicImage::ImageRgb8(img.to_rgb8()).resize(
                nw,
                nh,
                image::imageops::FilterType::Triangle,
            )
        } else {
            image::DynamicImage::ImageRgb8(img.to_rgb8())
        };
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality);
        enc.encode_image(&out_img)
            .map_err(|e| SkyError::Backend(format!("jpeg encode: {e}")))?;
        Ok(Frame::from_encoded(
            out_img.width(),
            out_img.height(),
            ImageFormat::Jpeg,
            cursor.into_inner(),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub app: String,
    pub title: String,
    pub bounds: Option<RectPx>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectPx {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionState {
    Granted,
    Denied,
    Unknown,
    NotRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub screen_capture: PermissionState,
    pub input_control: PermissionState,
    pub microphone: PermissionState,
    pub accessibility: PermissionState,
}

impl Permissions {
    pub fn unknown() -> Self {
        Self {
            screen_capture: PermissionState::Unknown,
            input_control: PermissionState::Unknown,
            microphone: PermissionState::Unknown,
            accessibility: PermissionState::Unknown,
        }
    }
}

/// One driver interface for screen capture, input and accessibility.
pub trait PlatformDriver: Send + Sync {
    fn name(&self) -> &'static str;
    fn display_info(&self) -> Result<DisplayGeometry, SkyError>;
    fn capture_screen(&self) -> Result<Frame, SkyError>;
    fn pointer_position(&self) -> Result<(f32, f32), SkyError>;
    fn move_pointer(&self, nx: f32, ny: f32) -> Result<(), SkyError>;
    fn click(&self, kind: ClickKind, at: Option<(f32, f32)>) -> Result<(), SkyError>;
    fn scroll(&self, dy: i64) -> Result<(), SkyError>;
    fn press(&self, chord: &str) -> Result<(), SkyError>;
    fn type_text(&self, text: &str) -> Result<(), SkyError>;
    fn open_app(&self, app: &str) -> Result<(), SkyError>;
    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError>;
    fn control_map(&self) -> Result<Option<ControlMap>, SkyError>;
    fn permissions(&self) -> Permissions;

    /// Normalized 0..1000 bounds of the active window, when both its pixel
    /// bounds and the primary display geometry are known. Useful for guard /
    /// review window-change checks and bar overlap tests.
    fn active_window_bounds(&self) -> Result<Option<NormRect>, SkyError> {
        let Some(window) = self.active_window()? else {
            return Ok(None);
        };
        let Some(bounds) = window.bounds else {
            return Ok(None);
        };
        let display = self.display_info()?;
        Ok(Some(display.rect_to_norm(
            bounds.x as f64,
            bounds.y as f64,
            bounds.w as f64,
            bounds.h as f64,
        )))
    }

    /// Sample the pointer once and feed it to a takeover watcher. Default
    /// implementation uses `pointer_position()`; fakes can script samples.
    fn poll_takeover(&self, watcher: &mut PointerWatcher, now_ms: f64) -> Result<bool, SkyError> {
        let point = self.pointer_position()?;
        Ok(watcher.sample(point, now_ms))
    }

    /// Convenience constructor matching the driver's current read-only mode is
    /// intentionally left to callers; this default only exposes a watcher.
    fn watch_takeover(&self, mode: PointerMode) -> PointerWatcher {
        PointerWatcher::new(mode)
    }

    /// Screen recording (opt-in `record` action). Default is an explicit
    /// unavailable error instead of a silent no-op.
    fn record_screen(&self, seconds: u8) -> Result<(), SkyError> {
        if !(1..=15).contains(&seconds) {
            return Err(SkyError::Backend(format!(
                "invalid record duration: {seconds}s (expected 1..=15)"
            )));
        }
        Err(SkyError::Unavailable(format!(
            "screen recording is not implemented by {}",
            self.name()
        )))
    }

    /// Copy a normalized screen region to the clipboard (`copy_region`
    /// action). Default is an explicit unavailable error.
    fn copy_image(&self, region: NormRect) -> Result<(), SkyError> {
        if !region.is_valid() {
            return Err(SkyError::Backend(format!(
                "invalid copy region: {region:?}"
            )));
        }
        Err(SkyError::Unavailable(format!(
            "copy region is not implemented by {}",
            self.name()
        )))
    }
}
