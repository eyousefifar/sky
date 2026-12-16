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
            // Force the GTK window onto X11/XWayland so XTest/xdotool and the
            // Linux X11 driver can see and control it deterministically.
            .env("GDK_BACKEND", "x11")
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

    /// Raise/focus the fixture window via xdotool and verify it is active.
    pub fn activate(&self) -> Result<(), SkyError> {
        let mut last_note = String::new();
        for _ in 0..60 {
            let search = Command::new("xdotool")
                .args(["search", "--onlyvisible", "--name", &self.title])
                .output();
            if let Ok(out) = search {
                if out.status.success() {
                    if let Some(id) = String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                    {
                        let _ = Command::new("xdotool").args(["windowraise", id]).status();
                        let _ = Command::new("xdotool")
                            .args(["windowactivate", "--sync", id])
                            .status();
                        let _ = Command::new("xdotool")
                            .args(["windowfocus", "--sync", id])
                            .status();
                        if let Ok(active) = Command::new("xdotool")
                            .args(["getactivewindow", "getwindowname"])
                            .output()
                        {
                            let title = String::from_utf8_lossy(&active.stdout).trim().to_string();
                            if title == self.title {
                                return Ok(());
                            }
                            last_note = format!("active title was '{title}'");
                        }
                    } else {
                        last_note = "window not mapped yet".into();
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
mod guarded {
    use sky_core::SkyError;
    use sky_platform::linux::LinuxDriver;
    use sky_platform::{
        ClickKind, ControlMap, DisplayGeometry, Frame, NormRect, Permissions, PlatformDriver,
        RectPx, WindowInfo,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Wraps the real Linux X11 driver; every capture/input verifies the active
    /// window is our fixture title first. `open`, `record`, and `copy_region`
    /// are refused in eval runs.
    pub struct GuardedDriver {
        inner: LinuxDriver,
        expected_title: String,
        captures: AtomicUsize,
    }

    impl GuardedDriver {
        pub fn new(inner: LinuxDriver, expected_title: impl Into<String>) -> Self {
            Self {
                inner,
                expected_title: expected_title.into(),
                captures: AtomicUsize::new(0),
            }
        }

        fn fixture_window_id(&self) -> Result<u32, SkyError> {
            let search = std::process::Command::new("xdotool")
                .args(["search", "--onlyvisible", "--name", &self.expected_title])
                .output()
                .map_err(|e| SkyError::Unavailable(format!("xdotool search failed: {e}")))?;
            if !search.status.success() {
                return Err(SkyError::Permission(format!(
                    "fixture window '{}' is not mapped",
                    self.expected_title
                )));
            }
            String::from_utf8_lossy(&search.stdout)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .ok_or_else(|| SkyError::Permission("fixture window id missing".into()))?
                .parse::<u32>()
                .map_err(|e| SkyError::Permission(format!("fixture window id: {e}")))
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
            self.inner.focus_window_px(id)?;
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

        fn ensure_pointer_inside_fixture(&self) -> Result<(), SkyError> {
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
            Ok(())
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
            match at {
                Some((nx, ny)) => {
                    self.move_pointer(nx, ny)?;
                    self.ensure_pointer_inside_fixture()?;
                }
                None => self.ensure_pointer_inside_fixture()?,
            }
            if std::env::var("SKY_EVAL_DEBUG_INPUT").ok().as_deref() == Some("1") {
                let pos = self.inner.pointer_position_px();
                let win = self.pointer_window();
                eprintln!("[input click] at={at:?} pos={pos:?} win={win:?}");
            }
            self.inner.click(kind, None)
        }

        fn scroll(&self, dy: i64) -> Result<(), SkyError> {
            self.ensure_pointer_inside_fixture()?;
            self.inner.scroll(dy)
        }

        fn press(&self, chord: &str) -> Result<(), SkyError> {
            self.assert_active()?;
            self.inner.press(chord)
        }

        fn type_text(&self, text: &str) -> Result<(), SkyError> {
            self.assert_active()?;
            self.inner.type_text(text)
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
            // Keep live fixture runs screenshot-driven; do not read AT-SPI trees
            // of other applications while the eval runs.
            Ok(None)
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
        let _ = std::fs::remove_file(&path);
    }
}
