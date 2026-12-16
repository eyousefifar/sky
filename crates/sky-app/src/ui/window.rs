//! Window creation, layout sync and show/hide (close/reopen) for the bar and
//! the click-through overlay.

use crate::services::log::log_event;
use crate::store::AppStore;
use crate::ui::overlay_view::OverlayRoot;
use crate::ui::root_view::SkyRoot;
use gpui::{
    point, px, size, App, AppContext, Bounds, Entity, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions,
};
use sky_core::Settings;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
pub struct WindowState {
    pub bar: Option<WindowHandle<SkyRoot>>,
    pub overlay: Option<WindowHandle<OverlayRoot>>,
}

pub type SharedWindowState = Rc<RefCell<WindowState>>;

pub fn shared_window_state() -> SharedWindowState {
    Rc::new(RefCell::new(WindowState::default()))
}

fn display_bounds(cx: &App) -> Bounds<gpui::Pixels> {
    cx.primary_display()
        .map(|d| d.bounds())
        .unwrap_or_else(|| Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1920.), px(1080.)),
        })
}

pub fn bar_window_options(settings: &Settings, desired: (f32, f32), cx: &App) -> WindowOptions {
    let display = display_bounds(cx);
    let dw = f32::from(display.size.width);
    let dh = f32::from(display.size.height);
    let ox = f32::from(display.origin.x);
    let oy = f32::from(display.origin.y);
    let (w, h) = desired;
    // Clamp remembered position inside the primary display; default top-center.
    let x = match settings.window_x {
        Some(x) => (x as f32).clamp(ox, (ox + dw - w).max(ox)),
        None => ox + ((dw - w) / 2.0).max(0.0),
    };
    let y = match settings.window_y {
        Some(y) => (y as f32).clamp(oy, (oy + dh - h).max(oy)),
        None => oy + 12.0,
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        })),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        is_minimizable: true,
        app_id: Some("sky".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
fn wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn overlay_window_options(cx: &App) -> WindowOptions {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    let display = display_bounds(cx);
    if wayland_session() {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: display.size,
            })),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "sky-overlay".into(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::LEFT,
                margin: None,
                exclusive_zone: Some(px(0.)),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            app_id: Some("sky-overlay".into()),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        }
    } else {
        overlay_fallback_window_options(cx)
    }
}

#[cfg(not(target_os = "linux"))]
pub fn overlay_window_options(cx: &App) -> WindowOptions {
    overlay_fallback_window_options(cx)
}

pub fn overlay_fallback_window_options(cx: &App) -> WindowOptions {
    let display = display_bounds(cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(0.), px(0.)),
            size: display.size,
        })),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("sky-overlay".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// Open (or re-open) the bar window. The root view is bound to the shared
/// store so hiding via close + reopening preserves history/settings.
pub fn open_bar_window(cx: &mut App, store: &Entity<AppStore>, wm: &SharedWindowState) {
    let (settings, desired) = {
        let s = store.read(cx);
        (s.settings.clone(), s.desired_window_size())
    };
    let options = bar_window_options(&settings, desired, cx);
    let store_for_view = store.clone();
    let wm_for_view = wm.clone();
    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| SkyRoot::new(window, cx, store_for_view, Some(wm_for_view)))
    });
    let wm_for_handle = wm.clone();
    cx.spawn(async move |cx| match opening.await {
        Ok(handle) => {
            cx.update(|cx| {
                wm_for_handle.borrow_mut().bar = Some(handle);
                log_event("window_open", serde_json::json!({"window": "bar"}));
                cx.refresh_windows();
            });
        }
        Err(err) => {
            log_event(
                "window_error",
                serde_json::json!({"window": "bar", "error": err.to_string()}),
            );
        }
    })
    .detach();
}

/// Close the bar window (hide). Reopening happens on the next Show/Toggle.
pub fn hide_bar_window(cx: &mut App, wm: &SharedWindowState) {
    let handle = wm.borrow_mut().bar.take();
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_root, window, _cx| {
            window.remove_window();
        });
    }
}

/// Open the transparent overlay window (layer-shell on COSMIC Wayland).
pub fn open_overlay_window(cx: &mut App, store: &Entity<AppStore>, wm: &SharedWindowState) {
    let options = overlay_window_options(cx);
    let store_for_view = store.clone();
    let opening = cx.open_window(options, move |_window, cx| {
        cx.new(|cx| OverlayRoot::new(store_for_view, cx))
    });
    let wm_for_handle = wm.clone();
    let store_for_fallback = store.clone();
    cx.spawn(async move |cx| {
        match opening.await {
            Ok(handle) => {
                cx.update(|_cx| {
                    wm_for_handle.borrow_mut().overlay = Some(handle);
                    log_event("window_open", serde_json::json!({"window": "overlay"}));
                });
            }
            Err(err) => {
                log_event(
                    "window_error",
                    serde_json::json!({"window": "overlay", "error": err.to_string(), "fallback": true}),
                );
                // Layer-shell unsupported: open a transparent borderless
                // fallback window (click-through is not guaranteed on X11).
                let fallback = cx.update(|cx| {
                    overlay_fallback_window_options(cx)
                });
                let fallback_store = store_for_fallback;
                let fallback_open = cx.update(|cx| {
                    cx.open_window(fallback, move |_window, cx| {
                        cx.new(|cx| OverlayRoot::new(fallback_store, cx))
                    })
                });
                match fallback_open.await {
                    Ok(handle) => {
                        cx.update(|_cx| {
                            wm_for_handle.borrow_mut().overlay = Some(handle);
                        });
                    }
                    Err(e) => log_event(
                        "window_error",
                        serde_json::json!({"window": "overlay_fallback", "error": e.to_string()}),
                    ),
                }
            }
        }
    })
    .detach();
}

/// Keep the bar window size and focus in sync with store state after events.
pub fn sync_bar_window(cx: &mut App, wm: &SharedWindowState, store: &Entity<AppStore>) {
    let handle = wm.borrow().bar;
    if let Some(handle) = handle {
        let _ = handle.update(cx, |root, window, cx| {
            root.store = store.clone();
            root.sync_window_layout(window, cx);
            cx.notify();
        });
    }
}

/// Show the bar, reopening the window if it was hidden.
pub fn show_bar_window(cx: &mut App, store: &Entity<AppStore>, wm: &SharedWindowState) {
    let has_live_bar = wm
        .borrow()
        .bar
        .as_ref()
        .map(|h| h.update(cx, |_, _, _| ()).is_ok())
        .unwrap_or(false);
    if !has_live_bar {
        wm.borrow_mut().bar = None;
        open_bar_window(cx, store, wm);
    } else if let Some(handle) = wm.borrow().bar {
        let _ = handle.update(cx, |_root, window, cx| {
            window.activate_window();
            cx.notify();
        });
    }
    cx.activate(true);
}

/// Toggle visibility: hide when a live bar exists, otherwise show.
pub fn toggle_bar_window(cx: &mut App, store: &Entity<AppStore>, wm: &SharedWindowState) {
    let live = wm
        .borrow()
        .bar
        .as_ref()
        .map(|h| h.update(cx, |_, _, _| ()).is_ok())
        .unwrap_or(false);
    if live {
        store.update(cx, |s, cx| s.set_window_hidden_state(cx));
        hide_bar_window(cx, wm);
    } else {
        wm.borrow_mut().bar = None;
        open_bar_window(cx, store, wm);
        cx.activate(true);
    }
}
