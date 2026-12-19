//! Transparent click-through overlay view (Wayland layer-shell on Linux
//! COSMIC, transparent borderless fallback elsewhere). Renders labels, boxes,
//! lines and point markers from `OverlayState`; never takes input.
//!
//! Timing hooks: `OverlayRoot::render` records submit→render latency in
//! `OverlayPaintMetrics::last_render_latency_us` and schedules a window
//! next-frame callback that records submit→next-frame-presented latency in
//! `last_paint_latency_us`. Both emit structured `overlay_render` /
//! `overlay_paint` log events (latency fields, no pixels/text).

use crate::services::log::log_event;
use crate::state::overlay::{
    clamp_label_pill, wrapped_label_lines, Mark, OverlayPaintMetrics, LABEL_MAX_LINES,
};
use crate::store::AppStore;
use crate::ui::theme::Theme;
use gpui::prelude::*;
use gpui::{
    div, px, rgba, AnyElement, IntoElement, ParentElement, Render, Styled, Subscription, Window,
};
use sky_core::is_rtl_text;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

pub struct OverlayRoot {
    pub store: gpui::Entity<AppStore>,
    paint_metrics: Rc<RefCell<OverlayPaintMetrics>>,
    input_region_cleared: bool,
    last_rendered_generation: u64,
    _subscription: Subscription,
}

impl OverlayRoot {
    pub fn new(store: gpui::Entity<AppStore>, cx: &mut gpui::Context<Self>) -> Self {
        let subscription = cx.observe(&store, |_, _, cx| cx.notify());
        let paint_metrics = store.read_with(cx, |s, _| s.overlay_paint.clone());
        Self {
            store,
            paint_metrics,
            input_region_cleared: false,
            last_rendered_generation: 0,
            _subscription: subscription,
        }
    }
}

impl Render for OverlayRoot {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        if !self.input_region_cleared {
            // Empty input region: pointer clicks pass through to the desktop.
            // Implemented for Wayland layer-shell in GPUI; no-op on platforms
            // that don't support it (documented limitation for X11 fallback).
            window.set_input_region(Some(&[]));
            self.input_region_cleared = true;
        }
        let metrics = self.paint_metrics.clone();
        let store = self.store.read(cx);
        let appearance = store.settings.appearance;
        let generation = store.overlay.generation();
        let submit_at = store.overlay.submit_at();
        let marks: Vec<Mark> = store.overlay.marks().to_vec();
        let theme = Theme::resolve(appearance, window.appearance());
        let vp = window.viewport_size();
        let vw = f32::from(vp.width).max(1.0);
        let vh = f32::from(vp.height).max(1.0);

        if !marks.is_empty() && generation != self.last_rendered_generation {
            if let Some(submit_at) = submit_at {
                self.last_rendered_generation = generation;
                let render_latency = metrics
                    .borrow_mut()
                    .record_render(submit_at, Instant::now());
                log_event(
                    "overlay_render",
                    serde_json::json!({
                        "generation": generation,
                        "render_latency_us": render_latency,
                    }),
                );
                let paint_metrics = metrics.clone();
                window.on_next_frame(move |_, _| {
                    let paint_latency = paint_metrics
                        .borrow_mut()
                        .record_paint(submit_at, Instant::now());
                    log_event(
                        "overlay_paint",
                        serde_json::json!({
                            "generation": generation,
                            "paint_latency_us": paint_latency,
                        }),
                    );
                });
            }
        }

        // Renders label text inside a pill with RTL-aware alignment and
        // bounded wrapping. `width` is the final clamped pill width.
        let pill_text = |text: String, width: f32, theme: Theme| -> AnyElement {
            let rtl = is_rtl_text(&text);
            let lines = wrapped_label_lines(&text, width);
            div()
                .w_full()
                .text_size(px(13.))
                .line_height(px(17.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.overlay_text)
                .when(rtl, |el| el.text_right())
                .when(!rtl && lines == 1, |el| el.text_center())
                .line_clamp(LABEL_MAX_LINES)
                .child(text)
                .into_any_element()
        };

        let children: Vec<gpui::AnyElement> = marks
            .into_iter()
            .map(|mark| match mark {
                Mark::Label { text, x, y } => {
                    let rtl = is_rtl_text(&text);
                    let (ax, ay, px_x, px_y, pw, ph) = clamp_label_pill(&text, x, y, vw, vh);
                    let lines = wrapped_label_lines(&text, pw);
                    // Anchor marker dot at the normalized point + clamped pill.
                    let dot_left = ax - px_x - 4.0;
                    let dot_top = ay - px_y - 4.0;
                    let text_el = pill_text(text, pw, theme);
                    div()
                        .id(("overlay-label", x as u32 ^ (y as u32) << 8))
                        .absolute()
                        .left(px(px_x))
                        .top(px(px_y))
                        .w(px(pw))
                        .h(px(ph))
                        .child(
                            div()
                                .absolute()
                                .left(px(dot_left - 1.0))
                                .top(px(dot_top - 1.0))
                                .size(px(10.))
                                .rounded_full()
                                .bg(theme.accent)
                                .border_2()
                                .border_color(theme.overlay_pill),
                        )
                        .child(
                            div()
                                .size_full()
                                .when(lines == 1, |el| el.rounded_full())
                                .when(lines > 1, |el| el.rounded(px(12.)))
                                .bg(theme.overlay_pill)
                                .border_1()
                                .border_color(theme.overlay_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .px(px(10.))
                                .py(px(4.))
                                .overflow_hidden()
                                .when(rtl, |el| el.text_right())
                                .child(text_el),
                        )
                        .into_any_element()
                }
                Mark::Box(b) => {
                    let left = b.x.clamp(0.0, 1000.0) / 1000.0 * vw;
                    let top = b.y.clamp(0.0, 1000.0) / 1000.0 * vh;
                    let width = (b.w / 1000.0 * vw).max(4.0);
                    let height = (b.h / 1000.0 * vh).max(4.0);
                    let box_label = b.text.map(|text| {
                        let (_, _, lx, ly, pw, ph) = clamp_label_pill(&text, b.x, b.y, vw, vh);
                        let lines = wrapped_label_lines(&text, pw);
                        let text_el = pill_text(text, pw, theme);
                        div()
                            .absolute()
                            .left(px(lx - left))
                            .top(px(ly - top))
                            .w(px(pw))
                            .h(px(ph))
                            .when(lines == 1, |el| el.rounded_full())
                            .when(lines > 1, |el| el.rounded(px(12.)))
                            .bg(theme.overlay_pill)
                            .border_1()
                            .border_color(theme.overlay_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(8.))
                            .py(px(2.))
                            .overflow_hidden()
                            .child(text_el)
                    });
                    div()
                        .id(("overlay-box", left as u32 ^ (top as u32) << 8))
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(10.))
                        .border_2()
                        .border_color(theme.accent)
                        .bg(theme.accent_soft)
                        .children(box_label)
                        .into_any_element()
                }
                Mark::Line(l) => {
                    let x1 = l.x.clamp(0.0, 1000.0) / 1000.0 * vw;
                    let y1 = l.y.clamp(0.0, 1000.0) / 1000.0 * vh;
                    let x2 = (l.x + l.w).clamp(0.0, 1000.0) / 1000.0 * vw;
                    let y2 = (l.y + l.h).clamp(0.0, 1000.0) / 1000.0 * vh;
                    let left = x1.min(x2);
                    let top = y1.min(y2);
                    let width = (x2 - x1).abs().max(8.0);
                    let height = (y2 - y1).abs().max(2.0);
                    let line_top = if (y2 - y1).abs() < 2.0 { y1 } else { top };
                    let line_label = l.text.map(|text| {
                        let (_, _, lx, ly, pw, ph) = clamp_label_pill(&text, l.x, l.y, vw, vh);
                        let lines = wrapped_label_lines(&text, pw);
                        let text_el = pill_text(text, pw, theme);
                        div()
                            .absolute()
                            .left(px(lx - left))
                            .top(px(ly - line_top))
                            .w(px(pw))
                            .h(px(ph))
                            .when(lines == 1, |el| el.rounded_full())
                            .when(lines > 1, |el| el.rounded(px(12.)))
                            .bg(theme.overlay_pill)
                            .border_1()
                            .border_color(theme.overlay_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(8.))
                            .py(px(2.))
                            .overflow_hidden()
                            .child(text_el)
                    });
                    // Prototype: stroke bounding band; diagonal stroke via canvas
                    // is a documented refinement.
                    div()
                        .id(("overlay-line", left as u32 ^ (top as u32) << 8))
                        .absolute()
                        .left(px(left))
                        .top(px(line_top))
                        .w(px(width))
                        .h(px(height.min(5.0)))
                        .bg(theme.accent)
                        .rounded_full()
                        .children(line_label)
                        .into_any_element()
                }
                Mark::Point { x, y, label } => {
                    let dot_x = x.clamp(0.0, 1000.0) / 1000.0 * vw;
                    let dot_y = y.clamp(0.0, 1000.0) / 1000.0 * vh;
                    let dot = div()
                        .id(("overlay-point", x as u32 ^ (y as u32) << 8))
                        .absolute()
                        .left(px(dot_x - 9.0))
                        .top(px(dot_y - 9.0))
                        .size(px(18.))
                        .rounded_full()
                        .bg(theme.overlay_pill)
                        .border_2()
                        .border_color(theme.accent_2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(6.)).rounded_full().bg(theme.accent));
                    let pill = label.map(|text| {
                        let (_, _, px_x, px_y, pw, ph) = clamp_label_pill(&text, x, y, vw, vh);
                        let lines = wrapped_label_lines(&text, pw);
                        let text_el = pill_text(text, pw, theme);
                        div()
                            .id(("overlay-point-label", x as u32 ^ (y as u32) << 8))
                            .absolute()
                            .left(px(px_x))
                            .top(px(px_y))
                            .w(px(pw))
                            .h(px(ph))
                            .when(lines == 1, |el| el.rounded_full())
                            .when(lines > 1, |el| el.rounded(px(12.)))
                            .bg(theme.overlay_pill)
                            .border_1()
                            .border_color(theme.overlay_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(10.))
                            .py(px(4.))
                            .overflow_hidden()
                            .child(text_el)
                    });
                    div()
                        .id(("overlay-point-group", x as u32 ^ (y as u32) << 8))
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .size_full()
                        .child(dot)
                        .children(pill)
                        .into_any_element()
                }
            })
            .collect();

        div()
            .id("sky-overlay-root")
            .size_full()
            .relative()
            .bg(rgba(0x00000000))
            .overflow_hidden()
            .children(children)
    }
}

#[cfg(all(test, feature = "test-support"))]
mod gpui_tests {
    use super::*;
    use crate::services::{
        agent_settings, offline_agent_model, EventQueue, LocalModelBackend, ModelBackend,
        ModelInfo, SpeechService, TurnEngine, UiWake,
    };
    use crate::state::overlay::OverlayUpdate;
    use crate::store::AppStore;
    use crate::ui::theme::Theme;
    use gpui::{TestAppContext, VisualTestContext};
    use sky_core::{ModelsConfig, Settings};
    use sky_platform::{FakeDriver, PlatformDriver};
    use std::sync::Arc;

    #[gpui::test]
    async fn overlay_view_renders_label_mark_state(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let models = ModelsConfig::embedded().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let queue = EventQueue::new();
        let engine = TurnEngine::spawn(
            offline_agent_model(),
            driver.clone(),
            agent_settings(&settings),
            queue.clone(),
            UiWake::none(),
        );
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-gpui-overlay-no-models"),
        ));
        let speech = SpeechService::production(queue.clone(), UiWake::none());
        let store_entity = cx.new(|_| {
            AppStore::new(
                settings,
                std::env::temp_dir().join("sky-overlay-test.json"),
                models,
                driver as Arc<dyn PlatformDriver>,
                engine,
                ModelInfo {
                    configured: false,
                    label: "Local · linux_fast".into(),
                },
                model_backend,
                speech,
                queue,
            )
        });
        let store_for_view = store_entity.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), move |_window, cx| {
                    cx.new(|cx| OverlayRoot::new(store_for_view, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        store_entity.update(&mut cx, |s, cx| {
            s.overlay.record_submit(std::time::Instant::now());
            assert!(s
                .overlay
                .apply_action(&sky_core::Action::label("Hello"), std::time::Instant::now()));
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.overlay.marks().len(), 1);
            let crate::state::overlay::Mark::Label { text, x, y } = &s.overlay.marks()[0] else {
                panic!("expected label mark");
            };
            assert_eq!(text, "Hello");
            assert_eq!((*x, *y), (500.0, 400.0));
            let metrics = s.overlay_paint.borrow();
            assert!(
                metrics.last_render_latency_us.is_some(),
                "render timing hook should record real GPUI render latency"
            );
            assert_eq!(metrics.render_count, 1);
        });
        // Simulate the follow-up frame callback to record paint timing.
        let _ = window.update(&mut cx, |_, window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            let metrics = s.overlay_paint.borrow();
            assert!(
                metrics.last_paint_latency_us.is_some(),
                "paint timing hook should record next-frame latency"
            );
            assert!(metrics.paint_count >= 1);
        });
        let _ = Theme::from_dark(true);
        let _ = Theme::from_dark(false);
    }

    #[gpui::test]
    async fn overlay_records_callback_render_and_paint_timing_on_production_label(
        cx: &mut TestAppContext,
    ) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let models = ModelsConfig::embedded().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let queue = EventQueue::new();
        let engine = TurnEngine::spawn(
            offline_agent_model(),
            driver.clone(),
            agent_settings(&settings),
            queue.clone(),
            UiWake::none(),
        );
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-gpui-overlay-prod-no-models"),
        ));
        let speech = SpeechService::production(queue.clone(), UiWake::none());
        let store_entity = cx.new(|_| {
            AppStore::new(
                settings,
                std::env::temp_dir().join("sky-overlay-prod-test.json"),
                models,
                driver as Arc<dyn PlatformDriver>,
                engine,
                ModelInfo {
                    configured: false,
                    label: "Local · linux_fast".into(),
                },
                model_backend,
                speech,
                queue,
            )
        });
        let store_for_view = store_entity.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), move |_window, cx| {
                    cx.new(|cx| OverlayRoot::new(store_for_view, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        store_entity.update(&mut cx, |s, cx| {
            s.submit_text_no_cx("label Hello");
            cx.notify();
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        loop {
            store_entity.update(&mut cx, |s, cx| {
                s.pump_queue(Instant::now(), cx);
            });
            if store_entity.read_with(&cx, |s, _| s.completed_turns >= 1) {
                break;
            }
            assert!(Instant::now() < deadline, "production label turn timed out");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        cx.run_until_parked();
        let _ = window.update(&mut cx, |_, window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(
                s.overlay.marks()[0],
                crate::state::overlay::Mark::Label {
                    text: "Hello".into(),
                    x: 500.0,
                    y: 400.0
                }
            );
            assert!(s.overlay.last_callback_latency_us().is_some());
            let metrics = s.overlay_paint.borrow();
            assert!(metrics.last_render_latency_us.is_some());
            assert!(metrics.last_paint_latency_us.is_some());
        });
    }
    #[gpui::test]
    async fn overlay_renders_fa_rtl_wrapped_labels_box_and_point(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            language: sky_core::config::LanguageSetting::Fa,
            ..Default::default()
        };
        let models = ModelsConfig::embedded().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let queue = EventQueue::new();
        let engine = TurnEngine::spawn(
            offline_agent_model(),
            driver.clone(),
            agent_settings(&settings),
            queue.clone(),
            UiWake::none(),
        );
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-gpui-overlay-fa-no-models"),
        ));
        let speech = SpeechService::production(queue.clone(), UiWake::none());
        let store_entity = cx.new(|_| {
            AppStore::new(
                settings,
                std::env::temp_dir().join("sky-overlay-fa-test.json"),
                models,
                driver as Arc<dyn PlatformDriver>,
                engine,
                ModelInfo {
                    configured: false,
                    label: "Local · linux_fast".into(),
                },
                model_backend,
                speech,
                queue,
            )
        });
        let store_for_view = store_entity.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), move |_window, cx| {
                    cx.new(|cx| OverlayRoot::new(store_for_view, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        // Long RTL label near the bottom-right corner wraps and clamps.
        let long_fa = "این یک برچسب فارسی طولانی است که باید شکسته و داخل صفحه نگه داشته شود";
        store_entity.update(&mut cx, |s, cx| {
            let now = std::time::Instant::now();
            s.overlay.record_submit(now);
            assert!(s.overlay.apply_update(
                OverlayUpdate::Label {
                    text: long_fa.into(),
                    x: 1000.0,
                    y: 1000.0,
                },
                now,
                now,
            ));
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.overlay.marks().len(), 1);
            assert!(matches!(
                &s.overlay.marks()[0],
                Mark::Label { text, x, y } if text == long_fa && *x == 1000.0 && *y == 1000.0
            ));
            let metrics = s.overlay_paint.borrow();
            assert!(metrics.last_render_latency_us.is_some());
            assert!(metrics.render_count >= 1);
        });

        // Point with an RTL label.
        store_entity.update(&mut cx, |s, cx| {
            let now = std::time::Instant::now();
            assert!(s.overlay.apply_update(
                OverlayUpdate::Point {
                    x: 500.0,
                    y: 400.0,
                    label: Some("دکمه ذخیره".into()),
                },
                now,
                now,
            ));
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert!(matches!(
                &s.overlay.marks()[0],
                Mark::Point { label: Some(l), .. } if l == "دکمه ذخیره"
            ));
        });

        // Box and line labels render with RTL wrapping as well.
        store_entity.update(&mut cx, |s, cx| {
            let now = std::time::Instant::now();
            assert!(s.overlay.apply_update(
                OverlayUpdate::Box {
                    text: Some("ناحیه ذخیره".into()),
                    x: 10.0,
                    y: 10.0,
                    w: 200.0,
                    h: 100.0,
                },
                now,
                now,
            ));
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.update(&mut cx, |s, cx| {
            let now = std::time::Instant::now();
            assert!(s.overlay.apply_update(
                OverlayUpdate::Line {
                    text: Some("خط راهنما".into()),
                    x: 100.0,
                    y: 200.0,
                    w: 300.0,
                    h: 0.0,
                },
                now,
                now,
            ));
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert!(matches!(&s.overlay.marks()[0], Mark::Line(_)));
            let metrics = s.overlay_paint.borrow();
            assert!(metrics.render_count >= 4);
        });
        // Clearing the overlay removes all marks.
        store_entity.update(&mut cx, |s, cx| {
            s.overlay.clear();
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert!(s.overlay.marks().is_empty()));
    }
}
