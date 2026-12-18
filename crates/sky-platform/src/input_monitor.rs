//! Global user-input monitoring for Esc-twice stop and input-wins takeover.
//!
//! Adapted with attribution from Freefall (MIT License, Copyright (c) 2026
//! Freefall contributors, https://github.com/walidboulanouar/freefall at commit
//! `67d375713405aab12cea4bc5eadab121d822af71`): `clients/core/src/safety.rs`
//! (`KillSwitch`, `InputArbiter`, `EVENT_TAG`), `clients/linux/src/monitor.rs`
//! (`from_raw`, `is_xtest_device`, stop events, monitor channel), and
//! `clients/linux/src/x11.rs` (`start_monitor`, XInput2 raw-event selection).
//!
//! sky changes: ported the pure rules and the X11/XWayland XInput2 monitor to
//! `sky-platform`; the Wayland `GlobalShortcuts` portal stop binding is not
//! included yet (sky's compositor shortcut invokes `sky --stop` over IPC).
//! Raw events are observed, never consumed. Agent-injected XTest events are
//! tagged by device id so they do not count as user takeover.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Instant;

use sky_core::SkyError;

/// Tag for events posted by the agent's own input backend (same value as
/// Freefall's Python/Swift/Rust clients): the monitor ignores them.
pub const EVENT_TAG: i64 = 0x05C7_D1FE;
/// Two Escape presses within this many seconds stop everything.
pub const ESCAPE_DOUBLE_WINDOW_S: f64 = 1.0;
/// Three mouse moves within this window count as user takeover while busy.
pub const MOVE_TAKEOVER_WINDOW_S: f64 = 0.25;

// XInput2 raw event types (XI2.h), matching Freefall's Linux monitor.
pub const XI_RAW_KEY_PRESS: u16 = 13;
pub const XI_RAW_KEY_RELEASE: u16 = 14;
pub const XI_RAW_BUTTON_PRESS: u16 = 15;
pub const XI_RAW_BUTTON_RELEASE: u16 = 16;
pub const XI_RAW_MOTION: u16 = 17;

#[derive(Debug, Clone, Default)]
pub struct KillSwitch {
    window_s: f64,
    last_escape: Option<f64>,
    reason: Option<String>,
}

impl KillSwitch {
    pub fn new() -> Self {
        Self {
            window_s: ESCAPE_DOUBLE_WINDOW_S,
            last_escape: None,
            reason: None,
        }
    }

    pub fn stopped(&self) -> bool {
        self.reason.is_some()
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Returns true when this Escape is the second within the window.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if let Some(last) = self.last_escape {
            let gap = t - last;
            if gap >= 0.0 && gap <= self.window_s {
                self.trigger("Esc pressed twice");
                self.last_escape = None;
                return true;
            }
        }
        self.last_escape = Some(t);
        false
    }

    pub fn trigger(&mut self, why: &str) {
        if self.reason.is_none() {
            self.reason = Some(why.to_string());
        }
    }

    pub fn reset(&mut self) {
        self.reason = None;
        self.last_escape = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEventKind {
    KeyDown { escape: bool },
    KeyUp,
    MouseDown,
    MouseUp,
    MouseMove,
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserEvent {
    pub kind: UserEventKind,
    /// The tag the OS reports for the event (`EVENT_TAG` for agent input).
    pub tag: i64,
    pub t: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    /// The user took over: cancel pending work and stop the active turn.
    Interrupt,
    /// Esc twice: stop everything.
    KillAll,
}

#[derive(Debug, Clone, Default)]
pub struct InputArbiter {
    pub kill: KillSwitch,
    moves: Vec<f64>,
}

impl InputArbiter {
    pub fn new() -> Self {
        Self {
            kill: KillSwitch::new(),
            moves: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.kill.reset();
        self.moves.clear();
    }

    /// Feed one observed event. `agent_busy` is true while a turn/approval is
    /// active; input in that window stops the work (active-not-proactive).
    pub fn observe(&mut self, e: UserEvent, agent_busy: bool) -> Decision {
        if e.tag == EVENT_TAG {
            return Decision::Ignore;
        }
        if let UserEventKind::KeyDown { escape: true } = e.kind {
            if self.kill.on_escape(e.t) {
                return Decision::KillAll;
            }
            return if agent_busy {
                Decision::Interrupt
            } else {
                Decision::Ignore
            };
        }
        if !agent_busy {
            return Decision::Ignore;
        }
        match e.kind {
            UserEventKind::KeyDown { .. } | UserEventKind::MouseDown | UserEventKind::Scroll => {
                Decision::Interrupt
            }
            UserEventKind::MouseMove => {
                self.moves.retain(|t| e.t - t <= MOVE_TAKEOVER_WINDOW_S);
                self.moves.push(e.t);
                if self.moves.len() >= 3 {
                    Decision::Interrupt
                } else {
                    Decision::Ignore
                }
            }
            UserEventKind::KeyUp | UserEventKind::MouseUp => Decision::Ignore,
        }
    }
}

/// One raw XI2 event to a `UserEvent`. `escape` are the keycodes that carry
/// the Escape keysym; `xtest` the XTest slave device ids.
pub fn from_raw(
    evtype: u16,
    detail: u32,
    sourceid: u16,
    escape: &[u32],
    xtest: &[u16],
    t: f64,
) -> Option<UserEvent> {
    let kind = match evtype {
        XI_RAW_KEY_PRESS => UserEventKind::KeyDown {
            escape: escape.contains(&detail),
        },
        XI_RAW_KEY_RELEASE => UserEventKind::KeyUp,
        XI_RAW_BUTTON_PRESS if (4..=7).contains(&detail) => UserEventKind::Scroll,
        XI_RAW_BUTTON_PRESS => UserEventKind::MouseDown,
        XI_RAW_BUTTON_RELEASE if (4..=7).contains(&detail) => return None,
        XI_RAW_BUTTON_RELEASE => UserEventKind::MouseUp,
        XI_RAW_MOTION => UserEventKind::MouseMove,
        _ => return None,
    };
    let tag = if xtest.contains(&sourceid) {
        EVENT_TAG
    } else {
        0
    };
    Some(UserEvent { kind, tag, t })
}

/// XTest devices are named "Virtual core XTEST pointer" / "... keyboard".
pub fn is_xtest_device(name: &str) -> bool {
    name.contains("XTEST")
}

/// What the OS-side monitor sends to the session/foreground.
#[derive(Debug, Clone, PartialEq)]
pub enum MonitorSignal {
    /// A key, button or pointer event.
    User(UserEvent),
    /// A stop shortcut activation (`sky --stop` / compositor shortcut path).
    Stop,
}

/// Two Escape presses at the same instant: the arbiter's "Esc twice".
pub fn stop_events(t: f64) -> [UserEvent; 2] {
    let esc = UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    [esc, esc]
}

/// Receiving end of a monitor. A dead producer is reported as "Esc twice" so
/// the user never loses the ability to stop the agent through a dead monitor.
#[derive(Debug)]
pub struct InputMonitor {
    rx: Receiver<MonitorSignal>,
    start: Instant,
    backend: &'static str,
    dead: bool,
    /// `idle()`/`channel()` keep a sender alive so the channel never
    /// disconnects; the X11 monitor's sender lives on its OS thread instead.
    _keep: Option<Sender<MonitorSignal>>,
}

impl InputMonitor {
    /// A fresh channel with a test/in-process sender.
    pub fn channel() -> (Self, Sender<MonitorSignal>) {
        let (tx, rx) = mpsc::channel();
        let monitor = Self {
            rx,
            start: Instant::now(),
            backend: "channel",
            dead: false,
            _keep: None,
        };
        (monitor, tx)
    }

    /// A monitor with no OS side that never reports anything (in particular
    /// never reports a disconnect as a stop).
    pub fn idle() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            rx,
            start: Instant::now(),
            backend: "idle",
            dead: false,
            _keep: Some(tx),
        }
    }

    pub fn backend(&self) -> &'static str {
        self.backend
    }

    /// Blocking receive for a forwarding thread. `None` means the monitor
    /// channel closed; callers must fail closed (treat it as a stop).
    pub fn recv(&mut self) -> Option<MonitorSignal> {
        self.rx.recv().ok()
    }

    /// Events since the last call. Never blocks. A `Stop` signal or a closed
    /// channel becomes the two Escape events of `stop_events`.
    pub fn drain(&mut self) -> Vec<UserEvent> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(MonitorSignal::User(e)) => out.push(e),
                Ok(MonitorSignal::Stop) => {
                    out.extend(stop_events(self.start.elapsed().as_secs_f64()))
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.dead {
                        self.dead = true;
                        out.extend(stop_events(self.start.elapsed().as_secs_f64()));
                    }
                    break;
                }
            }
        }
        out
    }

    /// Start the best available global input monitor. On Linux this is the
    /// X11/XWayland XInput2 raw-event monitor when `DISPLAY` is reachable.
    pub fn start_default() -> Result<Self, SkyError> {
        #[cfg(target_os = "linux")]
        {
            Self::start_x11()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(SkyError::Unavailable(
                "global input monitor is not implemented on this platform".into(),
            ))
        }
    }

    /// Start the XInput2 raw-event monitor on its own X connection/thread.
    #[cfg(target_os = "linux")]
    pub fn start_x11() -> Result<Self, SkyError> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xinput::{self, ConnectionExt as XinputExt};
        use x11rb::protocol::Event;
        use x11rb::rust_connection::RustConnection;

        let display = std::env::var("DISPLAY").unwrap_or_default();
        if display.is_empty() {
            return Err(SkyError::Unavailable(
                "DISPLAY is not set; no X11/XWayland global input monitor (compositor shortcut -> `sky --stop` remains the stop path)".into(),
            ));
        }
        let (conn, screen) = RustConnection::connect(None).map_err(|e| {
            SkyError::Unavailable(format!(
                "input monitor X11 connect to DISPLAY={display} failed: {e}"
            ))
        })?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .map(|r| r.root)
            .ok_or_else(|| SkyError::Unavailable("X11 screen index out of range".into()))?;
        let v = conn
            .xinput_xi_query_version(2, 2)
            .map_err(|e| SkyError::Unavailable(format!("XInput2 query version: {e}")))?
            .reply()
            .map_err(|e| SkyError::Unavailable(format!("XInput2 query version reply: {e}")))?;
        if (v.major_version, v.minor_version) < (2, 0) {
            return Err(SkyError::Unavailable("the X server lacks XInput 2".into()));
        }
        let escape = crate::linux::escape_keycodes(&conn)?;
        let devices = conn
            .xinput_xi_query_device(0u16)
            .map_err(|e| SkyError::Unavailable(format!("XInput2 query devices: {e}")))?
            .reply()
            .map_err(|e| SkyError::Unavailable(format!("XInput2 devices reply: {e}")))?
            .infos;
        let xtest: Vec<u16> = devices
            .iter()
            .filter(|d| is_xtest_device(&String::from_utf8_lossy(&d.name)))
            .map(|d| d.deviceid)
            .collect();
        let mask = xinput::XIEventMask::RAW_KEY_PRESS
            | xinput::XIEventMask::RAW_KEY_RELEASE
            | xinput::XIEventMask::RAW_BUTTON_PRESS
            | xinput::XIEventMask::RAW_BUTTON_RELEASE
            | xinput::XIEventMask::RAW_MOTION;
        // Raw events are selected on the root for all master devices (id 1).
        conn.xinput_xi_select_events(
            root,
            &[xinput::EventMask {
                deviceid: 1,
                mask: vec![mask],
            }],
        )
        .map_err(|e| SkyError::Unavailable(format!("XInput2 select events: {e}")))?
        .check()
        .map_err(|e| SkyError::Unavailable(format!("XInput2 select events check: {e}")))?;
        let (mut monitor, tx) = Self::channel();
        monitor.backend = "x11-xi2";
        std::thread::Builder::new()
            .name("sky-input-monitor".into())
            .spawn(move || {
                let start = Instant::now();
                loop {
                    let Ok(event) = conn.wait_for_event() else {
                        return;
                    };
                    let t = start.elapsed().as_secs_f64();
                    let raw = match event {
                        Event::XinputRawKeyPress(r) | Event::XinputRawKeyRelease(r) => {
                            Some((r.event_type, r.detail, r.sourceid))
                        }
                        Event::XinputRawButtonPress(r)
                        | Event::XinputRawButtonRelease(r)
                        | Event::XinputRawMotion(r) => Some((r.event_type, r.detail, r.sourceid)),
                        _ => None,
                    };
                    if let Some((kind, detail, source)) = raw {
                        if let Some(u) = from_raw(kind, detail, source, &escape, &xtest, t) {
                            if tx.send(MonitorSignal::User(u)).is_err() {
                                return;
                            }
                        }
                    }
                }
            })
            .map_err(|err| SkyError::Backend(format!("input monitor thread: {err}")))?;
        Ok(monitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(escape: bool, t: f64) -> UserEvent {
        UserEvent {
            kind: UserEventKind::KeyDown { escape },
            tag: 0,
            t,
        }
    }

    #[test]
    fn escape_twice_within_a_second_kills() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(key(true, 0.0), false), Decision::Ignore);
        assert_eq!(a.observe(key(true, 1.5), false), Decision::Ignore);
        assert_eq!(a.observe(key(true, 2.2), true), Decision::KillAll);
        assert!(a.kill.stopped());
    }

    #[test]
    fn agent_input_is_ignored_and_user_input_interrupts() {
        let mut a = InputArbiter::new();
        let ours = UserEvent {
            kind: UserEventKind::MouseDown,
            tag: EVENT_TAG,
            t: 0.0,
        };
        assert_eq!(a.observe(ours, true), Decision::Ignore);
        assert_eq!(
            a.observe(
                UserEvent {
                    kind: UserEventKind::MouseDown,
                    tag: 0,
                    t: 0.1,
                },
                true
            ),
            Decision::Interrupt
        );
        assert_eq!(a.observe(key(false, 0.2), false), Decision::Ignore);
        let mv = |t| UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t,
        };
        assert_eq!(a.observe(mv(1.0), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.1), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.2), true), Decision::Interrupt);
    }

    #[test]
    fn reset_clears_armed_escape_and_moves() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(key(true, 0.0), false), Decision::Ignore);
        a.reset();
        assert_eq!(a.observe(key(true, 0.5), false), Decision::Ignore);
        assert_eq!(a.observe(mv(1.0), true), Decision::Ignore);
        a.reset();
        assert_eq!(a.observe(mv(1.1), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.2), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.3), true), Decision::Interrupt);
    }

    fn mv(t: f64) -> UserEvent {
        UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t,
        }
    }

    #[test]
    fn raw_events_map_and_xtest_is_tagged() {
        let esc = [9];
        let key = from_raw(XI_RAW_KEY_PRESS, 9, 3, &esc, &[4, 5], 1.0).unwrap();
        assert_eq!(
            (key.kind, key.tag),
            (UserEventKind::KeyDown { escape: true }, 0)
        );
        let ours = from_raw(XI_RAW_KEY_PRESS, 9, 5, &esc, &[4, 5], 1.0).unwrap();
        assert_eq!(ours.tag, EVENT_TAG);
        assert_eq!(
            from_raw(XI_RAW_KEY_PRESS, 38, 3, &esc, &[], 1.0)
                .unwrap()
                .kind,
            UserEventKind::KeyDown { escape: false }
        );
        assert_eq!(
            from_raw(XI_RAW_BUTTON_PRESS, 4, 3, &esc, &[], 1.0)
                .unwrap()
                .kind,
            UserEventKind::Scroll
        );
        assert_eq!(from_raw(XI_RAW_BUTTON_RELEASE, 5, 3, &esc, &[], 1.0), None);
        assert_eq!(
            from_raw(XI_RAW_BUTTON_PRESS, 1, 3, &esc, &[], 1.0)
                .unwrap()
                .kind,
            UserEventKind::MouseDown
        );
        assert_eq!(
            from_raw(XI_RAW_MOTION, 0, 3, &esc, &[], 1.0).unwrap().kind,
            UserEventKind::MouseMove
        );
        assert_eq!(from_raw(2, 0, 3, &esc, &[], 1.0), None);
        assert!(is_xtest_device("Virtual core XTEST keyboard"));
        assert!(!is_xtest_device("AT Translated Set 2 keyboard"));
    }

    fn kills(events: &[UserEvent], arbiter: &mut InputArbiter) -> bool {
        events
            .iter()
            .any(|e| arbiter.observe(*e, true) == Decision::KillAll)
    }

    #[test]
    fn a_stop_or_a_dead_thread_is_esc_twice_to_the_core() {
        let (mut m, tx) = InputMonitor::channel();
        assert!(m.drain().is_empty());
        let user = from_raw(XI_RAW_KEY_PRESS, 38, 3, &[9], &[], 0.1).unwrap();
        tx.send(MonitorSignal::User(user)).unwrap();
        assert_eq!(m.drain(), vec![user]);
        // A single real Esc earlier does not change the outcome.
        let mut a = InputArbiter::new();
        assert!(!kills(
            &[UserEvent {
                kind: UserEventKind::KeyDown { escape: true },
                tag: 0,
                t: 99.0
            }],
            &mut a
        ));
        tx.send(MonitorSignal::Stop).unwrap();
        assert!(
            kills(&m.drain(), &mut a),
            "the stop signal stops everything"
        );
        drop(tx);
        assert!(
            kills(&m.drain(), &mut InputArbiter::new()),
            "a dead monitor stops everything"
        );
        assert!(m.drain().is_empty(), "reported once");
    }

    #[test]
    fn an_idle_monitor_never_reports_a_stop() {
        let mut m = InputMonitor::idle();
        for _ in 0..5 {
            assert!(m.drain().is_empty(), "no disconnect, no Esc twice");
        }
        assert_eq!(m.backend(), "idle");
    }

    #[test]
    #[ignore = "live: needs X11/XWayland DISPLAY with XInput2"]
    fn x11_monitor_starts_on_this_display() {
        let mut monitor = InputMonitor::start_x11().expect("XInput2 monitor should start");
        assert_eq!(monitor.backend(), "x11-xi2");
        let _ = monitor.drain();
    }
}
