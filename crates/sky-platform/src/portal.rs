//! COSMIC/Wayland XDG portal backend (`linux-portal`).
//!
//! Capture uses `org.freedesktop.portal.Screenshot` (one-shot, consent per
//! capture). Input uses `org.freedesktop.portal.RemoteDesktop` (consent per
//! session; combined with `ScreenCast.SelectSources` metadata when available so
//! absolute pointer coordinates have a stream id/size). PipeWire frame
//! streaming is intentionally NOT implemented here: frames still come from the
//! Screenshot portal, so there is no persistent ScreenCast stream yet. See
//! `STATE.md`/`docs/open-questions.md` (OQ-PLAT-1) and probe notes.
//!
//! Portal requests are issued on the session bus with explicit handle tokens;
//! Response signals are awaited with a bounded timeout and pending requests are
//! closed (`Request.Close`) on timeout so probe/agent work never hangs on an
//! interactive consent dialog. Sessions are closed on failure and on `Drop`.
//! Restore tokens returned by `Start` are cached at
//! `${XDG_CACHE_HOME:-$HOME/.cache}/sky/portal-restore-token` (0600, atomic,
//! symlink-safe) and passed back on the next session request; no permission is
//! reported as granted until a session exists.

use crate::geometry::DisplayGeometry;
use crate::linux::{self, LinuxDriver};
use crate::traits::{
    ClickKind, Frame, ImageFormat, PermissionState, Permissions, PlatformDriver, WindowInfo,
};
use sky_core::SkyError;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use zbus::message::Type as MessageType;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENSHOT_IFACE: &str = "org.freedesktop.portal.Screenshot";
const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";

const BUTTON_LEFT: i32 = 0x110;
const BUTTON_RIGHT: i32 = 0x111;
const AXIS_VERTICAL: u32 = 0;
const KEY_STATE_RELEASED: u32 = 0;
const KEY_STATE_PRESSED: u32 = 1;
const DEVICE_KEYBOARD: u32 = 1;
const DEVICE_POINTER: u32 = 2;
const MAX_SCREENSHOT_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_CONSENT_TIMEOUT_SECS: u64 = 30;
const PROBE_TIMEOUT_MS: u64 = 1500;
const RESTORE_TOKEN_FILE: &str = "portal-restore-token";
const MAX_RESTORE_TOKEN_LEN: usize = 4096;
const PERSIST_MODE_DO_NOT: u32 = 0;
const PERSIST_MODE_PERSISTENT: u32 = 2;
// Linux O_NOFOLLOW (x86_64/aarch64); used to avoid following a final symlink
// when reading/writing the restore-token cache file.
#[cfg(target_os = "linux")]
const O_NOFOLLOW: i32 = 0o400000;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Portal interface availability/version snapshot (no consent required).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PortalCapabilities {
    pub screenshot_version: Option<u32>,
    pub remote_desktop_version: Option<u32>,
    pub screencast_version: Option<u32>,
}

impl PortalCapabilities {
    pub fn usable(&self) -> bool {
        self.screenshot_version.is_some_and(|v| v >= 1)
            && self.remote_desktop_version.is_some_and(|v| v >= 1)
    }
}

/// Pure session check: the portal backend targets Wayland/COSMIC sessions.
pub fn is_wayland_session(session_type: &str, wayland_display: Option<&str>) -> bool {
    session_type.trim().eq_ignore_ascii_case("wayland")
        || wayland_display.is_some_and(|s| !s.trim().is_empty())
}

/// Pure portal selection check.
pub fn portal_usable(caps: &PortalCapabilities) -> bool {
    caps.usable()
}

/// Resolve the persistent portal restore-token cache path from env values:
/// `${XDG_CACHE_HOME:-$HOME/.cache}/sky/portal-restore-token`.
pub fn restore_token_path_from(cache_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let cache = cache_home
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|h| PathBuf::from(h).join(".cache"))
        })?;
    Some(cache.join("sky").join(RESTORE_TOKEN_FILE))
}

fn restore_token_path() -> Option<PathBuf> {
    restore_token_path_from(
        std::env::var("XDG_CACHE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

fn validate_restore_token(token: &str) -> Option<String> {
    let trimmed = token.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_RESTORE_TOKEN_LEN
        || !trimmed.chars().all(|c| c.is_ascii_graphic())
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let check_dir = |path: &Path| -> std::io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "portal token cache dir must be a real directory (not a symlink)",
            ));
        }
        Ok(())
    };
    match fs::symlink_metadata(dir) {
        Ok(_) => check_dir(dir)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut builder = fs::DirBuilder::new();
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => check_dir(dir)?,
                Err(e) => return Err(e),
            }
        }
        Err(err) => return Err(err),
    }
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    Ok(())
}

pub(crate) fn load_restore_token_from(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    if meta.len() > (MAX_RESTORE_TOKEN_LEN as u64) + 2 {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(O_NOFOLLOW);
    }
    let mut file = opts.open(path).ok()?;
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    validate_restore_token(&text)
}

pub(crate) fn save_restore_token_to(path: &Path, token: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let token = validate_restore_token(token).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid portal restore token",
        )
    })?;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "restore token path has no parent",
        )
    })?;
    ensure_private_dir(parent)?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(RESTORE_TOKEN_FILE);
    let n = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{n}", std::process::id()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        #[cfg(target_os = "linux")]
        opts.custom_flags(O_NOFOLLOW);
    }
    let mut file = opts.open(&tmp_path)?;
    let write_result = (|| -> std::io::Result<()> {
        file.write_all(token.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    // Best-effort directory sync for crash durability.
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn load_restore_token() -> Option<String> {
    restore_token_path().and_then(|path| load_restore_token_from(&path))
}

fn store_restore_token(token: &str) {
    if let Some(path) = restore_token_path() {
        let _ = save_restore_token_to(&path, token);
    }
}

/// Pure helper for the portal's request object path (`<sender>` is the unique
/// bus name with `:` stripped and `.` replaced by `_`).
pub fn portal_request_path(sender: &str, token: &str) -> Option<String> {
    if !valid_sender(sender) || !valid_token(token) {
        return None;
    }
    Some(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{token}"
    ))
}

/// Pure helper for the portal's session object path.
pub fn portal_session_path(sender: &str, token: &str) -> Option<String> {
    if !valid_sender(sender) || !valid_token(token) {
        return None;
    }
    Some(format!(
        "/org/freedesktop/portal/desktop/session/{sender}/{token}"
    ))
}

fn valid_sender(sender: &str) -> bool {
    !sender.is_empty()
        && sender
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn sender_component(conn: &Connection) -> Option<String> {
    let unique = conn.unique_name()?.as_str();
    let stripped = unique.trim_start_matches(':').replace('.', "_");
    valid_sender(&stripped).then_some(stripped)
}

fn fresh_token(prefix: &str) -> String {
    let n = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    format!("sky_{prefix}_{}_{n}", std::process::id())
}

/// Parse a portal screenshot `file://` URI into a local path, decoding `%XX`.
pub fn parse_screenshot_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.trim().strip_prefix("file://")?;
    let raw_path = if let Some(after) = rest.strip_prefix("localhost/") {
        format!("/{after}")
    } else if rest.starts_with('/') {
        rest.to_string()
    } else {
        return None;
    };
    let decoded = percent_decode(&raw_path)?;
    if !decoded.starts_with('/') || decoded.contains('\0') {
        return None;
    }
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)?;
            let lo = *bytes.get(i + 2)?;
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            out.push((hex(hi)? << 4) | hex(lo)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Detect supported image container bytes without decoding pixels.
pub fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        Some(ImageFormat::Jpeg)
    } else {
        None
    }
}

fn encode_frame_from_capture(bytes: Vec<u8>) -> Result<Frame, SkyError> {
    let format = detect_image_format(&bytes)
        .ok_or_else(|| SkyError::Backend("portal screenshot was not a PNG/JPEG image".into()))?;
    let image = image::load_from_memory(&bytes)
        .map_err(|e| SkyError::Backend(format!("portal screenshot decode failed: {e}")))?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err(SkyError::Backend(
            "portal screenshot had zero dimensions".into(),
        ));
    }
    Ok(Frame::from_encoded(width, height, format, bytes))
}

/// One keyboard stroke produced from text input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStroke {
    Keysym(u32),
    Shifted(u32),
}

/// Pure text → keysym plan. ASCII uppercase uses Shift + lowercase keysym;
/// non-ASCII characters use the X11 Unicode keysym encoding. Live Unicode/
/// Persian injection via the portal is unverified until consent can be granted.
pub fn text_keystrokes(text: &str) -> Vec<KeyStroke> {
    let enter = linux::keysym_for_key("enter").unwrap_or(0xff0d);
    let tab = linux::keysym_for_key("tab").unwrap_or(0xff09);
    let mut out = Vec::new();
    for ch in text.chars() {
        match ch {
            '\n' => out.push(KeyStroke::Keysym(enter)),
            '\t' => out.push(KeyStroke::Keysym(tab)),
            c if c.is_ascii_uppercase() => {
                out.push(KeyStroke::Shifted(c.to_ascii_lowercase() as u32))
            }
            c if c.is_ascii() && !c.is_ascii_control() => out.push(KeyStroke::Keysym(c as u32)),
            c if !c.is_control() => {
                let cp = c as u32;
                out.push(KeyStroke::Keysym(0x0100_0000 | cp));
            }
            _ => {}
        }
    }
    out
}

/// Pure scroll conversion: 120 units = one discrete notch, sign preserved.
pub fn scroll_steps(dy: i64) -> i32 {
    if dy == 0 {
        return 0;
    }
    let notches = ((dy.abs() + 119) / 120).clamp(1, 25) as i32;
    if dy > 0 {
        notches
    } else {
        -notches
    }
}

fn value_to_string(value: &OwnedValue) -> Option<String> {
    let owned = value.try_clone().ok()?;
    match Value::from(owned) {
        Value::Str(s) => Some(s.to_string()),
        Value::ObjectPath(p) => Some(p.as_str().to_string()),
        Value::Value(inner) => match *inner {
            Value::Str(s) => Some(s.to_string()),
            Value::ObjectPath(p) => Some(p.as_str().to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn value_to_u32(value: &OwnedValue) -> Option<u32> {
    u32::try_from(value.try_clone().ok()?).ok()
}

fn value_to_pair_i32(value: &OwnedValue) -> Option<(i32, i32)> {
    <(i32, i32)>::try_from(value.try_clone().ok()?).ok()
}

/// A stream returned by a combined RemoteDesktop/ScreenCast Start. We use only
/// its node id and logical geometry for absolute pointer injection; no
/// PipeWire frames are consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalStream {
    pub node_id: u32,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
}

fn parse_stream_props(node_id: u32, props: &HashMap<String, OwnedValue>) -> Option<PortalStream> {
    let (width, height) = props.get("size").and_then(value_to_pair_i32)?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let (x, y) = props
        .get("position")
        .and_then(value_to_pair_i32)
        .unwrap_or((0, 0));
    Some(PortalStream {
        node_id,
        width: width as u32,
        height: height as u32,
        x,
        y,
    })
}

fn parse_streams_value(value: &OwnedValue) -> Vec<(u32, HashMap<String, OwnedValue>)> {
    let Ok(clone) = value.try_clone() else {
        return Vec::new();
    };
    Vec::<(u32, HashMap<String, OwnedValue>)>::try_from(clone).unwrap_or_default()
}

fn parse_start_results(
    results: &HashMap<String, OwnedValue>,
) -> (u32, Option<PortalStream>, Option<String>) {
    let devices = results.get("devices").and_then(value_to_u32).unwrap_or(0);
    let stream = results
        .get("streams")
        .map(parse_streams_value)
        .and_then(|streams| {
            streams
                .into_iter()
                .find_map(|(node_id, props)| parse_stream_props(node_id, &props))
        });
    let restore_token = results.get("restore_token").and_then(value_to_string);
    (devices, stream, restore_token)
}

fn opt_map(
    entries: impl IntoIterator<Item = (&'static str, Value<'static>)>,
) -> HashMap<String, Value<'static>> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

fn consent_timeout() -> Duration {
    let secs = std::env::var("SKY_PORTAL_CONSENT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(|s| s.clamp(1, 120))
        .unwrap_or(DEFAULT_CONSENT_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

async fn interface_version(conn: &Connection, interface: &str) -> Option<u32> {
    let msg = conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(PROPERTIES_IFACE),
            "Get",
            &(interface, "version"),
        )
        .await
        .ok()?;
    let value: OwnedValue = msg.body().deserialize().ok()?;
    u32::try_from(value).ok()
}

fn portal_error(action: &str, err: impl std::fmt::Display) -> SkyError {
    SkyError::Backend(format!("portal {action}: {err}"))
}

async fn close_object(conn: &Connection, path: &str, interface: &str) {
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        conn.call_method(Some(PORTAL_DEST), path, Some(interface), "Close", &()),
    )
    .await;
}

async fn portal_request<F>(
    conn: &Connection,
    sender: &str,
    token: &str,
    timeout: Duration,
    action: &str,
    call: F,
) -> Result<HashMap<String, OwnedValue>, SkyError>
where
    F: std::future::Future<Output = Result<zbus::Message, zbus::Error>>,
{
    use futures_util::StreamExt;
    let request_path = portal_request_path(sender, token)
        .ok_or_else(|| SkyError::Backend("invalid portal request token/sender".into()))?;
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(REQUEST_IFACE)
        .map_err(|e| portal_error(action, e))?
        .member("Response")
        .map_err(|e| portal_error(action, e))?
        .path(request_path.as_str())
        .map_err(|e| portal_error(action, e))?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, conn, Some(4))
        .await
        .map_err(|e| portal_error(action, e))?;

    let call_timeout = timeout.min(Duration::from_secs(5));
    match tokio::time::timeout(call_timeout, call).await {
        Err(_) => {
            close_object(conn, &request_path, REQUEST_IFACE).await;
            return Err(SkyError::Unavailable(format!(
                "portal {action} method call timed out after {}ms",
                call_timeout.as_millis()
            )));
        }
        Ok(Err(err)) => return Err(portal_error(action, err)),
        Ok(Ok(_)) => {}
    }

    match tokio::time::timeout(timeout, signals.next()).await {
        Err(_) => {
            close_object(conn, &request_path, REQUEST_IFACE).await;
            Err(SkyError::Permission(format!(
                "portal {action} consent timed out after {}s; pending request was closed",
                timeout.as_secs()
            )))
        }
        Ok(None) => Err(SkyError::Unavailable(format!(
            "portal {action} connection closed before response"
        ))),
        Ok(Some(Err(err))) => Err(portal_error(action, err)),
        Ok(Some(Ok(msg))) => {
            let (code, results): (u32, HashMap<String, OwnedValue>) = msg
                .body()
                .deserialize()
                .map_err(|e| portal_error(action, e))?;
            match code {
                0 => Ok(results),
                1 => Err(SkyError::Permission(format!(
                    "portal {action} was cancelled/denied by the user"
                ))),
                2 => Err(SkyError::Backend(format!(
                    "portal {action} failed with response code {code}"
                ))),
                other => Err(SkyError::Backend(format!(
                    "portal {action} returned unknown response code {other}"
                ))),
            }
        }
    }
}

#[derive(Debug, Clone)]
struct RemoteSession {
    session_path: String,
    devices: u32,
    stream: Option<PortalStream>,
}

struct PortalInner {
    conn: Option<Connection>,
    session: Option<RemoteSession>,
    restore_token: Option<String>,
    tracked_pointer: (f32, f32),
}

/// Linux Wayland/COSMIC portal driver.
pub struct CosmicPortalDriver {
    // Keep inner (zbus connection/session) before runtime so the connection is
    // dropped while its reactor runtime is still alive.
    inner: Mutex<PortalInner>,
    runtime: tokio::runtime::Runtime,
    x11: Option<LinuxDriver>,
    capabilities: PortalCapabilities,
}

impl CosmicPortalDriver {
    /// Detect whether this session can use the portal backend. Requires a
    /// Wayland session plus reachable Screenshot + RemoteDesktop portals; does
    /// NOT request consent or show any dialog.
    pub fn detect() -> Result<Self, SkyError> {
        let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
        if !is_wayland_session(&session_type, wayland_display.as_deref()) {
            return Err(SkyError::Unavailable(
                "not a Wayland session; portal backend requires WAYLAND_DISPLAY/XDG_SESSION_TYPE=wayland".into(),
            ));
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| SkyError::Backend(format!("portal runtime: {e}")))?;
        let inner = runtime.block_on(async {
            let fut = async {
                let conn = Connection::session().await.ok()?;
                let screenshot = interface_version(&conn, SCREENSHOT_IFACE).await;
                let remote_desktop = interface_version(&conn, REMOTE_DESKTOP_IFACE).await;
                let screencast = interface_version(&conn, SCREENCAST_IFACE).await;
                Some((conn, screenshot, remote_desktop, screencast))
            };
            tokio::time::timeout(Duration::from_millis(PROBE_TIMEOUT_MS), fut)
                .await
                .ok()
                .flatten()
        });
        let Some((conn, screenshot, remote_desktop, screencast)) = inner else {
            return Err(SkyError::Unavailable(
                "session D-Bus/portal desktop service is not reachable".into(),
            ));
        };
        let capabilities = PortalCapabilities {
            screenshot_version: screenshot,
            remote_desktop_version: remote_desktop,
            screencast_version: screencast,
        };
        if !portal_usable(&capabilities) {
            return Err(SkyError::Unavailable(format!(
                "portals not usable (Screenshot v{:?}, RemoteDesktop v{:?})",
                capabilities.screenshot_version, capabilities.remote_desktop_version
            )));
        }
        let x11 = LinuxDriver::detect().ok();
        Ok(Self {
            inner: Mutex::new(PortalInner {
                conn: Some(conn),
                session: None,
                restore_token: load_restore_token(),
                tracked_pointer: (500.0, 500.0),
            }),
            runtime,
            x11,
            capabilities,
        })
    }

    pub fn capabilities(&self) -> PortalCapabilities {
        self.capabilities
    }

    fn ensure_connection(&self, inner: &mut PortalInner) -> Result<Connection, SkyError> {
        if let Some(conn) = &inner.conn {
            return Ok(conn.clone());
        }
        let conn = self
            .runtime
            .block_on(async {
                tokio::time::timeout(
                    Duration::from_millis(PROBE_TIMEOUT_MS),
                    Connection::session(),
                )
                .await
                .ok()?
                .ok()
            })
            .ok_or_else(|| SkyError::Unavailable("portal session D-Bus is not reachable".into()))?;
        inner.conn = Some(conn.clone());
        Ok(conn)
    }

    fn ensure_session(
        &self,
        inner: &mut PortalInner,
        conn: &Connection,
    ) -> Result<RemoteSession, SkyError> {
        if let Some(session) = &inner.session {
            return Ok(session.clone());
        }
        let restore = inner.restore_token.clone();
        let caps = self.capabilities;
        let timeout = consent_timeout();
        let started = self.runtime.block_on(async {
            match start_remote_session(
                conn,
                caps,
                timeout,
                restore.as_deref(),
                caps.screencast_version.is_some(),
            )
            .await
            {
                Ok(session) => Ok(session),
                Err(err) if matches!(err, SkyError::Permission(_)) => Err(err),
                Err(first) if caps.screencast_version.is_some() => {
                    // Combined ScreenCast metadata failed before/without consent;
                    // retry RemoteDesktop-only so relative pointer input still works.
                    start_remote_session(conn, caps, timeout, restore.as_deref(), false)
                        .await
                        .map_err(|second| {
                            SkyError::Backend(format!(
                                "{first}; RemoteDesktop-only retry failed: {second}"
                            ))
                        })
                }
                Err(err) => Err(err),
            }
        })?;
        if let Some(token) = started.1 {
            store_restore_token(&token);
            inner.restore_token = Some(token);
        }
        let session = started.0;
        inner.session = Some(session.clone());
        Ok(session)
    }

    fn session_path_object(session: &RemoteSession) -> Result<ObjectPath<'static>, SkyError> {
        ObjectPath::try_from(session.session_path.as_str())
            .map(|p| p.to_owned())
            .map_err(|e| SkyError::Backend(format!("invalid portal session path: {e}")))
    }

    fn marker_session_active(inner: &PortalInner) -> bool {
        inner.session.is_some()
    }
}

async fn close_session(conn: &Connection, session_path: &str) {
    close_object(conn, session_path, SESSION_IFACE).await;
}

async fn start_remote_session(
    conn: &Connection,
    caps: PortalCapabilities,
    timeout: Duration,
    restore_token: Option<&str>,
    use_screencast: bool,
) -> Result<(RemoteSession, Option<String>), SkyError> {
    let sender = sender_component(conn)
        .ok_or_else(|| SkyError::Backend("portal connection has no unique bus name".into()))?;

    let create_token = fresh_token("create");
    let session_token = fresh_token("session");
    let create_opts = opt_map([
        ("handle_token", Value::from(create_token.clone())),
        ("session_handle_token", Value::from(session_token.clone())),
    ]);
    let call = conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "CreateSession",
        &create_opts,
    );
    let create_results = portal_request(
        conn,
        &sender,
        &create_token,
        Duration::from_secs(10),
        "create remote desktop session",
        call,
    )
    .await?;
    let session_path = create_results
        .get("session_handle")
        .and_then(value_to_string)
        .or_else(|| portal_session_path(&sender, &session_token))
        .ok_or_else(|| SkyError::Backend("portal returned no session handle".into()))?;
    let session_obj = ObjectPath::try_from(session_path.as_str())
        .map(|p| p.to_owned())
        .map_err(|e| SkyError::Backend(format!("invalid portal session handle: {e}")))?;

    let persist_mode = if restore_token_path().is_some() {
        PERSIST_MODE_PERSISTENT
    } else {
        PERSIST_MODE_DO_NOT
    };
    // SelectDevices: keyboard + pointer.
    let select_token = fresh_token("devices");
    let mut select_opts = opt_map([
        ("handle_token", Value::from(select_token.clone())),
        ("types", Value::from(DEVICE_KEYBOARD | DEVICE_POINTER)),
        ("persist_mode", Value::from(persist_mode)),
    ]);
    if let Some(token) = restore_token {
        select_opts.insert("restore_token".into(), Value::from(token.to_string()));
    }
    let select_body = (session_obj.clone(), select_opts);
    let call = conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "SelectDevices",
        &select_body,
    );
    if let Err(err) = portal_request(
        conn,
        &sender,
        &select_token,
        Duration::from_secs(10),
        "select remote desktop devices",
        call,
    )
    .await
    {
        close_session(conn, &session_path).await;
        return Err(err);
    }

    // Optional ScreenCast.SelectSources on the same session: gives us a stream
    // id + logical size for absolute pointer motion. We do not open PipeWire.
    if use_screencast && caps.screencast_version.is_some() {
        let sources_token = fresh_token("sources");
        let mut source_opts = opt_map([
            ("handle_token", Value::from(sources_token.clone())),
            ("types", Value::from(1u32)), // Monitor
            ("multiple", Value::from(false)),
            ("cursor_mode", Value::from(1u32)), // Hidden
            ("persist_mode", Value::from(persist_mode)),
        ]);
        if let Some(token) = restore_token {
            source_opts.insert("restore_token".into(), Value::from(token.to_string()));
        }
        let source_body = (session_obj.clone(), source_opts);
        let call = conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(SCREENCAST_IFACE),
            "SelectSources",
            &source_body,
        );
        if let Err(err) = portal_request(
            conn,
            &sender,
            &sources_token,
            Duration::from_secs(10),
            "select screen cast source",
            call,
        )
        .await
        {
            close_session(conn, &session_path).await;
            return Err(err);
        }
    }

    let start_token = fresh_token("start");
    let start_opts = opt_map([("handle_token", Value::from(start_token.clone()))]);
    let start_body = (session_obj.clone(), "", start_opts);
    let call = conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "Start",
        &start_body,
    );
    let results = match portal_request(
        conn,
        &sender,
        &start_token,
        timeout,
        "remote desktop consent",
        call,
    )
    .await
    {
        Ok(results) => results,
        Err(err) => {
            close_session(conn, &session_path).await;
            return Err(err);
        }
    };
    let (devices, stream, new_restore) = parse_start_results(&results);
    if devices & (DEVICE_KEYBOARD | DEVICE_POINTER) == 0 {
        close_session(conn, &session_path).await;
        return Err(SkyError::Permission(
            "portal remote desktop consent granted no keyboard/pointer devices".into(),
        ));
    }
    Ok((
        RemoteSession {
            session_path: session_obj.as_str().to_string(),
            devices,
            stream,
        },
        new_restore,
    ))
}

async fn notify_keyboard_keysym(
    conn: &Connection,
    session: &RemoteSession,
    keysym: u32,
    pressed: bool,
) -> Result<(), SkyError> {
    let session_obj = CosmicPortalDriver::session_path_object(session)?;
    let keysym = i32::try_from(keysym)
        .map_err(|_| SkyError::Backend(format!("keysym out of range: {keysym:#x}")))?;
    let state = if pressed {
        KEY_STATE_PRESSED
    } else {
        KEY_STATE_RELEASED
    };
    let body = (
        session_obj,
        HashMap::<String, Value<'static>>::new(),
        keysym,
        state,
    );
    conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "NotifyKeyboardKeysym",
        &body,
    )
    .await
    .map_err(|e| portal_error("notify keyboard keysym", e))?;
    Ok(())
}

async fn notify_key_press_release(
    conn: &Connection,
    session: &RemoteSession,
    keysym: u32,
) -> Result<(), SkyError> {
    notify_keyboard_keysym(conn, session, keysym, true).await?;
    notify_keyboard_keysym(conn, session, keysym, false).await
}

async fn notify_pointer_button(
    conn: &Connection,
    session: &RemoteSession,
    button: i32,
    pressed: bool,
) -> Result<(), SkyError> {
    let session_obj = CosmicPortalDriver::session_path_object(session)?;
    let state = if pressed {
        KEY_STATE_PRESSED
    } else {
        KEY_STATE_RELEASED
    };
    let body = (
        session_obj,
        HashMap::<String, Value<'static>>::new(),
        button,
        state,
    );
    conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "NotifyPointerButton",
        &body,
    )
    .await
    .map_err(|e| portal_error("notify pointer button", e))?;
    Ok(())
}

async fn notify_click(
    conn: &Connection,
    session: &RemoteSession,
    button: i32,
) -> Result<(), SkyError> {
    notify_pointer_button(conn, session, button, true).await?;
    notify_pointer_button(conn, session, button, false).await
}

async fn notify_pointer_absolute(
    conn: &Connection,
    session: &RemoteSession,
    stream: PortalStream,
    nx: f32,
    ny: f32,
) -> Result<(), SkyError> {
    let session_obj = CosmicPortalDriver::session_path_object(session)?;
    let x = nx.clamp(0.0, 1000.0) as f64 / 1000.0 * stream.width as f64;
    let y = ny.clamp(0.0, 1000.0) as f64 / 1000.0 * stream.height as f64;
    let body = (
        session_obj,
        HashMap::<String, Value<'static>>::new(),
        stream.node_id,
        x,
        y,
    );
    conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "NotifyPointerMotionAbsolute",
        &body,
    )
    .await
    .map_err(|e| portal_error("notify pointer motion absolute", e))?;
    Ok(())
}

async fn notify_pointer_relative(
    conn: &Connection,
    session: &RemoteSession,
    dx: f64,
    dy: f64,
) -> Result<(), SkyError> {
    let session_obj = CosmicPortalDriver::session_path_object(session)?;
    let body = (
        session_obj,
        HashMap::<String, Value<'static>>::new(),
        dx,
        dy,
    );
    conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(REMOTE_DESKTOP_IFACE),
        "NotifyPointerMotion",
        &body,
    )
    .await
    .map_err(|e| portal_error("notify pointer motion", e))?;
    Ok(())
}

impl PlatformDriver for CosmicPortalDriver {
    fn name(&self) -> &'static str {
        "linux-portal"
    }

    fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
        if let Some(x11) = &self.x11 {
            if let Ok(geo) = x11.display_info() {
                return Ok(geo);
            }
        }
        let inner = self.inner.lock().unwrap();
        if let Some(stream) = inner.session.as_ref().and_then(|s| s.stream) {
            return Ok(DisplayGeometry {
                x: stream.x,
                y: stream.y,
                width: stream.width,
                height: stream.height,
                scale: 1.0,
                name: format!("portal-stream-{}", stream.node_id),
            });
        }
        Err(SkyError::Unavailable(
            "portal display geometry unavailable: no X11/XWayland fallback and no active portal stream"
                .into(),
        ))
    }

    fn capture_screen(&self) -> Result<Frame, SkyError> {
        let mut inner = self.inner.lock().unwrap();
        let conn = self.ensure_connection(&mut inner)?;
        drop(inner);
        let sender = sender_component(&conn)
            .ok_or_else(|| SkyError::Backend("portal connection has no unique bus name".into()))?;
        let token = fresh_token("shot");
        let opts = opt_map([
            ("handle_token", Value::from(token.clone())),
            ("interactive", Value::from(false)),
            ("modal", Value::from(false)),
        ]);
        let screenshot_body = ("", opts);
        let call = conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(SCREENSHOT_IFACE),
            "Screenshot",
            &screenshot_body,
        );
        let results = self.runtime.block_on(portal_request(
            &conn,
            &sender,
            &token,
            consent_timeout(),
            "screenshot",
            call,
        ))?;
        let uri = results
            .get("uri")
            .and_then(value_to_string)
            .ok_or_else(|| SkyError::Backend("portal screenshot response had no uri".into()))?;
        let path = parse_screenshot_uri(&uri)
            .ok_or_else(|| SkyError::Backend("portal screenshot returned a non-file URI".into()))?;
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| SkyError::Backend(format!("portal screenshot file metadata: {e}")))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(SkyError::Backend(
                "portal screenshot path is not a regular file".into(),
            ));
        }
        if meta.len() > MAX_SCREENSHOT_BYTES {
            return Err(SkyError::Backend(format!(
                "portal screenshot file is too large ({} bytes)",
                meta.len()
            )));
        }
        let bytes = read_capture_file(&path)?;
        // Sky capture is internal (model/overlay input); do not leave a new
        // screenshot file in the user's Pictures directory after reading it.
        let _ = fs::remove_file(&path);
        encode_frame_from_capture(bytes)
    }

    fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
        if let Some(x11) = &self.x11 {
            if let Ok(pos) = x11.pointer_position() {
                return Ok(pos);
            }
        }
        let inner = self.inner.lock().unwrap();
        if Self::marker_session_active(&inner) {
            // Portal RemoteDesktop has no pointer-position query; report the
            // last injected portal position (documented limitation).
            Ok(inner.tracked_pointer)
        } else {
            Err(SkyError::Unavailable(
                "portal RemoteDesktop cannot query the real pointer position without X11/XWayland fallback"
                    .into(),
            ))
        }
    }

    fn move_pointer(&self, nx: f32, ny: f32) -> Result<(), SkyError> {
        linux::validate_norm(nx, ny)?;
        let mut inner = self.inner.lock().unwrap();
        let conn = self.ensure_connection(&mut inner)?;
        let session = self.ensure_session(&mut inner, &conn)?;
        if session.devices & DEVICE_POINTER == 0 {
            return Err(SkyError::Permission(
                "portal remote desktop session has no pointer permission".into(),
            ));
        }
        let target = (nx.clamp(0.0, 1000.0), ny.clamp(0.0, 1000.0));
        if let Some(stream) = session.stream {
            self.runtime.block_on(notify_pointer_absolute(
                &conn, &session, stream, target.0, target.1,
            ))?;
        } else {
            let geo = self.display_info()?;
            let dx = (target.0 - inner.tracked_pointer.0) as f64 / 1000.0 * geo.width as f64;
            let dy = (target.1 - inner.tracked_pointer.1) as f64 / 1000.0 * geo.height as f64;
            self.runtime
                .block_on(notify_pointer_relative(&conn, &session, dx, dy))?;
        }
        inner.tracked_pointer = target;
        Ok(())
    }

    fn click(&self, kind: ClickKind, at: Option<(f32, f32)>) -> Result<(), SkyError> {
        if let Some((nx, ny)) = at {
            self.move_pointer(nx, ny)?;
        }
        let mut inner = self.inner.lock().unwrap();
        let conn = self.ensure_connection(&mut inner)?;
        let session = self.ensure_session(&mut inner, &conn)?;
        if session.devices & DEVICE_POINTER == 0 {
            return Err(SkyError::Permission(
                "portal remote desktop session has no pointer permission".into(),
            ));
        }
        match kind {
            ClickKind::Left => self
                .runtime
                .block_on(notify_click(&conn, &session, BUTTON_LEFT))?,
            ClickKind::Right => {
                self.runtime
                    .block_on(notify_click(&conn, &session, BUTTON_RIGHT))?
            }
            ClickKind::Double => {
                self.runtime
                    .block_on(notify_click(&conn, &session, BUTTON_LEFT))?;
                std::thread::sleep(Duration::from_millis(40));
                self.runtime
                    .block_on(notify_click(&conn, &session, BUTTON_LEFT))?;
            }
        }
        Ok(())
    }

    fn scroll(&self, dy: i64) -> Result<(), SkyError> {
        if dy == 0 {
            return Ok(());
        }
        let steps = scroll_steps(dy);
        let mut inner = self.inner.lock().unwrap();
        let conn = self.ensure_connection(&mut inner)?;
        let session = self.ensure_session(&mut inner, &conn)?;
        if session.devices & DEVICE_POINTER == 0 {
            return Err(SkyError::Permission(
                "portal remote desktop session has no pointer permission".into(),
            ));
        }
        let session_obj = Self::session_path_object(&session)?;
        let body = (
            session_obj,
            HashMap::<String, Value<'static>>::new(),
            AXIS_VERTICAL,
            steps,
        );
        self.runtime
            .block_on(async {
                conn.call_method(
                    Some(PORTAL_DEST),
                    PORTAL_PATH,
                    Some(REMOTE_DESKTOP_IFACE),
                    "NotifyPointerAxisDiscrete",
                    &body,
                )
                .await
                .map_err(|e| portal_error("notify pointer axis", e))
            })
            .map(|_| ())
    }

    fn press(&self, chord: &str) -> Result<(), SkyError> {
        let (mod_keysyms, key_keysym) = linux::parse_chord(chord)?;
        let mut inner = self.inner.lock().unwrap();
        let conn = self.ensure_connection(&mut inner)?;
        let session = self.ensure_session(&mut inner, &conn)?;
        if session.devices & DEVICE_KEYBOARD == 0 {
            return Err(SkyError::Permission(
                "portal remote desktop session has no keyboard permission".into(),
            ));
        }
        self.runtime.block_on(async {
            for ks in &mod_keysyms {
                notify_keyboard_keysym(&conn, &session, *ks, true).await?;
            }
            notify_key_press_release(&conn, &session, key_keysym).await?;
            for ks in mod_keysyms.iter().rev() {
                notify_keyboard_keysym(&conn, &session, *ks, false).await?;
            }
            Ok::<(), SkyError>(())
        })
    }

    fn type_text(&self, text: &str) -> Result<(), SkyError> {
        if text.is_empty() {
            return Ok(());
        }
        let strokes = text_keystrokes(text);
        let mut inner = self.inner.lock().unwrap();
        let conn = self.ensure_connection(&mut inner)?;
        let session = self.ensure_session(&mut inner, &conn)?;
        if session.devices & DEVICE_KEYBOARD == 0 {
            return Err(SkyError::Permission(
                "portal remote desktop session has no keyboard permission".into(),
            ));
        }
        let shift = linux::modifier_keysym("shift")?;
        self.runtime.block_on(async {
            for stroke in strokes {
                match stroke {
                    KeyStroke::Keysym(ks) => {
                        notify_key_press_release(&conn, &session, ks).await?;
                    }
                    KeyStroke::Shifted(ks) => {
                        notify_keyboard_keysym(&conn, &session, shift, true).await?;
                        notify_key_press_release(&conn, &session, ks).await?;
                        notify_keyboard_keysym(&conn, &session, shift, false).await?;
                    }
                }
            }
            Ok::<(), SkyError>(())
        })
    }

    fn open_app(&self, app: &str) -> Result<(), SkyError> {
        linux::launch_app(app)
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
        if let Some(x11) = &self.x11 {
            if let Ok(Some(window)) = x11.active_window() {
                return Ok(Some(window));
            }
        }
        Ok(crate::atspi::active_window())
    }

    fn control_map(&self) -> Result<Option<crate::controls::ControlMap>, SkyError> {
        let display = match self.display_info() {
            Ok(display) => display,
            Err(_) => return Ok(None),
        };
        let active = self.active_window().ok().flatten();
        Ok(crate::atspi::read_control_map(&display, active.as_ref()))
    }

    fn permissions(&self) -> Permissions {
        let input = self
            .inner
            .lock()
            .ok()
            .and_then(|inner| inner.session.as_ref().map(|s| s.devices))
            .is_some_and(|devices| devices & (DEVICE_KEYBOARD | DEVICE_POINTER) != 0);
        Permissions {
            screen_capture: PermissionState::Unknown,
            input_control: if input {
                PermissionState::Granted
            } else {
                PermissionState::Unknown
            },
            microphone: PermissionState::Unknown,
            accessibility: PermissionState::Unknown,
        }
    }
}

fn read_capture_file(path: &Path) -> Result<Vec<u8>, SkyError> {
    // Bound the read to the same cap checked from metadata (portal file is
    // small, but this keeps a swapped/replaced path from being unbounded).
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(O_NOFOLLOW);
    }
    let file = opts
        .open(path)
        .map_err(|e| SkyError::Backend(format!("portal screenshot file open failed: {e}")))?;
    let mut bytes = Vec::new();
    file.take(MAX_SCREENSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| SkyError::Backend(format!("portal screenshot file read failed: {e}")))?;
    if bytes.len() as u64 > MAX_SCREENSHOT_BYTES {
        return Err(SkyError::Backend(
            "portal screenshot file exceeded size cap".into(),
        ));
    }
    Ok(bytes)
}

impl Drop for CosmicPortalDriver {
    fn drop(&mut self) {
        let to_close = {
            let Ok(inner) = self.inner.lock() else {
                return;
            };
            match (&inner.conn, &inner.session) {
                (Some(conn), Some(session)) => Some((conn.clone(), session.session_path.clone())),
                _ => None,
            }
        };
        if let Some((conn, path)) = to_close {
            // Avoid panicking if dropped from inside another tokio runtime;
            // the portal also closes sessions when the D-Bus connection drops.
            if tokio::runtime::Handle::try_current().is_err() {
                self.runtime.block_on(async move {
                    let _ = tokio::time::timeout(Duration::from_millis(300), async move {
                        close_session(&conn, &path).await;
                    })
                    .await;
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_uri_parser_handles_file_uris_and_percent_encoding() {
        assert_eq!(
            parse_screenshot_uri("file:///tmp/Screenshot%20from%202026.png"),
            Some(PathBuf::from("/tmp/Screenshot from 2026.png"))
        );
        assert_eq!(
            parse_screenshot_uri("file://localhost/run/user/1000/a.png"),
            Some(PathBuf::from("/run/user/1000/a.png"))
        );
        assert_eq!(parse_screenshot_uri("file:///a%2"), None);
        assert_eq!(parse_screenshot_uri("file:///a%00b"), None);
        assert_eq!(parse_screenshot_uri("http://example.com/x.png"), None);
        assert_eq!(parse_screenshot_uri("file://relative.png"), None);
        assert_eq!(parse_screenshot_uri(""), None);
    }

    #[test]
    fn image_format_sniffing_is_pure() {
        assert_eq!(
            detect_image_format(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            detect_image_format(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(detect_image_format(b"not an image"), None);
        assert_eq!(detect_image_format(&[]), None);
    }

    #[test]
    fn request_and_session_paths_validate_sender_and_token() {
        assert_eq!(
            portal_request_path("1_42", "sky_shot_1").as_deref(),
            Some("/org/freedesktop/portal/desktop/request/1_42/sky_shot_1")
        );
        assert_eq!(
            portal_session_path("1_42", "sky_session_2").as_deref(),
            Some("/org/freedesktop/portal/desktop/session/1_42/sky_session_2")
        );
        assert_eq!(portal_request_path(":1.42", "x"), None);
        assert_eq!(portal_request_path("1_42", ""), None);
        assert_eq!(portal_request_path("1_42", "bad/token"), None);
        assert_eq!(portal_session_path("bad sender", "x"), None);
        assert_eq!(portal_session_path("1_42", "bad.token"), None);
    }

    #[test]
    fn text_and_scroll_mapping_is_pure() {
        let strokes = text_keystrokes("Hi!\n");
        assert_eq!(
            strokes,
            vec![
                KeyStroke::Shifted('h' as u32),
                KeyStroke::Keysym('i' as u32),
                KeyStroke::Keysym('!' as u32),
                KeyStroke::Keysym(0xff0d),
            ]
        );
        let fa = text_keystrokes("سلام");
        assert_eq!(fa.len(), 4);
        assert!(fa
            .iter()
            .all(|k| matches!(k, KeyStroke::Keysym(ks) if *ks >= 0x0100_0000)));
        assert!(text_keystrokes("\u{7}").is_empty());
        assert_eq!(scroll_steps(0), 0);
        assert_eq!(scroll_steps(1), 1);
        assert_eq!(scroll_steps(120), 1);
        assert_eq!(scroll_steps(240), 2);
        assert_eq!(scroll_steps(-500), -5);
        assert_eq!(scroll_steps(9000), 25);
        assert_eq!(scroll_steps(-9000), -25);
    }

    #[test]
    fn portal_selection_helpers_are_pure() {
        assert!(is_wayland_session("wayland", Some("wayland-1")));
        assert!(is_wayland_session("", Some("wayland-1")));
        assert!(!is_wayland_session("x11", Some("")));
        assert!(!is_wayland_session("x11", None));

        let usable = PortalCapabilities {
            screenshot_version: Some(2),
            remote_desktop_version: Some(2),
            screencast_version: Some(5),
        };
        assert!(portal_usable(&usable));
        let missing_sc = PortalCapabilities {
            screencast_version: None,
            ..usable
        };
        assert!(portal_usable(&missing_sc));
        let missing_rd = PortalCapabilities {
            remote_desktop_version: None,
            ..usable
        };
        assert!(!portal_usable(&missing_rd));
        let v0 = PortalCapabilities {
            screenshot_version: Some(0),
            ..usable
        };
        assert!(!portal_usable(&v0));
        assert!(!PortalCapabilities::default().usable());
    }

    #[test]
    fn stream_result_parsing_extracts_geometry() {
        let mut props = HashMap::new();
        props.insert(
            "size".into(),
            Value::from((2560i32, 1440i32)).try_into_owned().unwrap(),
        );
        props.insert(
            "position".into(),
            Value::from((0i32, 0i32)).try_into_owned().unwrap(),
        );
        let stream = parse_stream_props(42, &props).unwrap();
        assert_eq!(
            stream,
            PortalStream {
                node_id: 42,
                width: 2560,
                height: 1440,
                x: 0,
                y: 0,
            }
        );
        props.insert(
            "size".into(),
            Value::from((0i32, 100i32)).try_into_owned().unwrap(),
        );
        assert!(parse_stream_props(42, &props).is_none());

        let mut results = HashMap::new();
        results.insert(
            "devices".into(),
            Value::from(3u32).try_into_owned().unwrap(),
        );
        results.insert(
            "restore_token".into(),
            Value::from("abc123".to_string()).try_into_owned().unwrap(),
        );
        let (devices, stream, restore) = parse_start_results(&results);
        assert_eq!(devices, 3);
        assert!(stream.is_none());
        assert_eq!(restore.as_deref(), Some("abc123"));
    }

    #[test]
    fn fresh_tokens_are_dbused_valid_and_unique() {
        let a = fresh_token("shot");
        let b = fresh_token("shot");
        assert_ne!(a, b);
        assert!(valid_token(&a));
        assert!(portal_request_path("1_1", &a).is_some());
    }

    #[test]
    fn portal_dbus_body_signatures_match_spec() {
        use zbus::zvariant::{ObjectPath, Type};
        type Opts = HashMap<String, Value<'static>>;
        assert_eq!(Opts::SIGNATURE.to_string(), "a{sv}");
        assert_eq!(<(&str, Opts)>::SIGNATURE.to_string(), "(sa{sv})");
        assert_eq!(
            <(ObjectPath<'static>, Opts)>::SIGNATURE.to_string(),
            "(oa{sv})"
        );
        assert_eq!(
            <(ObjectPath<'static>, &str, Opts)>::SIGNATURE.to_string(),
            "(osa{sv})"
        );
        assert_eq!(
            <(ObjectPath<'static>, Opts, i32, u32)>::SIGNATURE.to_string(),
            "(oa{sv}iu)"
        );
        assert_eq!(
            <(ObjectPath<'static>, Opts, u32, f64, f64)>::SIGNATURE.to_string(),
            "(oa{sv}udd)"
        );
        assert_eq!(
            <(ObjectPath<'static>, Opts, f64, f64)>::SIGNATURE.to_string(),
            "(oa{sv}dd)"
        );
        assert_eq!(
            <(ObjectPath<'static>, Opts, u32, i32)>::SIGNATURE.to_string(),
            "(oa{sv}ui)"
        );
        // Sanity check that the path type is the expected object path signature.
        assert_eq!(ObjectPath::SIGNATURE.to_string(), "o");
    }

    #[test]
    fn restore_token_path_resolution_is_pure() {
        assert_eq!(
            restore_token_path_from(Some("/tmp/cache"), Some("/home/user")),
            Some(PathBuf::from("/tmp/cache/sky/portal-restore-token"))
        );
        assert_eq!(
            restore_token_path_from(Some("  "), Some("/home/user")),
            Some(PathBuf::from("/home/user/.cache/sky/portal-restore-token"))
        );
        assert_eq!(
            restore_token_path_from(None, Some("/home/user")),
            Some(PathBuf::from("/home/user/.cache/sky/portal-restore-token"))
        );
        assert_eq!(restore_token_path_from(None, None), None);
        assert_eq!(restore_token_path_from(Some(""), Some("")), None);
    }

    #[test]
    fn restore_token_validation_is_pure() {
        assert_eq!(
            validate_restore_token("  token-123_ABC  "),
            Some("token-123_ABC".into())
        );
        assert_eq!(validate_restore_token(""), None);
        assert_eq!(validate_restore_token("   "), None);
        assert_eq!(validate_restore_token("bad\ntoken"), None);
        assert_eq!(validate_restore_token("bad token"), None);
        assert_eq!(validate_restore_token("bad\0token"), None);
        let too_long = "a".repeat(MAX_RESTORE_TOKEN_LEN + 1);
        assert_eq!(validate_restore_token(&too_long), None);
        let max_len = "a".repeat(MAX_RESTORE_TOKEN_LEN);
        assert_eq!(
            validate_restore_token(&max_len).map(|s| s.len()),
            Some(MAX_RESTORE_TOKEN_LEN)
        );
    }

    #[test]
    fn restore_token_roundtrip_is_atomic_and_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("cache")
            .join("sky")
            .join(RESTORE_TOKEN_FILE);
        save_restore_token_to(&path, "first-token").unwrap();
        assert_eq!(
            load_restore_token_from(&path).as_deref(),
            Some("first-token")
        );
        let file_meta = fs::symlink_metadata(&path).unwrap();
        assert!(file_meta.file_type().is_file());
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);
        let dir_meta = fs::symlink_metadata(path.parent().unwrap()).unwrap();
        assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);
        // Overwrite atomically and ensure no temp files remain.
        save_restore_token_to(&path, "second-token").unwrap();
        assert_eq!(
            load_restore_token_from(&path).as_deref(),
            Some("second-token")
        );
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec![RESTORE_TOKEN_FILE.to_string()]);
        // Oversized files are rejected.
        fs::write(&path, "x".repeat(MAX_RESTORE_TOKEN_LEN + 10)).unwrap();
        assert_eq!(load_restore_token_from(&path), None);
        // Invalid token write returns an error and leaves no temp file.
        assert!(save_restore_token_to(&path, "bad\ntoken").is_err());
    }

    #[test]
    fn restore_token_handles_symlinks_safely() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "do-not-touch").unwrap();
        let path = dir.path().join("sky").join(RESTORE_TOKEN_FILE);
        ensure_private_dir(path.parent().unwrap()).unwrap();
        symlink(&victim, &path).unwrap();
        // Reading a symlink is rejected and does not expose victim content.
        assert_eq!(load_restore_token_from(&path), None);
        // Saving atomically replaces the symlink itself, not the victim.
        save_restore_token_to(&path, "safe-token").unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "do-not-touch");
        assert_eq!(
            load_restore_token_from(&path).as_deref(),
            Some("safe-token")
        );
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file() && !meta.file_type().is_symlink());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        // A symlinked cache directory is rejected for both save and load.
        let dir2 = tempfile::tempdir().unwrap();
        let target_dir = dir2.path().join("real-target");
        fs::create_dir(&target_dir).unwrap();
        symlink(&target_dir, dir2.path().join("sky")).unwrap();
        let bad_path = dir2.path().join("sky").join(RESTORE_TOKEN_FILE);
        assert!(save_restore_token_to(&bad_path, "nope").is_err());
        assert!(!target_dir.join(RESTORE_TOKEN_FILE).exists());
        assert_eq!(load_restore_token_from(&bad_path), None);
    }

    #[test]
    #[ignore = "live portal CreateSession handshake (no consent dialog); set SKY_LIVE=1"]
    fn live_portal_create_session_handshake_without_consent() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let conn = Connection::session().await.expect("session bus");
            let sender = sender_component(&conn).expect("unique name");
            let create_token = fresh_token("livetest");
            let session_token = fresh_token("livesession");
            let opts = opt_map([
                ("handle_token", Value::from(create_token.clone())),
                ("session_handle_token", Value::from(session_token.clone())),
            ]);
            let call = conn.call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTE_DESKTOP_IFACE),
                "CreateSession",
                &opts,
            );
            let results = portal_request(
                &conn,
                &sender,
                &create_token,
                Duration::from_secs(5),
                "live create session",
                call,
            )
            .await
            .expect("CreateSession response");
            let session_path = results
                .get("session_handle")
                .and_then(value_to_string)
                .or_else(|| portal_session_path(&sender, &session_token))
                .expect("session handle");
            assert!(ObjectPath::try_from(session_path.as_str()).is_ok());
            close_session(&conn, &session_path).await;
        });
    }

    #[test]
    #[ignore = "live portal Screenshot attempt (bounded timeout; may show consent); set SKY_LIVE=1"]
    fn live_portal_screenshot_attempt() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        let driver = match CosmicPortalDriver::detect() {
            Ok(driver) => driver,
            Err(err) => {
                eprintln!("portal screenshot skipped: backend unavailable: {err}");
                return;
            }
        };
        assert_eq!(driver.name(), "linux-portal");
        let started = std::time::Instant::now();
        match driver.capture_screen() {
            Ok(frame) => {
                // Verify dimensions/format metadata only; never print pixels.
                assert!(frame.width > 0 && frame.height > 0);
                assert!(matches!(frame.format, ImageFormat::Png | ImageFormat::Jpeg));
                assert_eq!(detect_image_format(&frame.bytes), Some(frame.format));
                assert!(!frame.bytes.is_empty());
                assert!(frame.bytes.len() as u64 <= MAX_SCREENSHOT_BYTES);
                assert_eq!(frame.hash_hex().len(), 64);
                eprintln!(
                    "portal screenshot ok: {}x{} {:?} bytes={} elapsed_ms={}",
                    frame.width,
                    frame.height,
                    frame.format,
                    frame.bytes.len(),
                    started.elapsed().as_millis()
                );
            }
            Err(SkyError::Permission(msg)) => {
                eprintln!(
                    "portal screenshot blocked on consent/timeout: {msg}; elapsed_ms={}",
                    started.elapsed().as_millis()
                );
            }
            Err(SkyError::Unavailable(msg)) => {
                eprintln!(
                    "portal screenshot unavailable: {msg}; elapsed_ms={}",
                    started.elapsed().as_millis()
                );
            }
            Err(err) => panic!("portal screenshot unexpected error: {err}"),
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "portal screenshot attempt exceeded bound: {:?}",
            started.elapsed()
        );
    }

    #[test]
    #[ignore = "live portal RemoteDesktop consent/input smoke; requires SKY_LIVE=1 and SKY_PORTAL_LIVE_CONSENT=1"]
    fn live_portal_remote_desktop_pointer_smoke() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        if std::env::var("SKY_PORTAL_LIVE_CONSENT").ok().as_deref() != Some("1") {
            eprintln!(
                "portal RemoteDesktop pointer smoke skipped: set SKY_PORTAL_LIVE_CONSENT=1 to opt in to the interactive consent dialog"
            );
            return;
        }
        let driver = match CosmicPortalDriver::detect() {
            Ok(driver) => driver,
            Err(err) => {
                eprintln!("portal RemoteDesktop smoke skipped: backend unavailable: {err}");
                return;
            }
        };
        let before = driver.pointer_position().ok();
        // Safe relative move only: no click/type/scroll/press into user windows.
        match driver.move_pointer(500.0, 500.0) {
            Ok(()) => {
                let after = driver.pointer_position().ok();
                if let Some(before) = before {
                    let _ = driver.move_pointer(before.0, before.1);
                }
                eprintln!("portal RemoteDesktop pointer move ok; pointer_after={after:?}");
            }
            Err(SkyError::Permission(msg)) => {
                eprintln!("portal RemoteDesktop blocked on consent: {msg}");
            }
            Err(err) => eprintln!("portal RemoteDesktop pointer move failed: {err}"),
        }
    }
}
