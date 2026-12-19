//! Small vector-like marks built from flat GPUI primitives (no bitmap/emoji
//! dependence): the sky reticle mark, mic, sliders and status dots.

use super::theme::Theme;
use gpui::{div, px, AnyElement, IntoElement, ParentElement, Rgba, Styled};

/// sky's own mark: a squircle tile with a tidal ring and solar center dot,
/// echoing the reticle in the README banner.
pub fn brand_mark(theme: Theme, size: f32) -> AnyElement {
    let ring = (size * 0.54).max(10.0);
    let dot = (size * 0.22).max(4.0);
    div()
        .size(px(size))
        .rounded(px(size * 0.32))
        .bg(theme.surface_raised)
        .border_1()
        .border_color(theme.border_strong)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(ring))
                .rounded_full()
                .border_1()
                .border_color(theme.accent_2)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(dot)).rounded_full().bg(theme.accent)),
        )
        .into_any_element()
}

/// Minimal microphone: capsule, cradle line, stem.
pub fn mic_icon(color: Rgba) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(div().w(px(6.)).h(px(10.)).rounded(px(3.)).bg(color))
        .child(
            div()
                .mt(px(1.5))
                .w(px(11.))
                .h(px(1.5))
                .rounded_full()
                .bg(color),
        )
        .child(div().w(px(1.5)).h(px(3.)).bg(color))
        .into_any_element()
}

/// Three-line slider/tuning icon for Settings (no platform-dependent glyph).
pub fn sliders_icon(theme: Theme, color: Rgba) -> AnyElement {
    let knob = |left: f32| {
        div()
            .size(px(3.5))
            .rounded_full()
            .bg(color)
            .absolute()
            .left(px(left))
            .top(px(1.25))
    };
    let line = |left: Option<f32>| {
        let mut row = div().relative().w(px(15.)).h(px(6.)).child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(2.25))
                .w_full()
                .h(px(1.5))
                .rounded_full()
                .bg(theme.subtle),
        );
        if let Some(left) = left {
            row = row.child(knob(left));
        }
        row
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(1.0))
        .child(line(Some(2.0)))
        .child(line(Some(8.5)))
        .child(line(Some(4.5)))
        .into_any_element()
}

/// Small status dot with a soft halo ring for online/offline/listening states.
pub fn status_dot(color: Rgba, size: f32) -> AnyElement {
    div()
        .size(px(size))
        .rounded_full()
        .bg(color)
        .into_any_element()
}

/// Rounded stop square used inside stop buttons.
pub fn stop_square(color: Rgba, size: f32) -> AnyElement {
    div()
        .size(px(size))
        .rounded(px(2.0))
        .bg(color)
        .into_any_element()
}
