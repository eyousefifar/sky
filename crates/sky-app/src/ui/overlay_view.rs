//! Transparent click-through overlay view (Wayland layer-shell on Linux
//! COSMIC, transparent borderless fallback elsewhere). Renders labels, boxes
//! and lines from `OverlayState`; never takes input.

use crate::state::overlay::{clamp_label_pill, Mark};
use crate::store::AppStore;
use crate::ui::theme::Theme;
use gpui::prelude::*;
use gpui::{div, px, rgba, IntoElement, ParentElement, Render, Styled, Subscription, Window};
use sky_core::is_rtl_text;

pub struct OverlayRoot {
    pub store: gpui::Entity<AppStore>,
    input_region_cleared: bool,
    _subscription: Subscription,
}

impl OverlayRoot {
    pub fn new(store: gpui::Entity<AppStore>, cx: &mut gpui::Context<Self>) -> Self {
        let subscription = cx.observe(&store, |_, _, cx| cx.notify());
        Self {
            store,
            input_region_cleared: false,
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
        let store = self.store.read(cx);
        let appearance = store.settings.appearance;
        let marks: Vec<Mark> = store.overlay.marks().to_vec();
        let theme = Theme::resolve(appearance, window.appearance());
        let vp = window.viewport_size();
        let vw = f32::from(vp.width).max(1.0);
        let vh = f32::from(vp.height).max(1.0);

        let children: Vec<gpui::AnyElement> = marks
            .into_iter()
            .map(|mark| match mark {
                Mark::Label { text, x, y } => {
                    let rtl = is_rtl_text(&text);
                    let (ax, ay, px_x, px_y, pw, ph) = clamp_label_pill(&text, x, y, vw, vh);
                    // Anchor marker dot at the normalized point + clamped pill.
                    let dot_left = ax - px_x - 4.0;
                    let dot_top = ay - px_y - 4.0;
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
                                .left(px(dot_left))
                                .top(px(dot_top))
                                .size(px(8.))
                                .rounded_full()
                                .bg(theme.accent)
                                .border_1()
                                .border_color(theme.overlay_text),
                        )
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .bg(theme.overlay_pill)
                                .flex()
                                .items_center()
                                .justify_center()
                                .px(px(10.))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.overlay_text)
                                        .when(rtl, |el| el.text_right())
                                        .child(text),
                                ),
                        )
                        .into_any_element()
                }
                Mark::Box(b) => {
                    let left = b.x.clamp(0.0, 1000.0) / 1000.0 * vw;
                    let top = b.y.clamp(0.0, 1000.0) / 1000.0 * vh;
                    let width = (b.w / 1000.0 * vw).max(4.0);
                    let height = (b.h / 1000.0 * vh).max(4.0);
                    div()
                        .id(("overlay-box", left as u32 ^ (top as u32) << 8))
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(8.))
                        .border_2()
                        .border_color(theme.accent)
                        .bg(rgba(0x2F7BFF1F))
                        .children(b.text.map(|text| {
                            div()
                                .absolute()
                                .left(px(4.))
                                .top(px(-22.))
                                .px(px(6.))
                                .h(px(20.))
                                .rounded(px(6.))
                                .bg(theme.overlay_pill)
                                .text_size(px(11.))
                                .text_color(theme.overlay_text)
                                .child(text)
                        }))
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
                    // Prototype: stroke bounding band; diagonal stroke via canvas
                    // is a documented refinement.
                    div()
                        .id(("overlay-line", left as u32 ^ (top as u32) << 8))
                        .absolute()
                        .left(px(left))
                        .top(px(if (y2 - y1).abs() < 2.0 { y1 } else { top }))
                        .w(px(width))
                        .h(px(height.min(6.0)))
                        .bg(theme.accent)
                        .rounded(px(2.))
                        .into_any_element()
                }
            })
            .collect();

        // Anchor dot for labels is drawn as part of the same loop result via
        // extra children below (kept simple: label pills have an accent edge).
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
    use crate::services::{EventQueue, LocalModelBackend, LocalModelHttpBackend, ModelBackend};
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
        let backend: Arc<dyn crate::services::AssistantBackend> =
            Arc::new(LocalModelHttpBackend::with_port(1, "linux_fast"));
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-gpui-overlay-no-models"),
        ));
        let store_entity = cx.new(|_| {
            AppStore::new(
                settings,
                std::env::temp_dir().join("sky-overlay-test.json"),
                models,
                driver as Arc<dyn PlatformDriver>,
                backend,
                model_backend,
                EventQueue::new(),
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
        });
        // Theme resolves for both appearances without panicking.
        let _ = Theme::from_dark(true);
        let _ = Theme::from_dark(false);
    }
}
