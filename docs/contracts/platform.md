# Contract: platform (`sky-platform`)

Normative geometry, driver, control-map, takeover, IPC, and permission rules. Source of
truth for signatures is `crates/sky-platform/src/{geometry,controls,traits,ipc,takeover,input_monitor,linux,portal,macos}.rs`.

## R-PLAT-1 Coordinates & display geometry

- All model/action/control coordinates use `0..=1000` per axis, origin top-left, relative
  to the **primary display** (`DisplayGeometry { x,y,width,height,scale,name }`; logical
  size `width×height`, physical `round(width*scale)×round(height*scale)`).
- `norm_to_logical`, `logical_to_norm`, `norm_to_physical`, `physical_to_norm`,
  `norm_to_os`/`os_to_norm` (bottom-left origin option; macOS Quartz/CGEvent/AX use
  top-left y-down → `false`), `rect_to_norm`; outputs clamped to 0..1000; scale ≤0 treated
  as 1.0; round-trip error ≤1 px on test grids.
- v1 is primary display only; multi-monitor/HDR/fractional-scale edge cases are non-goals.

## R-PLAT-2 `PlatformDriver` trait

One driver boundary for capture/input/accessibility (`Send + Sync`):
`name() -> &'static str`, `display_info() -> Result<DisplayGeometry, SkyError>`,
`capture_screen() -> Result<Frame, SkyError>`, `pointer_position() -> Result<(f32,f32), SkyError>`
(normalized), `move_pointer(nx,ny)`, `click(ClickKind, Option<(f32,f32)>)`, `scroll(dy: i64)`,
`press(chord: &str)`, `type_text(text: &str)`, `open_app(app: &str)` (allowlist only),
`active_window() -> Result<Option<WindowInfo>, SkyError>`,
`control_map() -> Result<Option<ControlMap>, SkyError>`, `permissions() -> Permissions`.
Defaults: `active_window_bounds()` normalized rect; `poll_takeover(&mut PointerWatcher, now_ms)`;
`watch_takeover(mode) -> PointerWatcher`; `record_screen(seconds)` and
`copy_image(region)` return explicit `Unavailable` unless implemented.

`Frame { width, height, format: Png|Jpeg, bytes, hash: [u8;32] }`:
`from_encoded` hashes bytes (SHA-256), `from_rgba` PNG-encodes, `solid` fixture,
`hash_hex`, `mime`, `base64_data_url`, `decode_rgb`, `downscale_jpeg(max_edge, quality 1..=100)`.
Pixels are never logged. `ClickKind = Left|Double|Right`.
`WindowInfo { app, title, bounds: Option<RectPx> }`; `Permissions { screen_capture,
input_control, microphone, accessibility }` each `Granted|Denied|Unknown|NotRequired`.

`detect()` returns the best available driver or `UnavailableDriver` with explicit reason;
never silently pretend. On Wayland when usable portals are detected, selection prefers
`linux-portal` (`SKY_PLATFORM_BACKEND=portal|x11` override): capture via
`org.freedesktop.portal.Screenshot`, input via `org.freedesktop.portal.RemoteDesktop`
(session/consent/request-close lifecycle, pointer/button/scroll/chord/keysym mapping),
X11/XWayland fallback for geometry/active-window/open-app where needed. X11/XWayland
driver remains (`x11rb` RandR primary monitor, X11 capture, XTEST input, EWMH window info,
xdotool typing, allowlisted launchers). Portal restore tokens persist at
`${XDG_CACHE_HOME:-$HOME/.cache}/sky/portal-restore-token` (`0600`, atomic write, symlink-
safe, validated; `persist_mode=2` requested); portal Screenshot source files are deleted
after internal read; portal close/request timeouts bounded and Drop cleans session. PipeWire
ScreenCast frame streaming is not implemented yet (only Screenshot capture + optional
ScreenCast metadata); live consent capture/input smoke remains open. macOS native backend
is implemented behind `cfg(target_os="macos")` (ScreenCaptureKit `SCScreenshotManager` on
macOS 14+ with CoreGraphics fallback, CGEvent input/chords/Unicode, allowlisted
`/usr/bin/open`, NSWorkspace/CGWindowList active window, bounded AXUIElement control
map/hit-test/redaction, TCC preflight/AV mic status). Quartz/CGEvent/AX use top-left
y-down coordinates (`norm_to_os(..., false)`). It is cross-target compile-checked
(`aarch64-apple-darwin`/`x86_64-apple-darwin`) but not linked or live-smoked on macOS
hardware yet (`docs/open-questions.md` OQ-PLAT-3).

## R-PLAT-3 Control map & redaction

`RawControl { id, role, name, x, y, width, height }` → `ControlSnapshot { app, window,
controls }` → `ControlMap { app, window, controls: Vec<Control> }`.
Linux AT-SPI tree reading is implemented via accessibility D-Bus (`zbus`; discovery
`org.a11y.Bus.GetAddress`, bounded BFS max 400 nodes/depth 10/128 children/300 ms budget,
allowlisted roles, bounds clamped/redacted via `ControlMap::from_snapshot`, graceful `None`
on failure/timeout). Focused app/window fallback via AT-SPI active/focused state helps when
X11 EWMH has no active window. Hardening (2026-12-19): numeric `GetRole` fallback when
`GetRoleName` is localized/unmapped; secure/password nodes (numeric role 40 or role name
`password text`) skip name/extents/children entirely; non-SHOWING subtrees below depth 0
are pruned before reading nodes; nodes missing ENABLED are not listed (children still
walked). Known limits: toolkits with accessibility disabled expose no tree; Wayland-native
GTK reports window-local extents `(0,0)` (X11/XWayland GTK reports screen-global extents);
multi-monitor primary-geometry mismatch can filter controls; cross-app pid/start-time
ownership binding and exact-window matching remain follow-ups (OQ-PLAT-2).

Allowed roles (`ControlRole`): button, link, tab, radio, checkbox, menuitem, switch,
textfield (labels/centers only; editable values are never shared). `from_snapshot` caps
input at `MAX_SNAPSHOT_CONTROLS=128`, drops empty
id/window, invalid/non-finite bounds, controls <3 px or outside display bounds; redacts
labels via `clean_name` (`MAX_NAME_CHARS=96`): reject control/format chars, secrets
(`sk-`, `ghp_/gho_/ghu_/ghs_/ghr_`, `xox[baprs]-`, `bearer`, `otp`), emails/URLs/
`www.`, password/passcode/secret/token/api key/verification code patterns, long tokens
(26+ chars), 6+ digit runs; collapse whitespace; empty label drops control. Bounds normalized
to center `(x,y)` + `left,top,w,h`. `hints()` emits at most `MAX_HINTS=48` rows
`[role, label, center_x, center_y]` labeled untrusted screen data. `hit(x,y)` unique
control or `None` if overlapping; `find_label(PointTarget)` exact/normalized local match.
Local control-map label matches may reposition a point marker only — never click.

## R-PLAT-4 Takeover thresholds

Pointer profiles (`PointerMode`):
- Sensitive: action limit 5 px, wait limit 6 px (default in app/agent settings).
- Standard: 10 px action / 10 px wait.
- Controller: 16 px action / 16 px wait + slow-drift allowance up to 25 px/s anchored from
  origin, hard cap 64 px.

`moved_during_action(mode, expected, current)` > action limit; `PointerWatcher::sample`
returns true on takeover; wait limit is `max(profile.wait_limit, 6)` px. Monitoring covers
model waits (AskAct+Point) and action execution/wait in `sky-agent`; production TurnHost
hides/restores bar via foreground events.

Global user-input monitor (`input_monitor.rs`, adapted from Freefall MIT with attribution
in `packaging/licenses/freefall-MIT.txt`): `UserEvent { kind: KeyDown{escape}|KeyUp|
MouseDown|MouseUp|MouseMove|Scroll, tag, t }`, `KillSwitch` (two Escape presses within
`ESCAPE_DOUBLE_WINDOW_S = 1.0` s trigger `KillAll`), and `InputArbiter` (`EVENT_TAG =
0x05C7_D1FE` events are ignored; while agent busy a keydown/mousedown/scroll or three
mouse moves within `MOVE_TAKEOVER_WINDOW_S = 0.25` s return `Interrupt`; Escape twice
returns `KillAll` even when idle). Linux `InputMonitor::start_x11()` selects XInput2 raw
events on the root window for master device 1 on a dedicated connection/thread, maps
XI2 raw event types to `UserEvent`, and tags XTest slave device ids as `EVENT_TAG` so
agent-injected input never counts as takeover. `MonitorSignal::Stop` or a closed/dead
monitor channel yields `stop_events(t)` = two Escape events (fail closed). Raw events
are observed, not consumed. `sky-app` forwards monitor signals into the foreground event
queue (`AppEvent::UserInput`) and stops/bumps the session epoch on busy `Interrupt` or
`KillAll`; review-pending/local-UI interactions are excluded by a 150 ms local-UI grace
(with Esc-twice kill still active) so clicking Allow once/Stop does not cancel itself.
Wayland GlobalShortcuts portal binding is not implemented; the compositor shortcut
`sky --stop`/`--toggle` over IPC remains the Wayland-native stop path. Monitor start was
live-smoked on this COSMIC XWayland `DISPLAY=:1` (`x11_monitor_starts_on_this_display`
ignored test, 2026-12-19); live physical-input/focus/no-steal smoke on COSMIC remains
pending (`OQ-AGENT-1`, `OQ-PLAT-4`). On takeover bump session epoch and stop.

## R-PLAT-5 Host IPC & CLI

Unix domain socket path `$XDG_RUNTIME_DIR/sky.sock` when `XDG_RUNTIME_DIR` is non-empty,
otherwise `${TMPDIR:-/tmp}/sky-<uid>.sock` (matching `ipc.rs::default_socket_path`).
Line protocol request: one command `toggle|show|hide|stop|quit|ping`, response
`pong`/`ok` or error text. `IpcServer::bind` refuses to steal a live server path, removes a
stale socket, binds then chmods the socket `0600` owner-only (test asserts the mode),
accept loop on a background thread; client uses timeout. CLI:
`sky` (if running, toggle; else start), `sky --toggle|--show|--hide|--stop|--quit|--ping`,
`sky --probe` prints JSON capability report; `sky --download <model_id>` verifies/downloads
model files into the cache. No secrets/pixels in probe/log output.

## R-PLAT-6 Platform behavior matrix

| Layer | Linux COSMIC/Wayland (current) | Linux X11 fallback | macOS (target) |
|---|---|---|---|
| UI | GPUI Wayland/X11 (local sysroot workaround for missing dev libs) | GPUI X11 | GPUI Metal |
| Input transport caveat | Portal RemoteDesktop on Wayland; eval fixture uses GDK core events + window-targeted SendEvent (controlled-testing only) | XTest/xdotool on real X11; COSMIC XWayland XTest events dropped | CGEvent |
| Overlay | GPUI transparent layer-shell/popup; click-through input region | transparent X11/focusable-off | borderless transparent, ignores mouse |
| Hotkey | user compositor shortcut → `sky --toggle`/`--stop` via IPC; in-app PTT; X11/XWayland XI2 raw monitor for Esc-twice/input-wins (Wayland-native global visibility & GlobalShortcuts binding not verified) | X11 XI2 monitor + global-hotkey/X11 target + IPC | global hotkey + IPC target |
| Capture | `linux-portal` Screenshot portal + X11/XWayland fallback; live consent smoke pending; PipeWire ScreenCast frames target | X11 working | ScreenCaptureKit `SCScreenshotManager` (macOS 14+) + CoreGraphics fallback (compile-checked; live Mac smoke pending) |
| Input | `linux-portal` RemoteDesktop portal + X11/XWayland fallback (both implemented; live consent/injection smoke pending) | XTest/xdotool | CGEvent (compile-checked; live Mac smoke pending) |
| Control map | AT-SPI tree reader active via zbus; toolkit/multi-monitor limits | AT-SPI active | AXUIElement bounded/hit-tested/redacted (compile-checked; live Mac smoke pending) |
| Active window | X11 EWMH with AT-SPI focused-window fallback | X11 EWMH | NSWorkspace/CGWindowList (compile-checked; live Mac smoke pending) |
| Audio | cpal (PipeWire/Pulse/ALSA); app speech wired | same | CoreAudio |

Permissions are reported honestly; never return a fabricated success frame/action.

### Known COSMIC XWayland live caveats

Live probes on this COSMIC/XWayland session found: XTest synthetic button/key/motion
events produce no X11 events in COSMIC XWayland (XWarpPointer still moves the pointer);
root `GetImage` returns BadMatch (capturing a specific window drawable works);
`_NET_ACTIVE_WINDOW` is 0; `XSetInputFocus` can break GTK entry focus. The eval fixture
uses GTK core-device events (`GDK_CORE_DEVICE_EVENTS=1`) + window-targeted SendEvent and a
simulated control map as a controlled-testing transport, not a general production input
guarantee. Production generic X11/XWayland input on COSMIC remains portal-consent based.

## R-PLAT-7 Probe contract

`sky --probe` / `sky-probe` JSON reports session type, desktop, `WAYLAND_DISPLAY`,
`DISPLAY`, detected driver, display geometry, input/portal availability,
`portal_backend_available`, `atspi_tree_reader`, tools found, permissions, and notes.
Output is safe to commit/log (no pixels, typed text, credentials).
