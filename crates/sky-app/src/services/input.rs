//! Bridges the platform global input monitor thread into the foreground event
//! queue. Raw XInput2 events are observed only, never consumed. A monitor that
//! dies is reported as "Esc twice" so the agent never becomes unstoppable.

use crate::services::events::{AppEvent, EventQueue};
use crate::services::UiWake;
use sky_platform::input_monitor::{stop_events, InputMonitor, MonitorSignal};
use std::time::Instant;

/// Start the best available global input monitor and forward signals to the
/// foreground. Returns false (with an honest log event) when no monitor can
/// start; in-app Esc and `sky --stop` IPC remain available.
pub fn spawn(queue: EventQueue, wake: UiWake) -> bool {
    let mut monitor = match InputMonitor::start_default() {
        Ok(monitor) => monitor,
        Err(err) => {
            crate::services::log::log_event(
                "input_monitor",
                serde_json::json!({"ok": false, "error": err.to_string()}),
            );
            return false;
        }
    };
    crate::services::log::log_event(
        "input_monitor",
        serde_json::json!({"ok": true, "backend": monitor.backend()}),
    );
    let started = Instant::now();
    let spawned = std::thread::Builder::new()
        .name("sky-input-bridge".into())
        .spawn(move || loop {
            match monitor.recv() {
                Some(MonitorSignal::User(ev)) => {
                    queue.push(AppEvent::UserInput(ev));
                    wake.wake();
                }
                Some(MonitorSignal::Stop) => {
                    let t = started.elapsed().as_secs_f64();
                    for ev in stop_events(t) {
                        queue.push(AppEvent::UserInput(ev));
                    }
                    wake.wake();
                }
                None => {
                    // Fail closed: a dead monitor must not leave the agent
                    // without a global stop path.
                    let t = started.elapsed().as_secs_f64();
                    for ev in stop_events(t) {
                        queue.push(AppEvent::UserInput(ev));
                    }
                    wake.wake();
                    break;
                }
            }
        });
    match spawned {
        Ok(_) => true,
        Err(err) => {
            crate::services::log::log_event(
                "input_monitor",
                serde_json::json!({"ok": false, "error": format!("bridge thread: {err}")}),
            );
            false
        }
    }
}
