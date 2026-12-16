> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Research 04 — Rust + GPUI (UI framework)

Why GPUI: we want one native Rust binary, GPU-rendered UI, tiny memory footprint, no
WebView/Electron black-window pain (hinata's Tauri/WebKitGTK release window was black on
this NVIDIA/Wayland box), and we want to learn GPUI to build genuinely good desktop UX.
GPUI is Zed's UI framework, now a standalone Apache-2.0 project at
`https://github.com/zed-industries/gpui` and `gpui` on crates.io.

Facts checked **2026-12-16**:
- **gpui 0.3.0** published 2026-12-09 (latest stable; 501k recent downloads; Rust edition 2024;
  pre-1.0, breaking changes possible).
- `gpui_platform 0.3.0` selects the platform backend; features `font-kit` (macOS text),
  `wayland`, `x11`, `windows-manifest`, optional `inspector`, `test-support`,
  `screen-capture` (note: README says later GPUI versions don't include screen capture;
  treat capture as ours via platform crates/portals).
- **GPUI Kit / gpui-component 1.0.0** (longbridge) released 2026-12-14; `gpui-kit 1.0.0`
  is the umbrella crate: 75+ styled components + `gpui-base` behavior/infrastructure,
  AccessKit, headless UI tests, virtual lists, markdown/HTML, code editor, dock layout,
  Lucide icons, optional **GPUI Fast** backend (`gpui-fast 0.1.23`, a fork/optimization
  with layout/render perf work; 815 stars on its repo; 602k crate downloads).
- `gpui` is also available for macOS/Windows/Linux/Web (WASM) and experimental iOS.
  Our targets: Linux (Wayland/X11) and macOS Metal.

## 1. Install & hello world

From GPUI's docs (`docs/src/quick-start.md` / `installation.md` / `platforms/*.md`):

```sh
rustup update stable
# Linux deps (Debian/Ubuntu; CI adds libx11-xcb-dev, libxcb-randr0-dev, libxcb-xfixes0-dev):
sudo apt install build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1 \
  libx11-xcb-dev libxcb-randr0-dev libxcb-xfixes0-dev
# macOS: install full Xcode + accept license; metal/metallib must work:
#   xcrun --sdk macosx metal --version ; xcrun -sdk macosx --find metallib
cargo new my-app && cd my-app
cargo add gpui gpui_platform --features gpui_platform/font-kit,gpui_platform/wayland,gpui_platform/x11
```

Minimal standalone `main.rs` (adapts GPUI's `hello_world` example):

```rust
use gpui::{
    App, AppContext, Bounds, Context, IntoElement, ParentElement, QuitMode, Render,
    SharedString, Styled, TaskExt, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;

struct HelloWorld { text: SharedString }

impl Render for HelloWorld {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex().justify_center().items_center()
            .bg(rgb(0x171c27))
            .text_xl().text_color(rgb(0xf1f5ff))
            .child(format!("Hello, {}!", self.text))
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(360.0), px(64.0)), cx);
            cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
                |_, cx| cx.new(|_| HelloWorld { text: "World".into() }),
            ).detach_and_log_err(cx);
            cx.activate(true);
        });
}
```

**Linux backend selection:** with both `wayland` and `x11` enabled, GPUI picks **Wayland
if `WAYLAND_DISPLAY` is set/non-empty**, otherwise **X11 if `DISPLAY` is set**. If the
chosen display is unreachable, **it does not retry the other backend**. This machine has
both `WAYLAND_DISPLAY=wayland-1` and `DISPLAY=:1`; expect Wayland. A Wayland compositor
must support `xdg-shell`; fractional scaling needs extra protocols not all compositors
implement. Native file dialogs need `xdg-desktop-portal` + chooser backend.

## 2. Mental model (similar to React/Tailwind, no virtual DOM)

- **Views**: structs implementing `Render::render(&mut self, window, cx) -> impl IntoElement`.
  State is plain Rust fields; call `cx.notify()` to request a repaint. No hooks/VNode diff.
- **Elements**: `div()` with Tailwind-like methods (`.flex() .gap_2() .px_3() .bg(rgb(..)) .rounded_md() .hover(|s| ...) .on_click(cx.listener(|this, event, window, cx| ...))`).
- **Entities/Contexts**: `Entity<T>`, `Context<T>` for shared observable state; `cx.new(|cx| ...)`,
  `cx.spawn(async move |this, cx| ...)`, `WeakEntity` for callbacks/tasks to avoid cycles.
- **Actions/Keybindings**: `actions!(app, [Submit, Stop, Hide]);` then `cx.bind_keys([KeyBinding::new("escape", Stop, None)])`;
  menu items use the same actions.
- **Focus/tab stops**: `.track_focus(&handle)`, `.tab_stop(true)`, focus handles for input.
- **Async**: GPUI has foreground/background executors. Per GPUI AGENTS: don't block the
  foreground thread on OS/model/network/disk work; use `background_executor()` or
  `BackgroundExecutor::dedicated().name(..).spawn(..)` for blocking/FFI; defer work from OS
  callbacks to the foreground executor (never update App/window synchronously in an OS
  callback).
- **Testing**: `test-support` feature enables window tests (headless), simulated input,
  scheduler timers `cx.background_executor().timer(...)`, `#[gpui::test]` macros. Never assert
  wall-clock durations in tests; use channels/tasks + scheduler clock.
- **Accessibility**: elements get `.role(Role::Button) .aria_label("...") .tab_stop(true)` and
  are reported via AccessKit to VoiceOver/Narrator/Orca. `a11y.rs` example exists. Important
  for a tool that controls desktops: our own UI should be accessible too.
- **Drawing/custom painting**: canvas/path painting, gradients, shadows, opacity, animations,
  images (local/remote cached), SVG, GIF, custom shaders examples. Ideal for a live audio
  waveform / thinking orb / marks overlay without CSS hacks.
- **Windows**: `WindowOptions` supports `WindowBounds`, `kind` (`Normal`, `PopUp`,
  `LayerShell(LayerShellOptions)` on Wayland, popups), transparent background
  (`WindowBackgroundAppearance::Transparent`), titlebar options, `app_id`, `focus` etc. See
  `crates/gpui/examples/layer_shell.rs`, `window.rs`, `popover.rs`, `animation.rs`,
  `system_notifications.rs`.

### Relevant official examples (in `gpui` repo `crates/gpui/examples/`)

`hello_world`, `window`, `window_positioning`, `window_movable`, `layer_shell`,
`popover`, `input`, `focus_visible`, `tab_stop`, `a11y`, `animation`, `svg_animation`,
`image`, `image_gallery`, `scrolling/scrollable`, `uniform_list`, `list_example`,
`data_table`, `gradient`, `shadow`, `pattern`, `painting`, `system_notifications`,
`testing`, `native_view`, `toggle_headless`, `text`, `text_layout`, `text_wrapper`.

Run: `cargo run --manifest-path crates/gpui/Cargo.toml --example hello_world`
(or `cargo run --example layer_shell` from `crates/gpui`).

## 3. GPUI Kit / gpui-component (optional accelerator)

Longbridge extracted GPUI Kit from **Longbridge Pro** (shipped commercial desktop app).
`gpui-kit 1.0.0` pins matching GPUI and re-exports GPUI + base + component + assets:

```toml
[dependencies]
gpui-kit = "1"
# or gpui-kit = { version = "1", features = ["gpui-fast"] } to select GPUI Fast backend
```

- 75+ components (forms, navigation, overlays, data display, editing, feedback, layout),
  semantic themes, sizes, Lucide icons, virtual lists, data table, markdown/HTML, charts,
  code editor, dock layout, AccessKit, headless UI integration tests, WASM support.
- **Three layers**: `gpui-component` (styled system), `gpui-base` (unstyled behavior/state/
  infrastructure), `gpui-shell` (JS extension runtime — we don't need).
- **Caveat:** gpui-component's default feature `gpui-pre` pulls upstream GPUI; `gpui-fast`
  selects the fork. Verify both compile with `gpui 0.3.0` and our custom overlay; don't mix
  `gpui` and `gpui-kit` types accidentally (gpui-kit re-exports).
- Skills for AI coding agents exist: `npx skills add longbridge/gpui-kit` (`gpui-kit`,
  `gpui-kit-design-guides`). Could be useful for implementation agents; review before use.

**Recommendation:** Stage 1 spike both:
1. raw `gpui 0.3` capsule + overlay to learn mechanics;
2. `gpui-kit 1` for settings/forms/lists (fast path to polish).
Pick one for main UI; avoid mixing two component systems. Record decision.

## 4. Gaps & how we fill them (not in GPUI core)

GPUI is a framework, not a full desktop app toolkit. Checklist:

| Need | GPUI status | Plan |
|---|---|---|
| Frameless/transparent capsule | `WindowOptions` + `WindowKind::PopUp` / normal window; `window_background` transparent; `titlebar` options; drag region (`window_movable` example) | Use; test on COSMIC Wayland (fractional scaling caveats) |
| Click-through full-screen overlay | Wayland `layer_shell` example: transparent, `KeyboardInteractivity::None`, anchors; X11 override-redirect/passthrough not built-in | Build overlay window + test; on X11 set empty input shape (x11rb crate) or accept click-through behavior; macOS `ignoresMouseEvents` via objc2/cocoa if needed |
| Global hotkey | Not in GPUI; keybindings are in-app only | Linux COSMIC: no GlobalShortcuts portal → add a compositor shortcut (COSMIC Settings → Shortcuts → Custom) that runs `sky --toggle`; app listens on a Unix domain socket and toggles. X11: `global-hotkey 0.11` (supports X11/Win/macOS only). macOS: `global-hotkey 0.11` (main thread event loop) |
| Tray / menu bar | Not in GPUI | Linux: `ksni 0.3.9` (StatusNotifierItem; COSMIC panel supports SNI) or `tray-icon 0.28`; macOS: `tray-icon 0.28` or native NSStatusItem via objc2. Defer if Stage 1 tight — CLI/hotkey works |
| Capture/screenshot | `screen-capture` feature removed in newer GPUI; not enough on Linux Wayland | Our `sky-platform` using portals (ashpd) / X11; macOS ScreenCaptureKit or `scap` 0.0.8 / `xcap 0.10.1` (verify Wayland) |
| Input simulation | None | `enigo 0.6.1` (Linux X11 default; Wayland/libei experimental; macOS/Windows) + `ashpd 0.14.3` portal RemoteDesktop for COSMIC; xdotool fallback |
| Clipboard | GPUI has clipboard support for text; images via `arboard 3.7` | Use GPUI/arboard; `copy_region` writes image |
| Notifications | GPUI example `system_notifications` (GPUI has notification API) | Use for alarms/errors if needed; keep non-proactive rule |
| System permissions | None | Our platform code: macOS TCC checks (objc2/core-foundation), portal consent on Linux |
| Audio | None | `cpal 0.18.2`, `rodio 0.23` in `sky-speech` |
| Single instance / IPC | None | Unix domain socket in runtime dir (`$XDG_RUNTIME_DIR/sky.sock`), `--toggle/--stop/--quit` flags; macOS/Linux same |
| Persistence/settings | None | JSON/TOML via serde in config dir; SQLite later if day-data feature returns |

## 5. Linux (COSMIC) caveats to test in Stage 1

- **Wayland vs XWayland**: GPUI will connect to Wayland because `WAYLAND_DISPLAY` is set.
  Test window placement, always-on-top (`WindowKind::PopUp`?), focus behavior, drag via
  `window_movable`, transparent background, and layer-shell overlay on `cosmic-comp`.
  Not all compositors support every protocol; GPUI docs warn fractional scaling needs extra
  protocols.
- **Global shortcut**: COSMIC's portal exposes no GlobalShortcuts. Either user-configured
  COSMIC shortcut runs `sky --toggle` or app uses X11 grab if running under X11. Document
  this clearly in onboarding (a normal pattern on GNOME/COSMIC/Hyprland too).
- **Overlay input/click-through**: verify layer-shell `KeyboardInteractivity::None` +
  transparent still lets clicks through on COSMIC; if not, fall back to region-limited
  overlay or X11 layer.
- **GPU/Vulkan**: box has Vulkan 1.3 loader + mesa-vulkan-drivers + NVIDIA driver; GPUI
  Linux uses wgpu/Vulkan. If NVIDIA Wayland issues appear (similar to WebKitGTK black
  window), test `WGPU_BACKEND=vulkan`/`__GLX_VENDOR_LIBRARY_NAME` etc. and record; GPUI
  should behave better than WebKitGTK. Also test X11 backend (`WAYLAND_DISPLAY=
  unset` or `gpui_platform` x11-only build) if Wayland window issues block.
- **Missing dev packages** (must install): `libxkbcommon-x11-dev`, `libxcb-randr0-dev`,
  `libxcb-xfixes0-dev`, `libx11-xcb-dev`.
- **Optional calloop/khronos-egl patches** from GPUI README for Linux event-loop starvation
  and EGL failure panic: consider adding to root `Cargo.toml` if symptoms appear:
  `calloop = { git = "https://github.com/zed-industries/calloop", rev = "3759371..." }`,
  `khronos-egl = { git = "https://github.com/zed-industries/khronos-egl", rev = "42214b3..." }`.

## 6. macOS caveats

- Full Xcode needed for `metal`/`metallib` shader build; `xcode-select --switch` and accept
  license; `xcrun --sdk macosx metal --version`. Standalone Command Line Tools aren't enough.
- Enable `font-kit` feature on `gpui_platform`; without it text lays out but glyphs don't draw.
- `runtime_shaders` feature compiles shaders at renderer start if `metal`/`metallib` build
  is inconvenient; still requires a working build toolchain + Metal runtime.
- TCC permissions: Accessibility + Screen Recording + Microphone. App must be signed/bundled
  with usage strings in Info.plist (`NSMicrophoneUsageDescription`, etc.); during dev,
  terminal/IDE inherits permissions — test the bundled `.app` in Stage 7.
- Menu bar / Dock behavior, hide from Dock (accessory activation policy) if we want menu-bar-
  only agent; test later.

## 7. Risks and mitigations

| Risk | Mitigation |
|---|---|
| GPUI pre-1.0 API churn | Pin exact versions in `Cargo.toml` + commit `Cargo.lock`; read `docs/src/reference/migrations.md` and release notes; isolate GPUI-specific code in `sky-app` |
| Docs site is a JS SPA (curl gets homepage) | Docs source lives in `gpui/docs/src/**` on GitHub; examples in `crates/gpui/examples/`; `cargo doc -p gpui` locally |
| Huge dependency/build times | Expected for first compile (wgpu, cosmic-text, etc.); use `cargo check` iteratively; keep workspace small; release profile LTO/codegen-units as in hinata if size matters |
| Missing tray/hotkey/overlay platform features | Thin platform helper crates (`ksni`, `tray-icon`, `global-hotkey`, `ashpd`, `x11rb`) as above; don't fork GPUI unless necessary |
| Custom widget polish takes time | Use `gpui-kit`/`gpui-component` for settings/forms/lists; custom-render only capsule, waveform, overlay marks, review sheet |
| Accessibility/IME edge cases (Persian RTL in GPUI input) | Test early with FA text; GPUI uses cosmic-text/Pargon? Check RTL/shaping in Stage 6; if incomplete, consider dedicated text input element or report upstream; keep labels dir-aware |
| Build breaks on one OS | CI/checklist per platform: `cargo check` on Linux and macOS in Stage 1/7; don't use `cfg` variants without testing both |

## 8. Learning path (for us, not just the agent)

1. Run `hello_world` example → edit styling/hover/click → understand `Render` + `cx.notify()`.
2. Read docs concepts: views-elements, entities, contexts, actions, async, focus, testing.
3. Run `animation`, `painting`, `input`, `popover`, `layer_shell`, `a11y`, `testing`
   examples; modify each.
4. Build the capsule: borderless window, input field, submit action, state machine
   (Idle/Listening/Thinking/Speaking), waveform animation; use `test-support` window tests.
5. Build overlay: transparent layer-shell window; draw labels/boxes/lines; clear; test on
   COSMIC; then click-through/input shape.
6. Build review sheet: modal/popover with focus trap, keyboard approve/cancel, AccessKit.
7. Settings: `gpui-kit` components or custom; model profile picker + progress + licenses.
8. Performance pass: use GPUI inspector, `paths_bench`/tests, check no unnecessary
   `cx.notify()`, virtualized lists (`uniform_list`) for history, cache images.

## 9. Alternative frameworks (evaluated, not chosen)

| Framework | Why not for `sky` |
|---|---|
| Tauri 2 + WebView (hinata) | WebKitGTK release black window on this NVIDIA/Wayland box; web stack memory; JS/TS + Rust split; we want native GPUI learning/good UI control |
| Electron (Opensky) | Huge binary/RAM, Chromium; slow overlay baseline 7.7 ms DOM; okay but not what we want to learn |
| Slint / Iced / egui / Dioxus | Viable, but GPUI has Zed production pedigree, GPU rendering, Tailwind-like ergonomics, AccessKit, active ecosystem, and is explicitly the user's preference |
| Native per-OS (AppKit/WinUI/GTK4) | Three codebases; not cross-platform learning goal |

## Sources (fetched 2026-12-16)

- https://www.gpui.rs/ (homepage, examples)
- https://github.com/zed-industries/gpui (README, AGENTS.md, docs/src/**, examples, release notes)
- https://crates.io/api/v1/crates/gpui (0.3.0, 2026-12-09) and gpui_platform
- https://github.com/longbridge/gpui-kit README; crates.io gpui-component 1.0.0 (2026-12-14),
  gpui-kit 1.0.0, gpui-fast 0.1.23
- GPUI docs: `installation.md`, `quick-start.md`, `examples.md`, `platforms/linux.md`,
  `platforms/macos.md`, `troubleshooting.md`, `app/accessibility.md`, concepts pages.
- CI linux deps: `.github/actions/linux-deps/action.yml`.
