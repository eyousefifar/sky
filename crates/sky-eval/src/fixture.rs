//! Eval-only fixture app lifecycle + guarded X11 driver for live task runs.
//!
//! The Python GTK3 fixture (`eval/fixture_app/fixture_app.py`) is launched
//! per-task with a unique window title and JSON state file. The guard wrapper
//! around `sky_platform::linux::LinuxDriver` refuses capture/input unless the
//! active window is the fixture itself, so live eval runs never touch private
//! windows. `open`, `record`, and `copy_region` are disabled outright.

use serde_json::Value;
use sky_core::SkyError;
use sky_platform::WindowInfo;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Match every key/value in an expected JSON object against the observed state;
/// actual state may carry extra fields (pid/ready/etc.). Arrays match exactly.
pub fn json_subset_matches(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(exp), Value::Object(act)) => exp.iter().all(|(key, value)| {
            act.get(key)
                .is_some_and(|av| json_subset_matches(value, av))
        }),
        (Value::Array(exp), Value::Array(act)) => {
            exp.len() == act.len()
                && exp
                    .iter()
                    .zip(act.iter())
                    .all(|(e, a)| json_subset_matches(e, a))
        }
        _ => expected == actual,
    }
}

#[allow(dead_code)]
pub fn active_window_is_fixture(active: Option<&WindowInfo>, expected_title: &str) -> bool {
    active.is_some_and(|w| w.title.trim() == expected_title.trim())
}

pub fn read_state_file(path: &Path) -> Result<Value, SkyError> {
    let text = std::fs::read_to_string(path)?;
    serde_json::from_str(&text)
        .map_err(|e| SkyError::Backend(format!("fixture state {}: {e}", path.display())))
}

fn unique_state_path() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "sky-eval-fixture-{}-{nonce}.json",
        std::process::id()
    ))
}

pub struct FixtureApp {
    child: Option<Child>,
    state_path: PathBuf,
    title: String,
}

impl FixtureApp {
    pub fn launch(
        root: &Path,
        python: &str,
        script_rel: &str,
        title: &str,
    ) -> Result<Self, SkyError> {
        let display = std::env::var("DISPLAY").unwrap_or_default();
        if display.trim().is_empty() {
            return Err(SkyError::Config(
                "live fixture tasks require an X11/XWayland DISPLAY (e.g. DISPLAY=:1)".into(),
            ));
        }
        let script = root.join(script_rel);
        if !script.is_file() {
            return Err(SkyError::Config(format!(
                "fixture app script not found: {}",
                script.display()
            )));
        }
        let state_path = unique_state_path();
        let _ = std::fs::remove_file(&state_path);
        let child = Command::new(python)
            .arg(&script)
            .arg("--state")
            .arg(&state_path)
            .arg("--title")
            .arg(title)
            // Force the GTK window onto X11/XWayland so the Linux X11 driver
            // can see it deterministically. COSMIC XWayland does not deliver
            // XTest fake input; the guarded driver sends window-targeted
            // XSendEvent events, which GTK3 only consumes when core device
            // events are enabled (default XI2 ignores those synthetic events).
            .env("GDK_BACKEND", "x11")
            .env("GDK_CORE_DEVICE_EVENTS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| SkyError::Unavailable(format!("launch fixture app with {python}: {e}")))?;
        Ok(Self {
            child: Some(child),
            state_path,
            title: title.to_string(),
        })
    }

    pub fn read_state(&self) -> Result<Value, SkyError> {
        read_state_file(&self.state_path)
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub fn wait_ready(&mut self, timeout: Duration) -> Result<Value, SkyError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(child) = self.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(SkyError::Unavailable(format!(
                        "fixture app exited before ready ({status})"
                    )));
                }
            }
            if let Ok(state) = self.read_state() {
                if state.get("ready").and_then(Value::as_bool) == Some(true) {
                    return Ok(state);
                }
            }
            if Instant::now() >= deadline {
                return Err(SkyError::Unavailable(format!(
                    "fixture app did not become ready within {} ms",
                    timeout.as_millis()
                )));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Wait until the fixture state satisfies `expected` (object-subset match)
    /// or return the last observed state at timeout so scoring can report it.
    pub fn wait_state_matches(
        &self,
        expected: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value, SkyError> {
        let deadline = Instant::now() + timeout;
        let mut last: Option<Value> = None;
        loop {
            match self.read_state() {
                Ok(state) => {
                    if let Some(exp) = expected {
                        if json_subset_matches(exp, &state) {
                            return Ok(state);
                        }
                    } else {
                        return Ok(state);
                    }
                    last = Some(state);
                }
                Err(err) => {
                    if Instant::now() >= deadline {
                        return match last {
                            Some(state) => Ok(state),
                            None => Err(err),
                        };
                    }
                }
            }
            if Instant::now() >= deadline {
                return last.ok_or_else(|| {
                    SkyError::Backend("fixture state unavailable at timeout".into())
                });
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Raise the fixture window via xdotool and verify the exact titled window
    /// is mapped. Avoids `XSetInputFocus`/`windowfocus`: on COSMIC XWayland
    /// GTK's focus-in handling can drop the entry's internal widget focus, and
    /// the guard already targets the exact fixture window id for all input.
    pub fn activate(&self) -> Result<(), SkyError> {
        let mut last_note = String::new();
        for _ in 0..60 {
            let search = Command::new("xdotool")
                .args(["search", "--onlyvisible", "--name", &self.title])
                .output();
            if let Ok(out) = search {
                if out.status.success() {
                    let mut matched = None;
                    for id in String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                    {
                        let name = Command::new("xdotool")
                            .args(["getwindowname", id])
                            .stderr(Stdio::null())
                            .output();
                        if let Ok(name) = name {
                            if name.status.success()
                                && String::from_utf8_lossy(&name.stdout).trim() == self.title.trim()
                            {
                                matched = Some(id.to_string());
                                break;
                            }
                        }
                    }
                    if let Some(id) = matched {
                        let _ = Command::new("xdotool")
                            .args(["windowraise", &id])
                            .stderr(Stdio::null())
                            .status();
                        // Best-effort compositor activation; never wait for EWMH
                        // active-window properties (COSMIC leaves them 0).
                        let _ = Command::new("xdotool")
                            .args(["windowactivate", &id])
                            .stderr(Stdio::null())
                            .status();
                        return Ok(());
                    } else {
                        last_note = "exact fixture title not mapped yet".into();
                    }
                } else {
                    last_note = String::from_utf8_lossy(&out.stderr).trim().to_string();
                }
            } else {
                return Err(SkyError::Unavailable(
                    "xdotool is required to activate the fixture window".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(SkyError::Unavailable(format!(
            "could not activate fixture window '{}': {last_note}",
            self.title
        )))
    }

    pub fn terminate(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .status();
            let deadline = Instant::now() + Duration::from_millis(800);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    _ if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&self.state_path);
    }
}

impl Drop for FixtureApp {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(target_os = "linux")]
fn xdotool_chord(chord: &str) -> Result<String, SkyError> {
    sky_core::action::validate_chord(chord)
        .map_err(|e| SkyError::Backend(format!("invalid chord: {e}")))?;
    let parts: Vec<&str> = chord.split('+').map(str::trim).collect();
    let (key, mods) = parts
        .split_last()
        .ok_or_else(|| SkyError::Backend("invalid chord: empty".into()))?;
    let mut out: Vec<String> = Vec::with_capacity(mods.len() + 1);
    for m in mods {
        let lower = m.to_ascii_lowercase();
        let mapped = match lower.as_str() {
            "ctrl" | "primary" => "ctrl",
            "shift" => "shift",
            "alt" => "alt",
            "meta" => "super",
            other => return Err(SkyError::Backend(format!("unknown modifier: {other}"))),
        };
        out.push(mapped.to_string());
    }
    let lower = key.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "space" => "space".to_string(),
        "enter" => "Return".into(),
        "tab" => "Tab".into(),
        "escape" => "Escape".into(),
        "backspace" => "BackSpace".into(),
        "delete" => "Delete".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "pageup" => "Prior".into(),
        "pagedown" => "Next".into(),
        "," => "comma".into(),
        "." => "period".into(),
        "/" => "slash".into(),
        "=" => "equal".into(),
        "[" => "bracketleft".into(),
        "]" => "bracketright".into(),
        "-" => "minus".into(),
        other => {
            if let Some(num) = other.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                if (1..=12).contains(&num) {
                    format!("F{num}")
                } else {
                    return Err(SkyError::Backend(format!("invalid function key: {other}")));
                }
            } else {
                other.to_string()
            }
        }
    };
    out.push(mapped);
    Ok(out.join("+"))
}

#[cfg(target_os = "linux")]
mod guarded {
    use super::{read_state_file, xdotool_chord};
    use serde_json::Value;
    use sky_core::SkyError;
    use sky_platform::linux::LinuxDriver;
    use sky_platform::{
        ClickKind, Control, ControlMap, ControlRole, DisplayGeometry, Frame, NormRect, Permissions,
        PlatformDriver, RectPx, WindowInfo,
    };
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Wraps the real Linux X11 driver; every capture/input verifies the active
    /// window is our fixture title first. `open`, `record`, and `copy_region`
    /// are refused in eval runs.
    pub struct GuardedDriver {
        inner: LinuxDriver,
        expected_title: String,
        state_path: PathBuf,
        captures: AtomicUsize,
    }

    impl GuardedDriver {
        pub fn new(
            inner: LinuxDriver,
            expected_title: impl Into<String>,
            state_path: impl Into<PathBuf>,
        ) -> Self {
            Self {
                inner,
                expected_title: expected_title.into(),
                state_path: state_path.into(),
                captures: AtomicUsize::new(0),
            }
        }

        fn fixture_window_id(&self) -> Result<u32, SkyError> {
            let search = Command::new("xdotool")
                .args(["search", "--onlyvisible", "--name", &self.expected_title])
                .output()
                .map_err(|e| SkyError::Unavailable(format!("xdotool search failed: {e}")))?;
            if !search.status.success() {
                return Err(SkyError::Permission(format!(
                    "fixture window '{}' is not mapped",
                    self.expected_title
                )));
            }
            let expected = self.expected_title.trim();
            for line in String::from_utf8_lossy(&search.stdout).lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let id = line
                    .parse::<u32>()
                    .map_err(|e| SkyError::Permission(format!("fixture window id: {e}")))?;
                let name = Command::new("xdotool")
                    .args(["getwindowname", line])
                    .output()
                    .map_err(|e| {
                        SkyError::Unavailable(format!("xdotool getwindowname failed: {e}"))
                    })?;
                if name.status.success() && String::from_utf8_lossy(&name.stdout).trim() == expected
                {
                    return Ok(id);
                }
            }
            Err(SkyError::Permission(
                "fixture window id missing or exact title mismatch".into(),
            ))
        }

        fn xdotool_window_click(
            &self,
            id: u32,
            button: u8,
            repeat: u32,
            delay_ms: u32,
        ) -> Result<(), SkyError> {
            let id_s = id.to_string();
            let repeat_s = repeat.max(1).to_string();
            let delay_s = delay_ms.to_string();
            let button_s = button.to_string();
            let out = Command::new("xdotool")
                .args([
                    "click", "--window", &id_s, "--repeat", &repeat_s, "--delay", &delay_s,
                    &button_s,
                ])
                .output()
                .map_err(|e| SkyError::Unavailable(format!("xdotool click --window: {e}")))?;
            if !out.status.success() {
                return Err(SkyError::Backend(format!(
                    "xdotool click --window {id} failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(())
        }

        fn xdotool_window_key(&self, id: u32, chord: &str) -> Result<(), SkyError> {
            let mapped = xdotool_chord(chord)?;
            let id_s = id.to_string();
            let out = Command::new("xdotool")
                .args(["key", "--window", &id_s, "--delay", "20", &mapped])
                .output()
                .map_err(|e| SkyError::Unavailable(format!("xdotool key --window: {e}")))?;
            if !out.status.success() {
                return Err(SkyError::Backend(format!(
                    "xdotool key --window {id} failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(())
        }

        fn xdotool_window_type(&self, id: u32, text: &str) -> Result<(), SkyError> {
            let id_s = id.to_string();
            let mut child = Command::new("xdotool")
                .args(["type", "--window", &id_s, "--delay", "0", "--file", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| SkyError::Unavailable(format!("xdotool type --window: {e}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                if let Err(e) = stdin.write_all(text.as_bytes()) {
                    drop(stdin);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SkyError::Backend(format!("xdotool type stdin: {e}")));
                }
            }
            let out = child
                .wait_with_output()
                .map_err(|e| SkyError::Backend(format!("xdotool type wait: {e}")))?;
            if !out.status.success() {
                return Err(SkyError::Backend(format!(
                    "xdotool type --window {id} failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(())
        }

        fn active_fixture_bounds(&self) -> Result<RectPx, SkyError> {
            let id = self.fixture_window_id()?;
            let bounds = self.inner.window_bounds_px(id)?;
            if bounds.w == 0 || bounds.h == 0 {
                return Err(SkyError::Permission(
                    "fixture window has zero bounds".into(),
                ));
            }
            Ok(bounds)
        }

        pub fn assert_active(&self) -> Result<(), SkyError> {
            let id = self.fixture_window_id()?;
            let _ = Command::new("xdotool")
                .args(["windowraise", &id.to_string()])
                .stderr(Stdio::null())
                .status();
            self.active_fixture_bounds().map(|_| ())
        }

        fn ensure_norm_inside_fixture(&self, nx: f32, ny: f32) -> Result<(), SkyError> {
            let bounds = self.active_fixture_bounds()?;
            if nx.is_finite()
                && ny.is_finite()
                && (0.0..=1000.0).contains(&nx)
                && (0.0..=1000.0).contains(&ny)
            {
                Ok(())
            } else {
                Err(SkyError::Permission(format!(
                    "refusing input outside fixture window bounds ({}x{} at {},{}): norm ({nx}, {ny})",
                    bounds.w, bounds.h, bounds.x, bounds.y
                )))
            }
        }

        fn fixture_geometry(&self) -> Result<DisplayGeometry, SkyError> {
            let bounds = self.active_fixture_bounds()?;
            Ok(DisplayGeometry {
                x: bounds.x,
                y: bounds.y,
                width: bounds.w,
                height: bounds.h,
                scale: 1.0,
                name: "fixture-window".into(),
            })
        }

        fn pointer_window(&self) -> Result<u32, SkyError> {
            let out = std::process::Command::new("xdotool")
                .args(["getmouselocation", "--shell"])
                .output()
                .map_err(|e| SkyError::Unavailable(format!("xdotool getmouselocation: {e}")))?;
            if !out.status.success() {
                return Err(SkyError::Unavailable(
                    "xdotool getmouselocation failed".into(),
                ));
            }
            let text = String::from_utf8_lossy(&out.stdout);
            text.lines()
                .find_map(|line| line.strip_prefix("WINDOW="))
                .and_then(|v| v.trim().parse::<u32>().ok())
                .ok_or_else(|| SkyError::Unavailable("xdotool pointer window missing".into()))
        }

        fn ensure_pointer_inside_fixture(&self) -> Result<u32, SkyError> {
            let (px, py) = self.inner.pointer_position_px()?;
            let id = self.fixture_window_id()?;
            let bounds = self.inner.window_bounds_px(id)?;
            let inside = px >= bounds.x
                && px <= bounds.x + bounds.w as i32
                && py >= bounds.y
                && py <= bounds.y + bounds.h as i32;
            if !inside {
                return Err(SkyError::Permission(format!(
                    "refusing fixture eval action: pointer at ({px},{py}) is outside fixture window bounds ({}x{} at {},{})",
                    bounds.w, bounds.h, bounds.x, bounds.y
                )));
            }
            let under = self.pointer_window()?;
            if under != id {
                return Err(SkyError::Permission(format!(
                    "refusing fixture eval action: window {under} is under the pointer, expected fixture {id}"
                )));
            }
            Ok(id)
        }

        /// Place the pointer at the fixture window center before a task so a
        /// scroll action cannot land on any other window.
        pub fn park_pointer_in_fixture(&self) -> Result<(), SkyError> {
            self.move_pointer(500.0, 500.0)
        }

        pub fn captures(&self) -> usize {
            self.captures.load(Ordering::SeqCst)
        }
    }

    impl PlatformDriver for GuardedDriver {
        fn name(&self) -> &'static str {
            "linux-x11-fixture-guarded"
        }

        fn display_info(&self) -> Result<DisplayGeometry, SkyError> {
            self.fixture_geometry()
        }

        fn capture_screen(&self) -> Result<Frame, SkyError> {
            let id = self.fixture_window_id()?;
            let bounds = self.inner.window_bounds_px(id)?;
            // Capture the fixture window drawable itself: COSMIC XWayland
            // rejects root GetImage with BadMatch, but window drawables work.
            let frame = self.inner.capture_window_px(id, bounds.w, bounds.h)?;
            self.captures.fetch_add(1, Ordering::SeqCst);
            Ok(frame)
        }

        fn pointer_position(&self) -> Result<(f32, f32), SkyError> {
            let (px, py) = self.inner.pointer_position_px()?;
            let bounds = self.active_fixture_bounds()?;
            let nx = ((px - bounds.x) as f32 / bounds.w.max(1) as f32 * 1000.0).clamp(0.0, 1000.0);
            let ny = ((py - bounds.y) as f32 / bounds.h.max(1) as f32 * 1000.0).clamp(0.0, 1000.0);
            Ok((nx, ny))
        }

        fn move_pointer(&self, nx: f32, ny: f32) -> Result<(), SkyError> {
            self.ensure_norm_inside_fixture(nx, ny)?;
            let bounds = self.active_fixture_bounds()?;
            let tx = (bounds.x as f64 + nx as f64 / 1000.0 * bounds.w as f64).round() as i32;
            let ty = (bounds.y as f64 + ny as f64 / 1000.0 * bounds.h as f64).round() as i32;
            self.inner.move_pointer_px(tx, ty)
        }

        fn click(&self, kind: ClickKind, at: Option<(f32, f32)>) -> Result<(), SkyError> {
            let id = match at {
                Some((nx, ny)) => {
                    self.move_pointer(nx, ny)?;
                    self.ensure_pointer_inside_fixture()?
                }
                None => self.ensure_pointer_inside_fixture()?,
            };
            if std::env::var("SKY_EVAL_DEBUG_INPUT").ok().as_deref() == Some("1") {
                let pos = self.inner.pointer_position_px();
                let win = self.pointer_window();
                eprintln!(
                    "[input click] at={at:?} pos={pos:?} win={win:?} target={id} method=window-send-event"
                );
            }
            // COSMIC XWayland drops XTest fake buttons, and GTK3's default
            // XI2 path ignores core XSendEvent synthetic events. The fixture
            // launches with GDK_CORE_DEVICE_EVENTS=1, so window-targeted
            // SendEvent clicks/keys/scroll reach only the exact fixture window.
            let (button, repeat, delay_ms) = match kind {
                ClickKind::Left => (1u8, 1u32, 0u32),
                ClickKind::Right => (3u8, 1u32, 0u32),
                ClickKind::Double => (1u8, 2u32, 40u32),
            };
            self.xdotool_window_click(id, button, repeat, delay_ms)
        }

        fn scroll(&self, dy: i64) -> Result<(), SkyError> {
            if dy == 0 {
                return Ok(());
            }
            let id = self.ensure_pointer_inside_fixture()?;
            let button = if dy > 0 { 5u8 } else { 4u8 };
            let notches = ((dy.abs() + 119) / 120).clamp(1, 25) as u32;
            self.xdotool_window_click(id, button, notches, 15)
        }

        fn press(&self, chord: &str) -> Result<(), SkyError> {
            let id = self.fixture_window_id()?;
            self.active_fixture_bounds()?;
            self.xdotool_window_key(id, chord)
        }

        fn type_text(&self, text: &str) -> Result<(), SkyError> {
            if text.is_empty() {
                return Ok(());
            }
            let id = self.fixture_window_id()?;
            self.active_fixture_bounds()?;
            self.xdotool_window_type(id, text)
        }

        fn open_app(&self, _app: &str) -> Result<(), SkyError> {
            Err(SkyError::Permission(
                "open is disabled in fixture task evaluation".into(),
            ))
        }

        fn active_window(&self) -> Result<Option<WindowInfo>, SkyError> {
            self.inner.active_window()
        }

        fn control_map(&self) -> Result<Option<ControlMap>, SkyError> {
            // Simulated accessibility map from the controlled fixture state
            // (never reads AT-SPI trees of other applications). Labels/centers
            // match the fixture's normalized window-local coordinates.
            let state = read_state_file(&self.state_path).ok();
            let Some(targets) = state
                .as_ref()
                .and_then(|s| s.get("targets"))
                .and_then(Value::as_object)
            else {
                return Ok(None);
            };
            let mut controls = Vec::new();
            for (key, role, name, id) in [
                ("entry", ControlRole::TextField, "Note text field", "entry"),
                ("add_note", ControlRole::Button, "Add Note", "add_note"),
                (
                    "reminders",
                    ControlRole::Checkbox,
                    "Enable Reminders",
                    "reminders",
                ),
            ] {
                let Some(arr) = targets.get(key).and_then(Value::as_array) else {
                    continue;
                };
                let (Some(x), Some(y)) = (
                    arr.first().and_then(Value::as_f64),
                    arr.get(1).and_then(Value::as_f64),
                ) else {
                    continue;
                };
                let x = x as f32;
                let y = y as f32;
                controls.push(Control {
                    id: id.into(),
                    role,
                    name: name.into(),
                    left: (x - 10.0).clamp(0.0, 990.0),
                    top: (y - 10.0).clamp(0.0, 990.0),
                    w: 20.0,
                    h: 20.0,
                    x: x.clamp(0.0, 1000.0),
                    y: y.clamp(0.0, 1000.0),
                });
            }
            if controls.is_empty() {
                return Ok(None);
            }
            Ok(Some(ControlMap {
                app: "sky-eval-fixture".into(),
                window: self.expected_title.clone(),
                controls,
            }))
        }

        fn permissions(&self) -> Permissions {
            self.inner.permissions()
        }

        fn record_screen(&self, _seconds: u8) -> Result<(), SkyError> {
            Err(SkyError::Permission(
                "record is disabled in fixture task evaluation".into(),
            ))
        }

        fn copy_image(&self, _region: NormRect) -> Result<(), SkyError> {
            Err(SkyError::Permission(
                "copy_region is disabled in fixture task evaluation".into(),
            ))
        }
    }
}

#[cfg(target_os = "linux")]
pub use guarded::GuardedDriver;

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn expected_state_uses_object_subset_matching() {
        let actual = serde_json::json!({
            "ready": true,
            "pid": 123,
            "typed_text": "hello",
            "add_note_clicks": 1,
            "notes": ["hello"],
            "reminders": false,
            "scrolled": false,
            "window_title": "Sky Eval Fixture"
        });
        assert!(json_subset_matches(
            &serde_json::json!({"typed_text": "hello", "notes": ["hello"]}),
            &actual
        ));
        assert!(!json_subset_matches(
            &serde_json::json!({"notes": ["hello", "extra"]}),
            &actual
        ));
        assert!(!json_subset_matches(
            &serde_json::json!({"reminders": true}),
            &actual
        ));
        assert!(!json_subset_matches(
            &serde_json::json!({"missing": 1}),
            &actual
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xdotool_chord_maps_closed_grammar() {
        assert_eq!(xdotool_chord("ctrl+c").unwrap(), "ctrl+c");
        assert_eq!(
            xdotool_chord("primary+shift+tab").unwrap(),
            "ctrl+shift+Tab"
        );
        assert_eq!(xdotool_chord("meta+pagedown").unwrap(), "super+Next");
        assert_eq!(xdotool_chord("alt+f4").unwrap(), "alt+F4");
        assert_eq!(xdotool_chord("ctrl+=").unwrap(), "ctrl+equal");
        assert_eq!(xdotool_chord("space").unwrap(), "space");
        assert!(xdotool_chord("ctrl+nope").is_err());
        assert!(xdotool_chord("hyper+a").is_err());
        assert!(xdotool_chord("f13").is_err());
    }

    #[test]
    fn guard_requires_exact_fixture_active_title() {
        let fixture = WindowInfo {
            app: "SkyEvalFixture".into(),
            title: "Sky Eval Fixture 42-0".into(),
            bounds: None,
        };
        let other = WindowInfo {
            app: "Browser".into(),
            title: "Private Window".into(),
            bounds: None,
        };
        assert!(active_window_is_fixture(
            Some(&fixture),
            "Sky Eval Fixture 42-0"
        ));
        assert!(!active_window_is_fixture(
            Some(&other),
            "Sky Eval Fixture 42-0"
        ));
        assert!(!active_window_is_fixture(None, "Sky Eval Fixture 42-0"));
    }

    #[test]
    fn fixture_script_headless_helpers_are_deterministic() {
        if Command::new("python3").arg("--version").output().is_err() {
            eprintln!("python3 unavailable; skipping fixture script headless test");
            return;
        }
        let script = root().join("eval/fixture_app/fixture_app.py");
        let selftest = Command::new("python3")
            .arg(&script)
            .arg("--self-test")
            .output()
            .expect("run fixture self-test");
        assert!(
            selftest.status.success(),
            "self-test failed: {}",
            String::from_utf8_lossy(&selftest.stderr)
        );
        let out: Value = serde_json::from_slice(&selftest.stdout).expect("self-test emits JSON");
        assert_eq!(out["ok"], true);
        assert_eq!(out["cases"], 3);

        let path = unique_state_path();
        let init = Command::new("python3")
            .arg(&script)
            .arg("--init-state")
            .arg(&path)
            .arg("--title")
            .arg("Sky Eval Fixture unit")
            .output()
            .expect("run fixture init-state");
        assert!(
            init.status.success(),
            "init-state failed: {}",
            String::from_utf8_lossy(&init.stderr)
        );
        let state = read_state_file(&path).expect("state JSON");
        assert_eq!(state["schema"], 1);
        assert_eq!(state["app"], "sky-eval-fixture");
        assert_eq!(state["ready"], false);
        assert_eq!(state["window_title"], "Sky Eval Fixture unit");
        assert_eq!(state["typed_text"], "");
        assert_eq!(state["add_note_clicks"], 0);
        assert_eq!(state["notes"], serde_json::json!([]));
        assert_eq!(state["reminders"], false);
        assert_eq!(state["scrolled"], false);
        assert_eq!(state["targets"], serde_json::json!({}));
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "live guarded fixture input smoke; set SKY_LIVE=1 on a controlled desktop"]
    fn live_guarded_fixture_input_smoke() {
        use sky_platform::{ClickKind, PlatformDriver};
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        if std::env::var("DISPLAY")
            .unwrap_or_default()
            .trim()
            .is_empty()
            || Command::new("xdotool").arg("--version").output().is_err()
        {
            eprintln!("live fixture smoke skipped: DISPLAY or xdotool unavailable");
            return;
        }
        let title = format!("Sky Eval Fixture Smoke {}-0", std::process::id());
        let mut fixture = FixtureApp::launch(
            &root(),
            "python3",
            "eval/fixture_app/fixture_app.py",
            &title,
        )
        .expect("launch fixture app");
        let ready = fixture
            .wait_ready(Duration::from_secs(8))
            .expect("fixture ready");
        fixture.activate().expect("activate fixture");
        let inner = sky_platform::linux::LinuxDriver::detect().expect("LinuxDriver detect");
        let driver = GuardedDriver::new(inner, title.clone(), fixture.state_path());
        driver.assert_active().expect("guarded fixture active");
        driver
            .park_pointer_in_fixture()
            .expect("park pointer in fixture");
        let targets = ready
            .get("targets")
            .and_then(Value::as_object)
            .expect("fixture ready state includes targets");
        let target = |name: &str| -> (f32, f32) {
            let arr = targets
                .get(name)
                .and_then(Value::as_array)
                .unwrap_or_else(|| panic!("fixture target {name} missing"));
            (
                arr.first().and_then(Value::as_f64).expect("target x") as f32,
                arr.get(1).and_then(Value::as_f64).expect("target y") as f32,
            )
        };

        let wait_exact = |exp: Value| {
            let state = fixture
                .wait_state_matches(Some(&exp), Duration::from_secs(2))
                .expect("fixture state readable");
            assert!(
                json_subset_matches(&exp, &state),
                "expected subset {exp}, got {state}"
            );
        };

        let (rx, ry) = target("reminders");
        driver
            .click(ClickKind::Left, Some((rx, ry)))
            .expect("click reminders");
        wait_exact(serde_json::json!({"reminders": true}));

        let (ex, ey) = target("entry");
        driver
            .click(ClickKind::Left, Some((ex, ey)))
            .expect("click entry");
        driver.type_text("hello").expect("type hello");
        wait_exact(serde_json::json!({"typed_text": "hello"}));
        driver.press("x").expect("press x");
        wait_exact(serde_json::json!({"typed_text": "hellox"}));
        driver.press("backspace").expect("press backspace");
        wait_exact(serde_json::json!({"typed_text": "hello"}));

        let (ax, ay) = target("add_note");
        driver
            .click(ClickKind::Left, Some((ax, ay)))
            .expect("click add note");
        wait_exact(serde_json::json!({
            "add_note_clicks": 1,
            "notes": ["hello"]
        }));

        let (lx, ly) = target("notes_list");
        driver
            .move_pointer(lx, ly)
            .expect("move pointer to notes list");
        driver.scroll(360).expect("scroll notes list");
        wait_exact(serde_json::json!({"scrolled": true}));

        let frame = driver.capture_screen().expect("capture fixture window");
        assert!(frame.width > 0 && frame.height > 0);
        assert!(!frame.bytes.is_empty());
        fixture.terminate();
    }
}
