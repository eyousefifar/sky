//! Linux backend: X11 / XWayland via pure-Rust `x11rb` (RandR monitors, X11
//! capture, XTEST input, EWMH active window) plus native COSMIC portal probing
//! over D-Bus. Works on the current COSMIC Wayland session for XWayland apps
//! and X11 sessions; Wayland-native capture/input uses the portals probed in
//! `probe()`.
//!
//! COSMIC XWayland live findings (2026-12-16): root `GetImage` returns
//! BadMatch (window drawable capture works), XTest fake pointer/key events are
//! accepted by the server but produce no X11 events in target windows, and
//! `_NET_ACTIVE_WINDOW` can stay 0. `XWarpPointer` still updates the X11
//! pointer, but `XSetInputFocus` can trigger GTK focus-in handling that drops
//! an entry's widget focus. Production capture/input on Wayland uses the
//! portal backend; the eval fixture uses a controlled X11 window with
//! `GDK_CORE_DEVICE_EVENTS=1` and window-targeted `XSendEvent` input (see
//! `sky-eval/src/fixture.rs`).

use crate::controls::{clean_name, ControlMap, ControlRole};
use crate::geometry::DisplayGeometry;
use crate::traits::{
    ClickKind, Frame, PermissionState, Permissions, PlatformDriver, RectPx, WindowInfo,
};
use sky_core::{canonical_app, SkyError};
use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::image::{Image, PixelLayout};
use x11rb::protocol::randr::ConnectionExt as RandrExt;
use x11rb::protocol::xproto::{
    ConnectionExt as XprotoExt, Window, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as XtestExt;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;

// X11 keysyms used by the shortcut grammar.
const KS_CONTROL_L: u32 = 0xffe3;
const KS_SHIFT_L: u32 = 0xffe1;
const KS_ALT_L: u32 = 0xffe9;
const KS_SUPER_L: u32 = 0xffeb;
const KS_ESCAPE: u32 = 0xff1b;
const KS_TAB: u32 = 0xff09;
const KS_RETURN: u32 = 0xff0d;
const KS_BACKSPACE: u32 = 0xff08;
const KS_DELETE: u32 = 0xffff;
const KS_HOME: u32 = 0xff50;
const KS_END: u32 = 0xff57;
const KS_LEFT: u32 = 0xff51;
const KS_UP: u32 = 0xff52;
const KS_RIGHT: u32 = 0xff53;
const KS_DOWN: u32 = 0xff54;
const KS_PAGE_UP: u32 = 0xff55;
const KS_PAGE_DOWN: u32 = 0xff56;

struct X11State {
    conn: RustConnection,
    display: String,
    screen: usize,
    root: Window,
    layout: PixelLayout,
    xtest: bool,
}

pub struct LinuxDriver {
    display: String,
    state: Mutex<X11State>,
}

impl LinuxDriver {
    pub fn detect() -> Result<Self, SkyError> {
        let display = std::env::var("DISPLAY").unwrap_or_default();
        if display.is_empty() {
            return Err(SkyError::Unavailable(
                "X11/XWayland DISPLAY is not set; Wayland portal backend not yet active".into(),
            ));
        }
        let (conn, screen) = x11rb::connect(None).map_err(|e| {
            SkyError::Unavailable(format!("X11 connect to DISPLAY={display} failed: {e}"))
        })?;
        if screen >= conn.setup().roots.len() {
            return Err(SkyError::Unavailable(format!(
                "X11 screen index {screen} out of range for DISPLAY={display}"
            )));
        }
        let root = conn.setup().roots[screen].root;
        let setup = conn.setup();
        let root_visual = setup.roots[screen].root_visual;
        let visual = setup
            .roots
            .get(screen)
            .and_then(|r| {
                r.allowed_depths
                    .iter()
                    .find_map(|d| d.visuals.iter().find(|v| v.visual_id == root_visual))
            })
            .ok_or_else(|| SkyError::Unavailable("root visual not found".into()))?;
        let layout = PixelLayout::from_visual_type(*visual)
            .map_err(|e| SkyError::Unavailable(format!("visual layout: {e}")))?;
        let xtest = xtest_present(&conn);
        let state_display = display.clone();
        Ok(Self {
            display,
            state: Mutex::new(X11State {
                conn,
                display: state_display,
                screen,
                root,
                layout,
                xtest,
            }),
        })
    }

    pub fn display_name(&self) -> &str {
        &self.display
    }

    fn ensure_xtest(state: &X11State) -> Result<(), SkyError> {
        if state.xtest {
            Ok(())
        } else {
            Err(SkyError::Unavailable(format!(
                "XTest extension is unavailable on DISPLAY={}",
                state.display
            )))
        }
    }

    fn capture_region_locked(
        state: &X11State,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<Frame, SkyError> {
        Self::capture_drawable_locked(state, state.root, x, y, width, height)
    }

    fn capture_drawable_locked(
        state: &X11State,
        drawable: Window,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<Frame, SkyError> {
        if width == 0 || height == 0 {
            return Err(SkyError::Backend(format!(
                "X11 capture failed: zero size ({width}x{height})"
            )));
        }
        let w = width.min(u16::MAX as u32) as u16;
        let h = height.min(u16::MAX as u32) as u16;
        let gx = x.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let gy = y.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        // Use a depth-valid plane mask instead of Image::get's `!0`; some
        // servers reject bits above the root depth with BadMatch.
        let depth = state.conn.setup().roots[state.screen].root_depth;
        let plane_mask = if depth >= 32 {
            u32::MAX
        } else {
            (1u32 << depth) - 1
        };
        let reply = x11rb::protocol::xproto::get_image(
            &state.conn,
            x11rb::protocol::xproto::ImageFormat::Z_PIXMAP,
            drawable,
            gx,
            gy,
            w,
            h,
            plane_mask,
        )
        .map_err(|e| {
            SkyError::Backend(format!(
                "X11 capture request failed on DISPLAY={} ({}x{} at {},{}): {e}",
                state.display, w, h, x, y
            ))
        })?
        .reply()
        .map_err(|e| {
            SkyError::Backend(format!(
                "X11 capture failed on DISPLAY={} ({}x{} at {},{}): {e}",
                state.display, w, h, x, y
            ))
        })?;
        let image = Image::get_from_reply(state.conn.setup(), w, h, reply).map_err(|e| {
            SkyError::Backend(format!(
                "X11 capture decode failed on DISPLAY={} ({}x{} at {},{}): {e}",
                state.display, w, h, x, y
            ))
        })?;
        let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for yy in 0..h {
            for xx in 0..w {
                let pixel = image.get_pixel(xx, yy);
                let (r, g, b) = state.layout.decode(pixel);
                rgba.extend_from_slice(&[(r >> 8) as u8, (g >> 8) as u8, (b >> 8) as u8, 255]);
            }
        }
        Frame::from_rgba(w as u32, h as u32, &rgba)
    }

    /// Capture a root-coordinate rectangle (used by isolated eval fixture windows).
    #[doc(hidden)]
    pub fn capture_rect_px(
        &self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<Frame, SkyError> {
        let state = self.state.lock().unwrap();
        Self::capture_region_locked(&state, x, y, width, height)
    }

    /// Capture a specific X11 window drawable (works on COSMIC XWayland where
    /// root GetImage can return BadMatch). Used by the guarded eval fixture.
    #[doc(hidden)]
    pub fn capture_window_px(
        &self,
        window_id: u32,
        width: u32,
        height: u32,
    ) -> Result<Frame, SkyError> {
        let state = self.state.lock().unwrap();
        Self::capture_drawable_locked(&state, window_id, 0, 0, width, height)
    }

    /// Move the pointer to absolute root coordinates (used by guarded eval drivers).
    #[doc(hidden)]
    pub fn move_pointer_px(&self, x: i32, y: i32) -> Result<(), SkyError> {
        let state = self.state.lock().unwrap();
        let gx = x.clamp(0, i16::MAX as i32) as i16;
        let gy = y.clamp(0, i16::MAX as i32) as i16;
        state
            .conn
            .warp_pointer(0u32, state.root, 0, 0, 0, 0, gx, gy)
            .map_err(|e| SkyError::Backend(format!("X11 warp pointer failed: {e}")))?;
        state
            .conn
            .sync()
            .map_err(|e| SkyError::Backend(format!("X11 sync after motion: {e}")))?;
        // Let the Wayland compositor observe the new pointer location first.
        std::thread::sleep(Duration::from_millis(30));
        Ok(())
    }

    /// Query the pointer in absolute root coordinates.
    #[doc(hidden)]
    pub fn pointer_position_px(&self) -> Result<(i32, i32), SkyError> {
        let state = self.state.lock().unwrap();
        let reply = state
            .conn
            .query_pointer(state.root)
            .map_err(|e| SkyError::Backend(e.to_string()))?
            .reply()
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        Ok((reply.root_x as i32, reply.root_y as i32))
    }

    /// Window currently under the pointer (root child), for guarded eval input.
    #[doc(hidden)]
    pub fn pointer_window_px(&self) -> Result<u32, SkyError> {
        let state = self.state.lock().unwrap();
        let reply = state
            .conn
            .query_pointer(state.root)
            .map_err(|e| SkyError::Backend(e.to_string()))?
            .reply()
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        Ok(reply.child)
    }

    /// Bounds of a specific X11 window in root coordinates.
    #[doc(hidden)]
    pub fn window_bounds_px(&self, window: u32) -> Result<RectPx, SkyError> {
        let state = self.state.lock().unwrap();
        let geom = state
            .conn
            .get_geometry(window)
            .map_err(|e| SkyError::Backend(e.to_string()))?
            .reply()
            .map_err(|e| SkyError::Backend(format!("window geometry: {e}")))?;
        let translated = state
            .conn
            .translate_coordinates(window, state.root, 0, 0)
            .map_err(|e| SkyError::Backend(e.to_string()))?
            .reply()
            .map_err(|e| SkyError::Backend(format!("window translate: {e}")))?;
        Ok(RectPx {
            x: translated.dst_x as i32,
            y: translated.dst_y as i32,
            w: geom.width as u32,
            h: geom.height as u32,
        })
    }

    /// Focus a specific X11 window. Note: under COSMIC XWayland this can
    /// trigger GTK focus-in handling and reset an entry's widget focus; the
    /// guarded fixture driver intentionally uses window-targeted SendEvent
    /// input without calling this.
    #[doc(hidden)]
    pub fn focus_window_px(&self, window: u32) -> Result<(), SkyError> {
        let state = self.state.lock().unwrap();
        state
            .conn
            .set_input_focus(x11rb::protocol::xproto::InputFocus::PARENT, window, 0u32)
            .map_err(|e| SkyError::Backend(format!("set_input_focus: {e}")))?;
        state
            .conn
            .sync()
            .map_err(|e| SkyError::Backend(format!("X11 sync after focus: {e}")))?;
        Ok(())
    }

    fn geometry_for(state: &X11State) -> DisplayGeometry {
        if let Ok(cookie) = state.conn.randr_get_monitors(state.root, true) {
            if let Ok(reply) = cookie.reply() {
                if !reply.monitors.is_empty() {
                    let m = reply
                        .monitors
                        .iter()
                        .find(|m| m.primary)
                        .unwrap_or(&reply.monitors[0]);
                    return DisplayGeometry {
                        x: m.x as i32,
                        y: m.y as i32,
                        width: m.width as u32,
                        height: m.height as u32,
                        scale: std::env::var("SKY_SCALE")
                            .ok()
                            .and_then(|s| s.parse::<f32>().ok())
                            .filter(|s| *s > 0.0)
                            .unwrap_or(1.0),
                        name: format!("x11-{}", m.outputs.first().copied().unwrap_or(0)),
                    };
                }
            }
        }
        let screen = &state.conn.setup().roots[state.screen];
        DisplayGeometry::new(
            0,
            0,
            screen.width_in_pixels as u32,
            screen.height_in_pixels as u32,
            1.0,
        )
    }

    fn pointer_and_geometry(state: &X11State) -> Result<((f32, f32), DisplayGeometry), SkyError> {
        let geo = Self::geometry_for(state);
        let reply = state
            .conn
            .query_pointer(state.root)
            .map_err(|e| SkyError::Backend(e.to_string()))?
            .reply()
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        let (nx, ny) = geo.logical_to_norm(reply.root_x as f64, reply.root_y as f64);
        Ok(((nx, ny), geo))
    }

    fn move_locked(state: &X11State, nx: f32, ny: f32) -> Result<(), SkyError> {
        validate_norm(nx, ny)?;
        Self::ensure_xtest(state)?;
        let geo = Self::geometry_for(state);
        let (gx, gy) = geo.norm_to_logical(nx.clamp(0.0, 1000.0), ny.clamp(0.0, 1000.0));
        let gx = gx.round().clamp(0.0, i16::MAX as f64) as i16;
        let gy = gy.round().clamp(0.0, i16::MAX as f64) as i16;
        // XWarpPointer works on COSMIC XWayland where XTest fake motion is
        // ignored by the server; buttons/keys still use XTest below.
        state
            .conn
            .warp_pointer(0u32, state.root, 0, 0, 0, 0, gx, gy)
            .map_err(|e| SkyError::Backend(format!("X11 warp pointer failed: {e}")))?;
        state
            .conn
            .sync()
            .map_err(|e| SkyError::Backend(format!("X11 sync after motion: {e}")))?;
        // Let the Wayland compositor observe the new pointer location before a
        // following synthetic button press is routed.
        std::thread::sleep(Duration::from_millis(30));
        Ok(())
    }

    fn button_locked(state: &X11State, button: u8) -> Result<(), SkyError> {
        Self::ensure_xtest(state)?;
        state
            .conn
            .xtest_fake_input(BUTTON_PRESS_EVENT, button, 0, state.root, 0, 0, 0)
            .map_err(|e| SkyError::Backend(format!("XTest button {button} press failed: {e}")))?;
        state
            .conn
            .xtest_fake_input(BUTTON_RELEASE_EVENT, button, 0, state.root, 0, 0, 0)
            .map_err(|e| SkyError::Backend(format!("XTest button {button} release failed: {e}")))?;
        state
            .conn
            .sync()
            .map_err(|e| SkyError::Backend(format!("X11 sync after button {button}: {e}")))?;
        Ok(())
    }
}

fn xtest_present(conn: &RustConnection) -> bool {
    conn.query_extension(b"XTEST")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.present)
        .unwrap_or(false)
}

pub(crate) fn validate_norm(nx: f32, ny: f32) -> Result<(), SkyError> {
    if nx.is_finite() && ny.is_finite() {
        Ok(())
    } else {
        Err(SkyError::Backend(format!(
            "non-finite normalized coordinate ({nx}, {ny})"
        )))
    }
}

pub(crate) fn keysym_for_key(key: &str) -> Result<u32, SkyError> {
    let named = match key {
        "space" => Some(0x20),
        "enter" => Some(KS_RETURN),
        "tab" => Some(KS_TAB),
        "escape" => Some(KS_ESCAPE),
        "backspace" => Some(KS_BACKSPACE),
        "delete" => Some(KS_DELETE),
        "home" => Some(KS_HOME),
        "end" => Some(KS_END),
        "left" => Some(KS_LEFT),
        "right" => Some(KS_RIGHT),
        "up" => Some(KS_UP),
        "down" => Some(KS_DOWN),
        "pageup" => Some(KS_PAGE_UP),
        "pagedown" => Some(KS_PAGE_DOWN),
        _ => None,
    };
    if let Some(ks) = named {
        return Ok(ks);
    }
    if let Some(num) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=12).contains(&num) {
            return Ok(0xffbe + num - 1);
        }
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii() => Ok(c as u32),
        _ => Err(SkyError::Backend(format!("unmapped key: {key}"))),
    }
}

pub(crate) fn modifier_keysym(m: &str) -> Result<u32, SkyError> {
    match m {
        "ctrl" | "primary" => Ok(KS_CONTROL_L),
        "shift" => Ok(KS_SHIFT_L),
        "alt" => Ok(KS_ALT_L),
        "meta" => Ok(KS_SUPER_L),
        other => Err(SkyError::Backend(format!("unknown modifier: {other}"))),
    }
}

fn keycodes_for_keysym(conn: &RustConnection, keysym: u32) -> Result<Vec<u8>, SkyError> {
    let setup = conn.setup();
    let min = setup.min_keycode;
    let max = setup.max_keycode;
    let count = max - min + 1;
    let mapping = conn
        .get_keyboard_mapping(min, count)
        .map_err(|e| SkyError::Backend(e.to_string()))?
        .reply()
        .map_err(|e| SkyError::Backend(e.to_string()))?;
    let per = mapping.keysyms_per_keycode.max(1) as usize;
    let mut out = Vec::new();
    for (i, row) in mapping.keysyms.chunks(per).enumerate() {
        if row.contains(&keysym) {
            out.push(min + i as u8);
        }
    }
    // Uppercase ASCII letters map to lowercase keysym with Shift; callers pass
    // lowercase already, but accept uppercase fallback.
    if out.is_empty() && keysym < 128 && (keysym as u8).is_ascii_uppercase() {
        return keycodes_for_keysym(conn, keysym + 32);
    }
    Ok(out)
}

fn keycode_for_keysym(conn: &RustConnection, keysym: u32) -> Result<u8, SkyError> {
    keycodes_for_keysym(conn, keysym)?
        .into_iter()
        .next()
        .ok_or_else(|| SkyError::Backend(format!("no keycode for keysym {keysym:#x}")))
}

/// Every keycode carrying Escape on this keyboard mapping (raw XInput2
/// monitor checks keycode, not keysym). Adapted from Freefall's Linux driver.
pub(crate) fn escape_keycodes(conn: &RustConnection) -> Result<Vec<u32>, SkyError> {
    Ok(keycodes_for_keysym(conn, KS_ESCAPE)?
        .into_iter()
        .map(u32::from)
        .collect())
}

/// Pure chord parser mirroring `sky_core::action::validate_chord`'s closed key
/// set and rejecting duplicate modifiers. Returns modifier keysyms plus key keysym.
pub(crate) fn parse_chord(chord: &str) -> Result<(Vec<u32>, u32), SkyError> {
    let trimmed = chord.trim();
    if trimmed.is_empty() {
        return Err(SkyError::Backend("invalid chord: empty".into()));
    }
    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(SkyError::Backend(format!("invalid chord: {chord}")));
    }
    let (key, mods) = parts
        .split_last()
        .ok_or_else(|| SkyError::Backend("invalid chord: empty".into()))?;
    if mods.len() > 4 {
        return Err(SkyError::Backend(format!(
            "invalid chord: too many modifiers ({chord})"
        )));
    }
    let mut mod_keysyms = Vec::with_capacity(mods.len());
    for m in mods {
        let lower = m.to_ascii_lowercase();
        let ks = modifier_keysym(&lower)?;
        if mod_keysyms.contains(&ks) {
            return Err(SkyError::Backend(format!(
                "invalid chord: duplicate modifier ({chord})"
            )));
        }
        mod_keysyms.push(ks);
    }
    let key = key.to_ascii_lowercase();
    if !chord_key_allowed(&key) {
        return Err(SkyError::Backend(format!("invalid chord key: {key}")));
    }
    let key_keysym = keysym_for_key(&key)?;
    Ok((mod_keysyms, key_keysym))
}

fn chord_key_allowed(key: &str) -> bool {
    let named = matches!(
        key,
        "space"
            | "enter"
            | "tab"
            | "escape"
            | "backspace"
            | "delete"
            | "home"
            | "end"
            | "left"
            | "right"
            | "up"
            | "down"
            | "pageup"
            | "pagedown"
    );
    let single = key.len() == 1
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ",./=[]-".contains(c));
    let function = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n));
    named || single || function
}

fn send_chord(state: &X11State, chord: &str) -> Result<(), SkyError> {
    LinuxDriver::ensure_xtest(state)?;
    let (mod_keysyms, key_keysym) = parse_chord(chord)?;
    let mut mod_codes = Vec::with_capacity(mod_keysyms.len());
    for ks in mod_keysyms {
        mod_codes.push(keycode_for_keysym(&state.conn, ks)?);
    }
    let code = keycode_for_keysym(&state.conn, key_keysym)?;
    for &m in &mod_codes {
        state
            .conn
            .xtest_fake_input(KEY_PRESS_EVENT, m, 0, state.root, 0, 0, 0)
            .map_err(|e| SkyError::Backend(format!("XTest modifier press failed: {e}")))?;
    }
    state
        .conn
        .xtest_fake_input(KEY_PRESS_EVENT, code, 0, state.root, 0, 0, 0)
        .map_err(|e| SkyError::Backend(format!("XTest key press failed: {e}")))?;
    state
        .conn
        .xtest_fake_input(KEY_RELEASE_EVENT, code, 0, state.root, 0, 0, 0)
        .map_err(|e| SkyError::Backend(format!("XTest key release failed: {e}")))?;
    for &m in mod_codes.iter().rev() {
        state
            .conn
            .xtest_fake_input(KEY_RELEASE_EVENT, m, 0, state.root, 0, 0, 0)
            .map_err(|e| SkyError::Backend(format!("XTest modifier release failed: {e}")))?;
    }
    state
        .conn
        .sync()
        .map_err(|e| SkyError::Backend(format!("X11 sync after chord: {e}")))?;
    Ok(())
}

impl PlatformDriver for LinuxDriver {
    fn name(&self) -> &'static str {
        "linux-x11"
    }

    fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
        let state = self.state.lock().unwrap();
        Ok(Self::geometry_for(&state))
    }

    fn capture_screen(&self) -> Result<Frame, SkyError> {
        let state = self.state.lock().unwrap();
        let geo = Self::geometry_for(&state);
        if geo.width == 0 || geo.height == 0 {
            return Err(SkyError::Backend(format!(
                "X11 capture failed: primary display on DISPLAY={} has zero size ({}x{})",
                state.display, geo.width, geo.height
            )));
        }
        Self::capture_region_locked(&state, geo.x, geo.y, geo.width, geo.height)
    }

    fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
        let state = self.state.lock().unwrap();
        Ok(Self::pointer_and_geometry(&state)?.0)
    }

    fn move_pointer(&self, nx: f32, ny: f32) -> Result<(), SkyError> {
        let state = self.state.lock().unwrap();
        Self::move_locked(&state, nx, ny)
    }

    fn click(&self, kind: ClickKind, at: Option<(f32, f32)>) -> Result<(), SkyError> {
        let state = self.state.lock().unwrap();
        Self::ensure_xtest(&state)?;
        if let Some((nx, ny)) = at {
            Self::move_locked(&state, nx, ny)?;
        }
        match kind {
            ClickKind::Left => Self::button_locked(&state, 1),
            ClickKind::Double => {
                Self::button_locked(&state, 1)?;
                std::thread::sleep(Duration::from_millis(40));
                Self::button_locked(&state, 1)
            }
            ClickKind::Right => Self::button_locked(&state, 3),
        }
    }

    fn scroll(&self, dy: i64) -> Result<(), SkyError> {
        if dy == 0 {
            return Ok(());
        }
        let state = self.state.lock().unwrap();
        Self::ensure_xtest(&state)?;
        let button = if dy > 0 { 5u8 } else { 4u8 };
        let notches = ((dy.abs() + 119) / 120).clamp(1, 25);
        for _ in 0..notches {
            Self::button_locked(&state, button)?;
        }
        Ok(())
    }

    fn press(&self, chord: &str) -> Result<(), SkyError> {
        let state = self.state.lock().unwrap();
        send_chord(&state, chord)
    }

    fn type_text(&self, text: &str) -> Result<(), SkyError> {
        if text.is_empty() {
            return Ok(());
        }
        use std::io::Write;
        let mut child = Command::new("xdotool")
            .args(["type", "--delay", "0", "--clearmodifiers", "--file", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                SkyError::Backend(format!(
                    "xdotool unavailable for X11 typing (install xdotool): {e}"
                ))
            })?;
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(e) = stdin.write_all(text.as_bytes()) {
                drop(stdin);
                let _ = child.kill();
                let _ = child.wait();
                return Err(SkyError::Backend(format!("xdotool stdin: {e}")));
            }
        }
        let out = child
            .wait_with_output()
            .map_err(|e| SkyError::Backend(format!("xdotool wait: {e}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(SkyError::Backend(format!(
                "xdotool type failed: {}",
                stderr.trim()
            )));
        }
        Ok(())
    }

    fn open_app(&self, app: &str) -> Result<(), SkyError> {
        launch_app(app)
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
        let x11_window = {
            let state = self.state.lock().unwrap();
            read_active_window(&state.conn, state.root)
        };
        if x11_window.is_some() {
            return Ok(x11_window);
        }
        // Wayland-native windows are invisible to EWMH/X11; fall back to the
        // AT-SPI focused application/window (bounded D-Bus walk).
        Ok(crate::atspi::active_window())
    }

    fn control_map(&self) -> Result<Option<ControlMap>, SkyError> {
        let display = match self.display_info() {
            Ok(display) => display,
            Err(_) => return Ok(None),
        };
        let active = self.active_window().ok().flatten();
        Ok(crate::atspi::read_control_map(&display, active.as_ref()))
    }

    fn permissions(&self) -> Permissions {
        let xtest = self.state.lock().map(|s| s.xtest).unwrap_or(false);
        // On Wayland/XWayland sessions root capture may fail and XTest input
        // may be dropped (COSMIC), so report Unknown rather than overclaiming.
        let wayland = std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
            || std::env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false);
        let (capture, input) = if wayland {
            (
                PermissionState::Unknown,
                if xtest {
                    PermissionState::Unknown
                } else {
                    PermissionState::Denied
                },
            )
        } else {
            (
                PermissionState::Granted,
                if xtest {
                    PermissionState::Granted
                } else {
                    PermissionState::Unknown
                },
            )
        };
        Permissions {
            screen_capture: capture,
            input_control: input,
            microphone: PermissionState::Unknown,
            accessibility: PermissionState::Unknown,
        }
    }
}

pub(crate) fn launch_app(app: &str) -> Result<(), SkyError> {
    let canonical =
        canonical_app(app).ok_or_else(|| SkyError::Backend(format!("unsupported app: {app}")))?;
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let candidates: Vec<(&str, Vec<String>)> = match canonical {
        "desktop" => vec![("xdg-open", vec![format!("{home}/Desktop")])],
        "downloads" => vec![("xdg-open", vec![format!("{home}/Downloads")])],
        "documents" => vec![("xdg-open", vec![format!("{home}/Documents")])],
        "pictures" => vec![("xdg-open", vec![format!("{home}/Pictures")])],
        "videos" => vec![("xdg-open", vec![format!("{home}/Videos")])],
        "calculator" => vec![
            ("gnome-calculator", vec![]),
            ("kcalc", vec![]),
            ("qalculate-gtk", vec![]),
            ("galculator", vec![]),
            ("mate-calc", vec![]),
        ],
        "browser" => vec![
            ("firefox", vec![]),
            ("chromium", vec![]),
            ("chromium-browser", vec![]),
            ("google-chrome", vec![]),
            ("brave-browser", vec![]),
            ("xdg-open", vec!["about:blank".into()]),
        ],
        "chrome" => vec![
            ("google-chrome", vec![]),
            ("chromium", vec![]),
            ("chromium-browser", vec![]),
        ],
        "files" => vec![
            ("cosmic-files", vec![]),
            ("nautilus", vec![]),
            ("dolphin", vec![]),
            ("thunar", vec![]),
            ("nemo", vec![]),
            ("pcmanfm", vec![]),
        ],
        "settings" => vec![
            ("cosmic-settings", vec![]),
            ("gnome-control-center", vec![]),
        ],
        "notes" | "textedit" | "notepad" => vec![
            ("cosmic-edit", vec![]),
            ("gnome-text-editor", vec![]),
            ("gedit", vec![]),
            ("mousepad", vec![]),
        ],
        "calendar" => vec![("cosmic-calendar", vec![]), ("gnome-calendar", vec![])],
        "mail" => vec![("thunderbird", vec![]), ("evolution", vec![])],
        "music" => vec![
            ("cosmic-player", vec![]),
            ("spotify", vec![]),
            ("rhythmbox", vec![]),
        ],
        "camera" => vec![("cosmic-camera", vec![]), ("cheese", vec![])],
        "spotify" => vec![("spotify", vec![])],
        "slack" => vec![("slack", vec![])],
        other => return Err(SkyError::Backend(format!("unsupported app: {other}"))),
    };
    let (program, args) = select_executable(&candidates)
        .ok_or_else(|| SkyError::Backend(format!("no launcher installed for {canonical}")))?;
    Command::new(&program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| SkyError::Backend(format!("launch {program}: {e}")))?;
    Ok(())
}

fn select_executable(candidates: &[(&str, Vec<String>)]) -> Option<(String, Vec<String>)> {
    for (program, args) in candidates {
        if find_in_path(program).is_some() {
            return Some(((*program).to_string(), args.clone()));
        }
    }
    None
}

pub fn find_in_path(program: &str) -> Option<std::path::PathBuf> {
    if program.contains('/') {
        let p = std::path::PathBuf::from(program);
        return if p.is_file() { Some(p) } else { None };
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = candidate.metadata() {
                if meta.permissions().mode() & 0o111 != 0 {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn atom(conn: &RustConnection, name: &str) -> Option<u32> {
    conn.intern_atom(false, name.as_bytes())
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
}

fn get_window_prop(conn: &RustConnection, window: Window, prop: &str) -> Option<Vec<u8>> {
    let a = atom(conn, prop)?;
    let reply = conn
        .get_property(false, window, a, 0u32, 0, 4096)
        .ok()?
        .reply()
        .ok()?;
    if reply.value.is_empty() {
        None
    } else {
        Some(reply.value)
    }
}

/// Decode `_NET_WM_NAME` / `WM_NAME` bytes into a trimmed UTF-8 string.
fn decode_window_text(bytes: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(bytes)
        .trim_matches('\0')
        .trim()
        .to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Decode a WM_CLASS property (`instance\0class\0`), preferring the class name.
fn parse_wm_class(bytes: &[u8]) -> Option<String> {
    let mut parts = bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).to_string());
    let class = parts.next_back()?;
    if class.is_empty() {
        None
    } else {
        Some(class)
    }
}

/// Decode the first 32-bit CARDINAL from `_NET_ACTIVE_WINDOW` property bytes.
fn decode_active_window_property(bytes: &[u8]) -> Option<u32> {
    let chunk = bytes.get(..4)?;
    let id = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    if id == 0 {
        None
    } else {
        Some(id)
    }
}

fn get_window_text(conn: &RustConnection, window: Window, prop: &str) -> Option<String> {
    decode_window_text(&get_window_prop(conn, window, prop)?)
}

fn read_active_window(conn: &RustConnection, root: Window) -> Option<WindowInfo> {
    let mut window = atom(conn, "_NET_ACTIVE_WINDOW")
        .and_then(|a| {
            conn.get_property(false, root, a, 0u32, 0, 1024)
                .ok()?
                .reply()
                .ok()
        })
        .and_then(|reply| decode_active_window_property(&reply.value))
        .unwrap_or(0);
    if window == 0 {
        if let Ok(cookie) = conn.get_input_focus() {
            if let Ok(reply) = cookie.reply() {
                window = reply.focus;
            }
        }
    }
    if window == 0 || window == root {
        return None;
    }
    let title = get_window_text(conn, window, "_NET_WM_NAME")
        .or_else(|| get_window_text(conn, window, "WM_NAME"))
        .unwrap_or_default();
    let app = get_window_prop(conn, window, "WM_CLASS")
        .and_then(|bytes| parse_wm_class(&bytes))
        .unwrap_or_else(|| title.clone());
    if title.is_empty() && app.is_empty() {
        return None;
    }
    let geom = conn.get_geometry(window).ok().and_then(|c| c.reply().ok());
    let translated = conn
        .translate_coordinates(window, root, 0, 0)
        .ok()
        .and_then(|c| c.reply().ok());
    let bounds = geom.map(|g| {
        let (x, y) = translated
            .map(|t| (t.dst_x as i32, t.dst_y as i32))
            .unwrap_or((g.x as i32, g.y as i32));
        crate::traits::RectPx {
            x,
            y,
            w: g.width as u32,
            h: g.height as u32,
        }
    });
    Some(WindowInfo { app, title, bounds })
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProbeReport {
    pub session_type: String,
    pub desktop: String,
    pub wayland_display: Option<String>,
    pub x_display: Option<String>,
    #[serde(default)]
    pub driver: String,
    pub x11_connected: bool,
    pub display: Option<DisplayGeometry>,
    pub xtest: bool,
    pub portals: Vec<String>,
    #[serde(default)]
    pub portal_versions: BTreeMap<String, u32>,
    #[serde(default)]
    pub portal_screenshot: bool,
    #[serde(default)]
    pub portal_screen_cast: bool,
    #[serde(default)]
    pub portal_remote_desktop: bool,
    #[serde(default)]
    pub portal_global_shortcuts: bool,
    #[serde(default)]
    pub portal_backend_available: bool,
    pub capture_capability: String,
    pub input_capability: String,
    #[serde(default)]
    pub control_map_capability: String,
    pub active_window: Option<WindowInfo>,
    #[serde(default)]
    pub atspi_available: bool,
    #[serde(default)]
    pub atspi_apps: usize,
    #[serde(default)]
    pub atspi_tree_reader: bool,
    pub tools: Vec<String>,
    pub permissions: Permissions,
    pub notes: Vec<String>,
}

/// Pure parser for `gdbus introspect` portal output: returns sorted portal
/// interface names (without `org.freedesktop.portal.`) and their `version`
/// properties when present.
pub fn parse_portal_introspection(out: &str) -> (Vec<String>, BTreeMap<String, u32>) {
    let mut names = Vec::new();
    let mut versions = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in out.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("interface ") {
            let iface = rest.trim_end_matches('{').trim();
            current = iface
                .strip_prefix("org.freedesktop.portal.")
                .filter(|p| !p.is_empty())
                .map(|p| p.to_string());
            if let Some(name) = &current {
                names.push(name.clone());
            }
            continue;
        }
        if let Some(cur) = &current {
            if let Some(v) = t
                .strip_prefix("readonly u version = ")
                .and_then(|s| s.trim_end_matches(';').trim().parse::<u32>().ok())
            {
                versions.entry(cur.clone()).or_insert(v);
            }
        }
    }
    names.sort();
    names.dedup();
    (names, versions)
}

/// Parse a gdbus single-string reply such as `('unix:path=...',)`.
pub fn parse_gdbus_single_string(out: &str) -> Option<String> {
    let t = out.trim().strip_prefix('(')?.strip_suffix(')')?.trim();
    let t = t.trim_end_matches(',').trim();
    let unquoted = t
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| t.strip_prefix('"').and_then(|s| s.strip_suffix('"')))?;
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}

/// Count entries in a gdbus `Accessible.GetChildren` reply (each child tuple
/// contains an accessible object path).
pub fn parse_gdbus_children_count(out: &str) -> usize {
    out.matches("'/org/a11y/atspi/accessible/").count()
}

/// Pure AT-SPI role → control-map allowlist mapping (re-exported for callers
/// and tests; implementation lives in `atspi`).
pub fn atspi_role_to_control_role(role: &str) -> Option<ControlRole> {
    crate::atspi::atspi_role_to_control_role(role)
}

/// Redact/sanitize active-window metadata before it is included in probe JSON.
fn sanitize_window_for_probe(window: WindowInfo) -> WindowInfo {
    let clean = |s: &str| -> String {
        let cleaned = clean_name(s);
        if cleaned.is_empty() && !s.trim().is_empty() {
            "(redacted)".to_string()
        } else {
            cleaned
        }
    };
    WindowInfo {
        app: clean(&window.app),
        title: clean(&window.title),
        bounds: window.bounds,
    }
}

fn run_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if !status.success() {
        return None;
    }
    Some(stdout)
}

/// Collect session/platform capabilities without logging pixels or secrets.
pub fn probe() -> ProbeReport {
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let wayland_display = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|s| !s.is_empty());
    let x_display = std::env::var("DISPLAY").ok().filter(|s| !s.is_empty());

    let (portals, portal_versions) = run_with_timeout(
        "gdbus",
        &[
            "introspect",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
        ],
        Duration::from_secs(3),
    )
    .map(|out| parse_portal_introspection(&out))
    .unwrap_or_default();

    let atspi_address = run_with_timeout(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.a11y.Bus",
            "--object-path",
            "/org/a11y/bus",
            "--method",
            "org.a11y.Bus.GetAddress",
        ],
        Duration::from_secs(2),
    )
    .and_then(|out| parse_gdbus_single_string(&out));
    let atspi_available = atspi_address.is_some();
    let mut atspi_apps = 0;
    if let Some(addr) = atspi_address.as_deref() {
        atspi_apps = run_with_timeout(
            "gdbus",
            &[
                "call",
                "--address",
                addr,
                "--dest",
                "org.a11y.atspi.Registry",
                "--object-path",
                "/org/a11y/atspi/accessible/root",
                "--method",
                "org.a11y.atspi.Accessible.GetChildren",
            ],
            Duration::from_secs(2),
        )
        .map(|out| parse_gdbus_children_count(&out))
        .unwrap_or(0);
    }

    let has_portal = |name: &str| portals.iter().any(|p| p == name);
    let portal_screenshot = has_portal("Screenshot");
    let portal_screen_cast = has_portal("ScreenCast");
    let portal_remote_desktop = has_portal("RemoteDesktop");
    let portal_global_shortcuts = has_portal("GlobalShortcuts");
    let control_map_capability = if atspi_available {
        "atspi-dbus (zbus tree reader; allowlisted roles, bounds/redaction/caps; focused app/window fallback)"
            .to_string()
    } else {
        "unavailable (AT-SPI bus not reachable)".to_string()
    };

    // Portal backend detection is version-query only: no screenshot/input
    // request is made, so the probe never triggers an interactive consent UI.
    let portal_detect =
        if crate::portal::is_wayland_session(&session_type, wayland_display.as_deref()) {
            Some(crate::portal::CosmicPortalDriver::detect())
        } else {
            None
        };
    let mut portal_driver = None;
    let mut portal_error: Option<String> = None;
    match portal_detect {
        Some(Ok(driver)) => portal_driver = Some(driver),
        Some(Err(err)) => portal_error = Some(err.to_string()),
        None => {}
    }
    let portal_caps = portal_driver.as_ref().map(|d| d.capabilities());
    let portal_screenshot =
        portal_screenshot || portal_caps.and_then(|c| c.screenshot_version).is_some();
    let portal_screen_cast =
        portal_screen_cast || portal_caps.and_then(|c| c.screencast_version).is_some();
    let portal_remote_desktop =
        portal_remote_desktop || portal_caps.and_then(|c| c.remote_desktop_version).is_some();
    let portal_backend_available = portal_driver.is_some();
    let atspi_tree_reader = atspi_available;

    let mut report = ProbeReport {
        session_type,
        desktop,
        wayland_display,
        x_display,
        driver: "unavailable".into(),
        x11_connected: false,
        display: None,
        xtest: false,
        portals,
        portal_versions,
        portal_screenshot,
        portal_screen_cast,
        portal_remote_desktop,
        portal_global_shortcuts,
        portal_backend_available,
        capture_capability: "unavailable".into(),
        input_capability: "unavailable".into(),
        control_map_capability,
        active_window: None,
        atspi_available,
        atspi_apps,
        atspi_tree_reader,
        tools: ["xdotool", "cosmic-screenshot", "wl-copy", "gdbus", "busctl"]
            .iter()
            .filter(|t| find_in_path(t).is_some())
            .map(|t| t.to_string())
            .collect(),
        permissions: Permissions::unknown(),
        notes: Vec::new(),
    };
    if let Some(caps) = portal_caps {
        if let Some(v) = caps.screenshot_version {
            report
                .portal_versions
                .entry("Screenshot".into())
                .or_insert(v);
        }
        if let Some(v) = caps.remote_desktop_version {
            report
                .portal_versions
                .entry("RemoteDesktop".into())
                .or_insert(v);
        }
        if let Some(v) = caps.screencast_version {
            report
                .portal_versions
                .entry("ScreenCast".into())
                .or_insert(v);
        }
    }

    match LinuxDriver::detect() {
        Ok(driver) => {
            report.x11_connected = true;
            if let Ok(geo) = driver.display_info() {
                report.display = Some(geo);
            }
            let state = driver.state.lock().unwrap();
            report.xtest = state.xtest;
            report.active_window =
                read_active_window(&state.conn, state.root).map(sanitize_window_for_probe);
            drop(state);
            if report.xtest {
                report.permissions.input_control = PermissionState::Granted;
            }
            report.permissions.screen_capture = PermissionState::Granted;
            report.notes.push(
                "X11/XWayland driver available (`linux-x11`): captures XWayland/rootless X11 content and injects input via XTest/xdotool (Wayland-native windows require the portal backend)."
                    .into(),
            );
        }
        Err(err) => {
            report.notes.push(format!("X11 backend unavailable: {err}"));
        }
    }

    if report.active_window.is_none() {
        report.active_window = crate::atspi::active_window().map(sanitize_window_for_probe);
    }

    if portal_driver.is_some() {
        report.driver = "linux-portal".into();
        report.capture_capability =
            "portal-screenshot (consent per capture; ScreenCast/PipeWire frames not implemented)"
                .into();
        report.input_capability =
            "portal-remote-desktop (consent per session; ScreenCast stream metadata for absolute pointer when available)"
                .into();
        // Portal permissions are granted through interactive consent dialogs;
        // do not report Granted before the session/permission exists.
        report.permissions.screen_capture = PermissionState::Unknown;
        report.permissions.input_control = PermissionState::Unknown;
        report.notes.push(
            "Portal backend selected (`linux-portal`): Screenshot portal capture + RemoteDesktop pointer/keyboard input; interactive consent is required per capture/session (timeout `SKY_PORTAL_CONSENT_TIMEOUT_SECS`, pending requests are closed on timeout). PipeWire ScreenCast frame streaming is not implemented (ScreenCast only supplies stream metadata for absolute pointer when available); restore tokens are cached in `${XDG_CACHE_HOME:-$HOME/.cache}/sky/portal-restore-token` (0600, atomic)."
                .into(),
        );
        if report.x11_connected {
            report.notes.push(
                "Set `SKY_PLATFORM_BACKEND=x11` to force the X11/XWayland driver; `linux-portal` uses X11/XWayland only for display geometry/active-window/pointer fallbacks when available."
                    .into(),
            );
        } else {
            report.notes.push(
                "No X11/XWayland fallback: portal display geometry is unavailable until a ScreenCast stream is negotiated; pointer position is the last injected portal position."
                    .into(),
            );
        }
    } else if report.x11_connected {
        report.driver = "linux-x11".into();
        if report.xtest {
            report.input_capability = "x11-xtest".into();
        } else {
            report.input_capability = "unavailable (XTest extension missing)".into();
            report.notes.push(format!(
                "X11 DISPLAY={} has no XTEST extension: input actions will fail with Unavailable.",
                report.x_display.as_deref().unwrap_or("")
            ));
        }
        report.capture_capability = "x11-capture".into();
        if let Some(reason) = portal_error {
            report.notes.push(format!(
                "Portal backend not selected ({reason}); using X11/XWayland fallback."
            ));
        }
    } else if let Some(reason) = portal_error {
        report
            .notes
            .push(format!("Portal backend unavailable: {reason}"));
    }

    let mut portal_caps_note = Vec::new();
    if let Some(v) = report.portal_versions.get("ScreenCast") {
        portal_caps_note.push(format!("ScreenCast v{v}"));
    } else if report.portal_screen_cast {
        portal_caps_note.push("ScreenCast".into());
    }
    if let Some(v) = report.portal_versions.get("RemoteDesktop") {
        portal_caps_note.push(format!("RemoteDesktop v{v}"));
    } else if report.portal_remote_desktop {
        portal_caps_note.push("RemoteDesktop".into());
    }
    if let Some(v) = report.portal_versions.get("Screenshot") {
        portal_caps_note.push(format!("Screenshot v{v}"));
    } else if report.portal_screenshot {
        portal_caps_note.push("Screenshot".into());
    }
    if !portal_caps_note.is_empty() {
        report.notes.push(format!(
            "Portal interfaces advertised: {}.",
            portal_caps_note.join(", ")
        ));
    } else {
        report
            .notes
            .push("No XDG desktop portal interfaces detected.".into());
    }
    if report.atspi_available {
        report.notes.push(format!(
            "AT-SPI bus reachable ({} top-level apps); zbus control-map tree reader active (bounded walk, role allowlist/redaction/caps); focused app/window detection is best-effort and returns None on timeout. Wayland-native GTK may report window-local extents; X11/XWayland GTK reports screen-global extents."
            , report.atspi_apps
        ));
    } else {
        report.notes.push(
            "AT-SPI bus not reachable; control map unavailable (screenshot-only fallback).".into(),
        );
    }
    if !report.portal_global_shortcuts {
        report.notes.push(
            "COSMIC portal has no GlobalShortcuts: bind `sky --toggle` to a custom COSMIC shortcut."
                .into(),
        );
    }
    // Drop the probe's portal driver (no session was opened; no consent dialog).
    drop(portal_driver);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{ControlSnapshot, RawControl};

    #[test]
    fn keysym_mapping_covers_grammar_keys() {
        assert_eq!(keysym_for_key("escape").unwrap(), KS_ESCAPE);
        assert_eq!(keysym_for_key("pagedown").unwrap(), KS_PAGE_DOWN);
        assert_eq!(keysym_for_key("f").unwrap(), 'f' as u32);
        assert_eq!(keysym_for_key("=").unwrap(), '=' as u32);
        assert_eq!(keysym_for_key("f1").unwrap(), 0xffbe);
        assert_eq!(keysym_for_key("f12").unwrap(), 0xffbe + 11);
        assert!(keysym_for_key("f13").is_err());
        assert!(keysym_for_key("f0").is_err());
        assert!(keysym_for_key("nope").is_err());
        assert!(keysym_for_key("ab").is_err());
        assert_eq!(keysym_for_key("space").unwrap(), 0x20);
        assert_eq!(keysym_for_key("down").unwrap(), KS_DOWN);
        for (name, ks) in [
            ("ctrl", KS_CONTROL_L),
            ("primary", KS_CONTROL_L),
            ("shift", KS_SHIFT_L),
            ("alt", KS_ALT_L),
            ("meta", KS_SUPER_L),
        ] {
            assert_eq!(modifier_keysym(name).unwrap(), ks);
        }
        assert!(modifier_keysym("hyper").is_err());
        assert!(modifier_keysym("super").is_err());
    }

    #[test]
    fn parse_chord_validates_grammar_and_normalizes() {
        let (mods, key) = parse_chord("ctrl+c").unwrap();
        assert_eq!(mods, vec![KS_CONTROL_L]);
        assert_eq!(key, 'c' as u32);

        let (mods, key) = parse_chord("  PRIMARY + Shift + Tab ").unwrap();
        assert_eq!(mods, vec![KS_CONTROL_L, KS_SHIFT_L]);
        assert_eq!(key, KS_TAB);

        let (mods, key) = parse_chord("Meta+Alt+Ctrl+Shift+F4").unwrap();
        assert_eq!(mods, vec![KS_SUPER_L, KS_ALT_L, KS_CONTROL_L, KS_SHIFT_L]);
        assert_eq!(key, 0xffbe + 3);

        let (mods, key) = parse_chord("ctrl + =").unwrap();
        assert_eq!(mods, vec![KS_CONTROL_L]);
        assert_eq!(key, '=' as u32);
        assert!(parse_chord("ctrl+space").is_ok());
        assert!(parse_chord("pagedown").is_ok());
        assert!(parse_chord("f12").is_ok());

        for bad in [
            "",
            "   ",
            "ctrl+",
            "+a",
            "ctrl++a",
            "hyper+a",
            "ctrl+ctrl+a",
            "ctrl+shift+alt+meta+primary+a",
            "ctrl+nope",
            "ctrl+é",
            "ctrl+F13",
            "ctrl+ab",
        ] {
            assert!(parse_chord(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn nonfinite_coordinates_are_rejected() {
        assert!(validate_norm(500.0, 500.0).is_ok());
        assert!(validate_norm(f32::NAN, 500.0).is_err());
        assert!(validate_norm(500.0, f32::INFINITY).is_err());
        assert!(validate_norm(f32::NEG_INFINITY, 1.0).is_err());
    }

    #[test]
    fn x11_property_helpers_are_pure() {
        assert_eq!(
            parse_wm_class(b"cosmic-edit\0Cosmic Edit\0"),
            Some("Cosmic Edit".into())
        );
        assert_eq!(parse_wm_class(b"single"), Some("single".into()));
        assert_eq!(parse_wm_class(b"\0\0"), None);
        assert_eq!(parse_wm_class(b""), None);

        assert_eq!(decode_window_text(b"\0 Hello \0\0"), Some("Hello".into()));
        assert_eq!(decode_window_text(b"\0 \0"), None);
        assert_eq!(
            decode_active_window_property(&1234u32.to_ne_bytes()),
            Some(1234)
        );
        assert_eq!(decode_active_window_property(&0u32.to_ne_bytes()), None);
        assert_eq!(decode_active_window_property(&[1, 2]), None);
    }

    #[test]
    fn portal_introspection_parser_extracts_interfaces_and_versions() {
        let sample = r#"
node /org/freedesktop/portal/desktop {
  interface org.freedesktop.DBus.Properties {
    methods:
      Get(in  s interface_name, out  v value);
  };
  interface org.freedesktop.portal.RemoteDesktop {
    methods:
      CreateSession(in  a{sv} options, out  o handle);
    properties:
      readonly u version = 2;
  };
  interface org.freedesktop.portal.ScreenCast {
    methods:
      CreateSession(in  a{sv} options, out  o handle);
    properties:
      readonly u version = 5;
  };
  interface org.freedesktop.portal.GlobalShortcuts {
    methods:
      CreateSession(in  a{sv} options, out  o handle);
  };
  interface org.freedesktop.portal.Screenshot {
    properties:
      readonly u version = 2;
  };
};
"#;
        let (names, versions) = parse_portal_introspection(sample);
        assert_eq!(
            names,
            vec![
                "GlobalShortcuts",
                "RemoteDesktop",
                "ScreenCast",
                "Screenshot"
            ]
        );
        assert_eq!(versions.get("RemoteDesktop"), Some(&2));
        assert_eq!(versions.get("ScreenCast"), Some(&5));
        assert_eq!(versions.get("Screenshot"), Some(&2));
        assert!(!versions.contains_key("GlobalShortcuts"));
        let (empty_names, empty_versions) = parse_portal_introspection("");
        assert!(empty_names.is_empty() && empty_versions.is_empty());
    }

    #[test]
    fn gdbus_atspi_reply_parsers_are_pure() {
        assert_eq!(
            parse_gdbus_single_string("('unix:path=/run/user/1000/at-spi/bus_1',)\n"),
            Some("unix:path=/run/user/1000/at-spi/bus_1".into())
        );
        assert_eq!(parse_gdbus_single_string("('',)"), None);
        assert_eq!(parse_gdbus_single_string("not a reply"), None);

        let children = "([(':1.3', objectpath '/org/a11y/atspi/accessible/root'), (':1.1', '/org/a11y/atspi/accessible/root'), (':1.2', '/org/a11y/atspi/accessible/root')],)";
        assert_eq!(parse_gdbus_children_count(children), 3);
        assert_eq!(parse_gdbus_children_count("([],)"), 0);
    }

    #[test]
    fn atspi_roles_map_to_allowlist_and_snapshot_redacts() {
        assert_eq!(
            atspi_role_to_control_role("push button"),
            Some(ControlRole::Button)
        );
        assert_eq!(
            atspi_role_to_control_role("Push Button"),
            Some(ControlRole::Button)
        );
        assert_eq!(atspi_role_to_control_role("link"), Some(ControlRole::Link));
        assert_eq!(
            atspi_role_to_control_role("page tab"),
            Some(ControlRole::Tab)
        );
        assert_eq!(
            atspi_role_to_control_role("radio button"),
            Some(ControlRole::Radio)
        );
        assert_eq!(
            atspi_role_to_control_role("check box"),
            Some(ControlRole::Checkbox)
        );
        assert_eq!(
            atspi_role_to_control_role("menu item"),
            Some(ControlRole::MenuItem)
        );
        assert_eq!(
            atspi_role_to_control_role("switch"),
            Some(ControlRole::Switch)
        );
        assert_eq!(
            atspi_role_to_control_role("toggle button"),
            Some(ControlRole::Switch)
        );
        assert_eq!(
            atspi_role_to_control_role("text"),
            Some(ControlRole::TextField)
        );
        assert_eq!(atspi_role_to_control_role("password text"), None);
        assert_eq!(atspi_role_to_control_role(""), None);

        let snapshot = ControlSnapshot {
            app: "Demo".into(),
            window: "Demo".into(),
            controls: vec![
                RawControl {
                    id: "r1".into(),
                    role: atspi_role_to_control_role("push button").unwrap(),
                    name: " Save ".into(),
                    x: 100.0,
                    y: 200.0,
                    width: 100.0,
                    height: 50.0,
                },
                RawControl {
                    id: "r2".into(),
                    role: ControlRole::Button,
                    name: "user@example.com".into(),
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 50.0,
                },
                RawControl {
                    id: "r3".into(),
                    role: ControlRole::Button,
                    name: "123456".into(),
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 50.0,
                },
            ],
        };
        let bounds = DisplayGeometry::new(0, 0, 1000, 1000, 1.0);
        let map = ControlMap::from_snapshot(&snapshot, &bounds);
        assert_eq!(map.controls.len(), 1);
        assert_eq!(map.controls[0].name, "Save");
        assert_eq!((map.controls[0].x, map.controls[0].y), (150.0, 225.0));
        let h = map.hints();
        assert!(h.contains("Save"));
        assert!(!h.contains("example.com"));
        assert!(!h.contains("123456"));
    }

    #[test]
    fn probe_window_sanitization_redacts_secret_like_titles() {
        let secret = WindowInfo {
            app: "Firefox".into(),
            title: "user@example.com".into(),
            bounds: None,
        };
        let sanitized = sanitize_window_for_probe(secret);
        assert_eq!(sanitized.app, "Firefox");
        assert_eq!(sanitized.title, "(redacted)");
        let token = WindowInfo {
            app: "Term".into(),
            title: "sk-abcdef123456".into(),
            bounds: None,
        };
        assert_eq!(sanitize_window_for_probe(token).title, "(redacted)");
        let normal = WindowInfo {
            app: "Files".into(),
            title: "Documents".into(),
            bounds: None,
        };
        assert_eq!(sanitize_window_for_probe(normal).title, "Documents");
    }

    #[test]
    fn finds_executables_in_path() {
        assert!(find_in_path("sh").is_some());
        assert!(find_in_path("definitely-not-a-real-binary-xyz").is_none());
    }

    #[test]
    fn detect_reflects_environment_without_capture_or_input() {
        match LinuxDriver::detect() {
            Ok(driver) => {
                assert_eq!(driver.name(), "linux-x11");
                assert!(!driver.display_name().is_empty());
                let geo = driver.display_info().unwrap();
                assert!(geo.width > 0 && geo.height > 0 && geo.scale > 0.0);
                assert!(matches!(
                    driver.permissions().screen_capture,
                    PermissionState::Granted | PermissionState::Unknown
                ));
                // Read-only queries only; never capture or inject input here.
                let _ = driver.active_window().unwrap();
                let _ = driver.active_window_bounds().unwrap();
                if let Some(map) = driver.control_map().unwrap() {
                    assert!(map.controls.len() <= crate::controls::MAX_SNAPSHOT_CONTROLS);
                    for control in &map.controls {
                        assert!(!control.name.contains('@'));
                        assert!(control.x >= 0.0 && control.x <= 1000.0);
                        assert!(control.y >= 0.0 && control.y <= 1000.0);
                    }
                }
            }
            Err(err) => {
                assert!(
                    matches!(err, SkyError::Unavailable(_)),
                    "unexpected detect error: {err}"
                );
                assert!(err.to_string().contains("DISPLAY") || err.to_string().contains("X11"));
            }
        }
    }

    #[test]
    fn probe_is_structured_and_never_contains_pixels() {
        let p = probe();
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("session_type"));
        assert!(json.contains("portal_versions"));
        assert!(json.contains("control_map_capability"));
        assert!(json.contains("portal_backend_available"));
        assert!(json.contains("atspi_tree_reader"));
        assert!(!json.contains("base64"));
        assert!(!json.contains("iVBOR"));
        assert!(p.tools.iter().any(|t| t == "xdotool") || p.tools.is_empty());
        if let Some(w) = &p.active_window {
            assert!(
                !w.title.contains('@'),
                "probe leaked email-like title: {w:?}"
            );
        }
    }

    #[test]
    #[ignore = "live X11 smoke; set SKY_LIVE=1 on a controlled desktop"]
    fn live_x11_capture_and_pointer_roundtrip() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        let driver = LinuxDriver::detect().expect("live smoke needs X11 DISPLAY");
        let geo = driver.display_info().unwrap();
        let frame = driver.capture_screen().expect("X11 capture");
        assert_eq!((frame.width, frame.height), (geo.width, geo.height));
        assert!(!frame.bytes.is_empty());

        let before = driver.pointer_position().unwrap();
        for (nx, ny) in [(500.0, 500.0), (123.0, 987.0), (999.0, 1.0)] {
            driver.move_pointer(nx, ny).unwrap();
            let (px, py) = driver.pointer_position().unwrap();
            let (tx, ty) = geo.norm_to_logical(nx, ny);
            let (ax, ay) = geo.norm_to_logical(px, py);
            let err = ((tx - ax).powi(2) + (ty - ay).powi(2)).sqrt();
            assert!(err <= 1.5, "pointer mapping error {err} px for ({nx},{ny})");
        }
        driver.move_pointer(before.0, before.1).unwrap();
    }
}
