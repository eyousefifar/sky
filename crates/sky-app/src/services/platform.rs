//! Execution of validated `sky-core` actions against a `sky-platform` driver.
//! Runs on OS worker threads; never called directly on the GPUI foreground.

use sky_core::{Action, EpochGuard};
use sky_platform::{ClickKind, PlatformDriver};
use std::io::Write;
use std::process::{Command, Stdio};

/// Honest one-line summary of what an action did (used in the bar answer area
/// and review sheet; never written to logs with text content).
pub fn describe_action(action: &Action) -> String {
    match action {
        Action::Open { text } => format!("Opened {text}"),
        Action::Move { x, y } => format!("Moved pointer to ({x:.0}, {y:.0})"),
        Action::Click { .. } => "Clicked at the pointer".into(),
        Action::DoubleClick { .. } => "Double-clicked at the pointer".into(),
        Action::RightClick { .. } => "Right-clicked at the pointer".into(),
        Action::Scroll { dy } if *dy >= 0 => "Scrolled down".into(),
        Action::Scroll { .. } => "Scrolled up".into(),
        Action::Press { text } => format!("Pressed {text}"),
        Action::Type { text } => format!("Typed {} characters", text.chars().count()),
        Action::Label { .. } => "Label placed".into(),
        Action::Box { .. } => "Box drawn".into(),
        Action::Line { .. } => "Line drawn".into(),
        Action::CopyRegion { .. } => "Screenshot captured".into(),
        Action::Record { seconds } => format!("Recorded {seconds} s"),
        Action::Wait { seconds } => format!("Waited {seconds:.1} s"),
    }
}

/// Execute one validated action. Overlay-only actions (`Label`, `Box`, `Line`)
/// return an explicit error here because they are applied to the overlay state
/// on the foreground, not sent to the input driver.
pub fn execute_driver_action(
    driver: &dyn PlatformDriver,
    action: &Action,
    guard: &EpochGuard,
) -> Result<String, String> {
    guard.check().map_err(|e| e.to_string())?;
    let result = match action {
        Action::Label { .. } | Action::Box { .. } | Action::Line { .. } => {
            Err("visual action must be applied to the overlay".to_string())
        }
        Action::Open { text } => driver
            .open_app(text)
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::Move { x, y } => driver
            .move_pointer(*x, *y)
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::Click { x, y } => driver
            .click(ClickKind::Left, x.zip(*y))
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::DoubleClick { x, y } => driver
            .click(ClickKind::Double, x.zip(*y))
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::RightClick { x, y } => driver
            .click(ClickKind::Right, x.zip(*y))
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::Scroll { dy } => driver
            .scroll(*dy)
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::Press { text } => driver
            .press(text)
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::Type { text } => driver
            .type_text(text)
            .map(|_| describe_action(action))
            .map_err(|e| e.to_string()),
        Action::CopyRegion { x, y, w, h } => {
            // Full-screen fast path (`screenshot`) captures the screen and copies
            // it to the system clipboard when a local tool is available.
            if *x != 0.0 || *y != 0.0 || *w != 1000.0 || *h != 1000.0 {
                Err("Partial-region copy is not wired on this platform yet".into())
            } else {
                let frame = driver.capture_screen().map_err(|e| e.to_string())?;
                guard.check().map_err(|e| e.to_string())?;
                let size = format!("{}×{}", frame.width, frame.height);
                match copy_image_to_clipboard(&frame) {
                    Ok(()) => Ok(format!("Screenshot {size} copied to clipboard")),
                    Err(reason) => Ok(format!(
                        "Screenshot captured ({size}); clipboard copy unavailable: {reason}"
                    )),
                }
            }
        }
        Action::Record { .. } => Err("Screen recording is not wired yet".into()),
        Action::Wait { seconds } => {
            let secs = (*seconds).clamp(0.0, 10.0);
            // Interruptible-ish wait in small slices; checks the session epoch.
            let start = std::time::Instant::now();
            while start.elapsed().as_secs_f32() < secs {
                guard.check().map_err(|e| e.to_string())?;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            guard.check().map_err(|e| e.to_string())?;
            Ok(describe_action(action))
        }
    };
    guard.check().map_err(|e| e.to_string())?;
    result
}

#[cfg(target_os = "linux")]
fn copy_image_to_clipboard(frame: &sky_platform::Frame) -> Result<(), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err("no Wayland display for image clipboard".into());
    }
    let mime = frame.mime();
    let mut child = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("wl-copy unavailable: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&frame.bytes)
            .map_err(|e| format!("wl-copy stdin: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("wl-copy wait: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "wl-copy failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(not(target_os = "linux"))]
fn copy_image_to_clipboard(_frame: &sky_platform::Frame) -> Result<(), String> {
    Err("image clipboard copy is not wired on this platform yet".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_core::Session;
    use sky_platform::FakeDriver;

    #[test]
    fn fast_driver_actions_are_validated_and_recorded() {
        let driver = FakeDriver::new();
        let session = Session::new();
        let guard = session.guard();
        assert_eq!(
            execute_driver_action(&driver, &Action::Scroll { dy: 600 }, &guard).unwrap(),
            "Scrolled down"
        );
        execute_driver_action(
            &driver,
            &Action::Press {
                text: "primary+t".into(),
            },
            &guard,
        )
        .unwrap();
        execute_driver_action(
            &driver,
            &Action::Type {
                text: "hello".into(),
            },
            &guard,
        )
        .unwrap();
        execute_driver_action(
            &driver,
            &Action::Open {
                text: "calculator".into(),
            },
            &guard,
        )
        .unwrap();
        let actions = driver.actions();
        assert_eq!(actions.len(), 4);
        assert!(actions.contains(&sky_platform::RecordedAction::Scroll(600)));
        assert!(actions.contains(&sky_platform::RecordedAction::Press("primary+t".into())));
    }

    #[test]
    fn cancelled_epoch_never_executes() {
        let driver = FakeDriver::new();
        let session = Session::new();
        let guard = session.guard();
        session.bump();
        let err = execute_driver_action(&driver, &Action::Scroll { dy: 600 }, &guard).unwrap_err();
        assert!(err.to_lowercase().contains("cancel"));
        assert!(driver.actions().is_empty());
    }

    #[test]
    fn driver_errors_are_reported_honestly() {
        let driver = FakeDriver::new();
        driver.fail_input(Some("input denied"));
        let session = Session::new();
        let err = execute_driver_action(&driver, &Action::Scroll { dy: 600 }, &session.guard())
            .unwrap_err();
        assert!(err.contains("input denied"));
        assert!(driver.actions().is_empty());
    }
}
