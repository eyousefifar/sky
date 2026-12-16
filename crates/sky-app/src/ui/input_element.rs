//! Single-line text input element and IME/text-input plumbing.
//!
//! Adapted from GPUI 0.3's `examples/input.rs` (Apache-2.0, zed-industries/gpui)
//! with attribution; simplified to a single-line input hosted by `SkyRoot`.

use gpui::{
    fill, point, px, relative, rgba, Element, ElementId, ElementInputHandler, Entity,
    GlobalElementId, InspectorElementId, LayoutId, PaintQuad, Pixels, ShapedLine, Style, TextAlign,
    TextRun, UnderlineStyle, Window,
};
use sky_core::is_rtl_text;

use super::root_view::SkyRoot;
use super::theme::Theme;

pub struct TextElement {
    pub root: Entity<SkyRoot>,
    pub theme: Theme,
}

pub struct PrepaintState {
    pub line: Option<ShapedLine>,
    pub cursor: Option<PaintQuad>,
    pub selection: Option<PaintQuad>,
    pub rtl: bool,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Self::PrepaintState {
        let root = self.root.read(cx);
        let content = root.content().to_string();
        let selected_range = root.selected_range().clone();
        let cursor = root.cursor_offset();
        let marked_range = root.marked_range().cloned();
        let placeholder = root.placeholder_text(cx);
        let text_style = window.text_style();
        let (display_text, text_color) = if content.is_empty() {
            (placeholder, self.theme.muted)
        } else {
            (content, self.theme.text)
        };
        let run = TextRun {
            len: display_text.len(),
            font: text_style.font(),
            color: text_color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked) = marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked.end.saturating_sub(marked.start),
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len().saturating_sub(marked.end),
                    ..run
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect()
        } else {
            vec![run]
        };
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let display_len = display_text.len();
        let rtl = is_rtl_text(&display_text);
        let line = window
            .text_system()
            .shape_line(display_text.into(), font_size, &runs, None);
        // RTL text is right-aligned within the input box; keep cursor and
        // selection geometry in the same coordinate space as the painted line.
        let align_offset = if rtl {
            (bounds.size.width - line.width()).max(px(0.0))
        } else {
            px(0.0)
        };
        let cursor_x = align_offset + line.x_for_index(cursor.min(display_len));
        let (selection, cursor_quad) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    gpui::Bounds::new(
                        point(bounds.left() + cursor_x, bounds.top() + px(2.)),
                        gpui::size(px(2.), bounds.bottom() - bounds.top() - px(4.)),
                    ),
                    self.theme.accent,
                )),
            )
        } else {
            let start_x = align_offset + line.x_for_index(selected_range.start.min(display_len));
            let end_x = align_offset + line.x_for_index(selected_range.end.min(display_len));
            (
                Some(fill(
                    gpui::Bounds::from_corners(
                        point(bounds.left() + start_x, bounds.top()),
                        point(bounds.left() + end_x, bounds.bottom()),
                    ),
                    rgba(0x2F7BFF40),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            cursor: cursor_quad,
            selection,
            rtl,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let focus_handle = self.root.read(cx).focus_handle();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.root.clone()),
            cx,
        );
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }
        let line = prepaint.line.take().expect("line prepainted");
        let align_offset = if prepaint.rtl {
            (bounds.size.width - line.width()).max(px(0.0))
        } else {
            px(0.0)
        };
        line.paint(
            point(bounds.origin.x + align_offset, bounds.origin.y),
            window.line_height(),
            TextAlign::Left,
            None,
            window,
            cx,
        )
        .ok();
        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }
        let line_for_store = line.clone();
        self.root.update(cx, |root, _cx| {
            root.set_input_layout(line_for_store, bounds);
        });
    }
}
