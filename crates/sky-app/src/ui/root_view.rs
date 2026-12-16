//! Root GPUI view for the capsule bar, review sheet, settings and onboarding.
//! One window resizes between compact bar / expanded sheet / full settings.

use crate::i18n;
use crate::state::settings_state::{appearance_label, language_label, pointer_label};
use crate::state::{BarPhase, ReviewFocus};
use crate::store::{AppStore, ViewMode, ONBOARDING_STEPS, SETTINGS_ROW_BACK};
use crate::ui::actions::*;
use crate::ui::input_element::TextElement;
use crate::ui::theme::Theme;
use crate::ui::window::WindowState;
use gpui::prelude::*;
use gpui::{
    div, px, rgba, size, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity,
    EntityInputHandler, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, ShapedLine, SharedString, Styled,
    Subscription, UTF16Selection, Window,
};
use sky_core::is_rtl_text;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

pub struct SkyRoot {
    pub store: Entity<AppStore>,
    wm: Option<Rc<RefCell<WindowState>>>,
    focus_handle: FocusHandle,
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    last_view: ViewMode,
    _subscriptions: Vec<Subscription>,
}

impl SkyRoot {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        store: Entity<AppStore>,
        wm: Option<Rc<RefCell<WindowState>>>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let initial = store.read_with(cx, |s, _| (s.input_draft.clone(), s.view));
        let content: SharedString = initial.0.into();
        let observe_store = cx.observe(&store, |_, _, cx| cx.notify());
        let observe_bounds = cx.observe_window_bounds(window, |this, window, cx| {
            let bounds = window.bounds();
            let x = f32::from(bounds.origin.x).round() as i32;
            let y = f32::from(bounds.origin.y).round() as i32;
            this.store.update(cx, |s, _cx| {
                if s.settings.window_x != Some(x) || s.settings.window_y != Some(y) {
                    s.settings.window_x = Some(x);
                    s.settings.window_y = Some(y);
                    s.save_settings();
                }
            });
        });
        let subscriptions = vec![observe_store, observe_bounds];
        let view = initial.1;
        let (w, h) = store.read_with(cx, |s, _| s.desired_window_size());
        window.resize(size(px(w), px(h)));
        Self {
            store,
            wm,
            focus_handle,
            content,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            last_view: view,
            _subscriptions: subscriptions,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn selected_range(&self) -> &Range<usize> {
        &self.selected_range
    }

    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    pub fn marked_range(&self) -> Option<&Range<usize>> {
        self.marked_range.as_ref()
    }

    pub fn placeholder_text(&self, cx: &App) -> String {
        let lang = self.store.read(cx).language();
        i18n::placeholder(lang).to_string()
    }

    pub fn set_input_layout(&mut self, line: ShapedLine, bounds: Bounds<Pixels>) {
        self.last_layout = Some(line);
        self.last_bounds = Some(bounds);
    }

    fn set_content(&mut self, content: String, cx: &mut Context<Self>) {
        self.content = content.into();
        self.ensure_cursor_in_bounds();
        let content_string = self.content.to_string();
        self.store.update(cx, |store, _cx| {
            store.input_draft = content_string;
            store.bar.clear_escape_arm();
            store.history.reset_browse();
        });
        cx.notify();
    }

    fn ensure_cursor_in_bounds(&mut self) {
        let len = self.content.len();
        let start = self.selected_range.start.min(len);
        let end = self.selected_range.end.min(len);
        self.selected_range = start..end;
    }

    pub fn sync_window_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_layout(window, cx);
    }

    fn sync_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (w, h, view) = self.store.read_with(cx, |s, _| {
            let (w, h) = s.desired_window_size();
            (w, h, s.view)
        });
        let vp = window.viewport_size();
        let cw = f32::from(vp.width);
        let ch = f32::from(vp.height);
        if (cw - w).abs() > 0.5 || (ch - h).abs() > 0.5 {
            window.resize(size(px(w), px(h)));
        }
        if self.last_view != view || !self.focus_handle.is_focused(window) {
            self.last_view = view;
            self.focus_handle.focus(window, cx);
        }
    }

    // ------------------------------------------------------------------
    // Unicode/grapheme helpers (single-line; char boundaries)
    // ------------------------------------------------------------------

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.content.len());
        self.content[..offset]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.content.len());
        if offset >= self.content.len() {
            return self.content.len();
        }
        offset
            + self.content[offset..]
                .chars()
                .next()
                .map(|c| c.len_utf8())
                .unwrap_or(0)
    }

    fn move_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_range_internal(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len()).max(start);
        let mut content = String::with_capacity(self.content.len() + new_text.len());
        content.push_str(&self.content[..start]);
        content.push_str(new_text);
        content.push_str(&self.content[end..]);
        self.selected_range = start + new_text.len()..start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        self.set_content(content, cx);
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
    }

    // ------------------------------------------------------------------
    // Text input action handlers
    // ------------------------------------------------------------------

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.selected_range = prev..self.cursor_offset();
        }
        self.replace_range_internal(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.selected_range = self.cursor_offset()..next;
        }
        self.replace_range_internal(None, "", window, cx);
    }

    fn move_left(&mut self, _: &MoveLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn move_right(&mut self, _: &MoveRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let single_line = text.replace(['\n', '\r'], " ");
            self.replace_range_internal(None, &single_line, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let selected = self.content[self.selected_range.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(selected));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let selected = self.content[self.selected_range.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(selected));
            self.replace_range_internal(None, "", window, cx);
        }
    }

    fn history_prev(&mut self, _: &HistoryPrev, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.store.read_with(cx, |s, _| s.view);
        if view != ViewMode::Bar {
            return;
        }
        let current = self.content.to_string();
        let next = self.store.update(cx, |s, _| s.history.prev(&current));
        if let Some(text) = next {
            self.content = text.into();
            self.selected_range = self.content.len()..self.content.len();
            self.marked_range = None;
            self.store
                .update(cx, |s, _| s.input_draft = self.content.to_string());
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    fn history_next(&mut self, _: &HistoryNext, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.store.read_with(cx, |s, _| s.view);
        if view != ViewMode::Bar {
            return;
        }
        let next = self.store.update(cx, |s, _| s.history.next());
        if let Some(text) = next {
            self.content = text.into();
            self.selected_range = self.content.len()..self.content.len();
            self.marked_range = None;
            self.store
                .update(cx, |s, _| s.input_draft = self.content.to_string());
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    // ------------------------------------------------------------------
    // Submit / Escape / review / settings actions
    // ------------------------------------------------------------------

    fn on_submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        let (view, review_pending) = self
            .store
            .read_with(cx, |s, _| (s.view, s.review.is_pending()));
        match view {
            ViewMode::Settings => {
                self.store.update(cx, |s, cx| s.settings_activate(cx));
            }
            ViewMode::Onboarding => {
                let step = self.store.read_with(cx, |s, _| s.onboarding_step);
                self.store.update(cx, |s, cx| match step {
                    0 | 1 => s.onboarding_next(cx),
                    2 => {
                        s.onboarding_step = 3;
                        cx.notify();
                    }
                    3 => s.onboarding_finish(cx),
                    _ => {}
                });
            }
            ViewMode::Bar => {
                if review_pending {
                    self.store.update(cx, |s, cx| s.review_activate(cx));
                } else {
                    let text = self.content.trim().to_string();
                    if !text.is_empty() {
                        self.content = SharedString::default();
                        self.selected_range = 0..0;
                        self.marked_range = None;
                        window.notify_text_input_changed(&self.focus_handle);
                        self.store.update(cx, |s, cx| s.submit_text(&text, cx));
                    }
                }
            }
        }
        cx.notify();
        self.sync_layout(window, cx);
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.store.read_with(cx, |s, _| s.view);
        match view {
            ViewMode::Settings => {
                self.store.update(cx, |s, cx| s.close_settings(cx));
            }
            ViewMode::Onboarding => {
                let step = self.store.read_with(cx, |s, _| s.onboarding_step);
                if step == 0 {
                    self.store.update(cx, |s, cx| s.onboarding_skip(cx));
                } else {
                    self.store.update(cx, |s, cx| {
                        s.onboarding_back();
                        cx.notify();
                    });
                }
            }
            ViewMode::Bar => {
                let action = self
                    .store
                    .update(cx, |s, cx| s.handle_escape(Instant::now(), cx));
                if action == crate::state::EscAction::Hide {
                    if let Some(wm) = &self.wm {
                        wm.borrow_mut().bar = None;
                    }
                    window.remove_window();
                    return;
                }
            }
        }
        cx.notify();
        self.sync_layout(window, cx);
    }

    fn settings_up(&mut self, _: &SettingsUp, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.settings_up(cx));
        self.sync_layout(window, cx);
    }

    fn settings_down(&mut self, _: &SettingsDown, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.settings_down(cx));
        self.sync_layout(window, cx);
    }

    fn settings_left(&mut self, _: &SettingsLeft, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.store.read_with(cx, |s, _| s.view);
        if view == ViewMode::Onboarding {
            self.store.update(cx, |s, cx| {
                s.onboarding_back();
                cx.notify();
            });
        } else {
            self.store.update(cx, |s, cx| s.settings_left(-1, cx));
        }
        self.sync_layout(window, cx);
    }

    fn settings_right(&mut self, _: &SettingsRight, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.store.read_with(cx, |s, _| s.view);
        if view == ViewMode::Onboarding {
            let step = self.store.read_with(cx, |s, _| s.onboarding_step);
            if step == 2 {
                self.store.update(cx, |s, cx| {
                    s.onboarding_step = 3;
                    cx.notify();
                });
            } else {
                self.store.update(cx, |s, cx| s.onboarding_next(cx));
            }
        } else {
            self.store.update(cx, |s, cx| s.settings_right(cx));
        }
        self.sync_layout(window, cx);
    }

    fn settings_activate(
        &mut self,
        _: &SettingsActivate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, cx| s.settings_activate(cx));
        self.sync_layout(window, cx);
    }

    fn review_focus_next(
        &mut self,
        _: &ReviewFocusNext,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, cx| s.review_focus_next(cx));
    }

    fn review_focus_prev(
        &mut self,
        _: &ReviewFocusPrev,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, cx| s.review_focus_next(cx));
    }

    fn review_activate(&mut self, _: &ReviewActivate, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.review_activate(cx));
        self.sync_layout(window, cx);
    }

    fn on_send_or_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (busy, review_pending) = self
            .store
            .read_with(cx, |s, _| (s.bar.is_busy(), s.review.is_pending()));
        if review_pending {
            self.store.update(cx, |s, cx| s.cancel_review(cx));
        } else if busy {
            self.store.update(cx, |s, cx| s.stop(cx));
        } else {
            self.on_submit(&Submit, window, cx);
        }
        self.sync_layout(window, cx);
    }

    fn on_mic_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.toggle_mic(cx));
        self.sync_layout(window, cx);
    }

    fn on_gear_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.open_settings(cx));
        self.sync_layout(window, cx);
    }

    fn on_input_mouse_down(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.store.update(cx, |s, _| {
            if s.bar.phase == BarPhase::Idle {
                s.bar.clear_escape_arm();
            }
        });
    }

    fn on_drag_mouse_down(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        window.start_window_move();
    }

    fn on_answer_dismiss(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, cx| {
            s.bar.set_idle(i18n::status_idle(s.settings.language));
            s.overlay.clear();
            cx.notify();
        });
        self.sync_layout(window, cx);
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    fn render_bar_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let lang = store.language();
        let theme = Theme::resolve(store.settings.appearance, window.appearance());
        let phase = store.bar.phase;
        let status = store.bar.status.clone();
        let answer = store.bar.answer.clone();
        let error = store.bar.error.clone();
        let review = store.review.pending().map(|p| {
            (
                p.summary.clone(),
                p.window.clone(),
                store.review.focus(),
                p.action.name().to_string(),
            )
        });
        let chip = store.backend_chip();
        let offline = !store.backend_online;
        let mic_available = store.mic_available();
        let expanded = review.is_some() || !answer.is_empty() || !error.is_empty();

        let busy = matches!(phase, BarPhase::Listening | BarPhase::Thinking);
        let review_pending = review.is_some();
        let placeholder = self.placeholder_text(cx);

        let logo = div()
            .id("sky-logo")
            .role(gpui::Role::Button)
            .aria_label("Drag window")
            .size(px(26.))
            .rounded_full()
            .bg(theme.accent)
            .flex()
            .items_center()
            .justify_center()
            .cursor(gpui::CursorStyle::OpenHand)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_drag_mouse_down))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.accent_text)
                    .child("s"),
            );

        let input_area = div()
            .id("sky-input")
            .flex_1()
            .min_w(px(0.))
            .h(px(24.))
            .flex()
            .items_center()
            .overflow_hidden()
            .role(gpui::Role::TextInput)
            .aria_label(placeholder.clone())
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_input_mouse_down))
            .child(
                div()
                    .w_full()
                    .line_height(px(20.))
                    .text_size(px(14.))
                    .child(TextElement {
                        root: cx.entity(),
                        theme,
                    }),
            );

        let send_label = if busy || review_pending {
            "Stop"
        } else {
            "Send"
        };
        let send_bg = if busy || review_pending {
            theme.danger
        } else {
            theme.accent
        };
        let send_button = div()
            .id("sky-send-stop")
            .role(gpui::Role::Button)
            .aria_label(send_label)
            .size(px(28.))
            .rounded_full()
            .bg(send_bg)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .on_click(cx.listener(|this, _, window, cx| {
                this.on_send_or_stop(window, cx);
            }))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.accent_text)
                    .child(if busy || review_pending { "■" } else { "→" }),
            );

        let mic_button = div()
            .id("sky-mic")
            .role(gpui::Role::Button)
            .aria_label(if mic_available {
                "Microphone"
            } else {
                "Microphone (unavailable in this build)"
            })
            .size(px(28.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor(if mic_available {
                CursorStyle::PointingHand
            } else {
                CursorStyle::OperationNotAllowed
            })
            .opacity(if mic_available { 1.0 } else { 0.45 })
            .when(mic_available, |el| el.hover(|s| s.bg(theme.hover)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mic_click))
            .child(div().text_size(px(14.)).text_color(theme.muted).child("◉"));

        let gear_button = div()
            .id("sky-gear")
            .role(gpui::Role::Button)
            .aria_label("Settings")
            .size(px(28.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_gear_click))
            .child(div().text_size(px(14.)).text_color(theme.muted).child("⚙"));

        let row = div()
            .id("sky-row")
            .flex()
            .items_center()
            .h(px(32.))
            .gap_2()
            .child(logo)
            .child(input_area)
            .child(send_button)
            .child(mic_button)
            .child(gear_button);

        let status_left = if !status.is_empty() {
            status.clone()
        } else if phase == BarPhase::Idle {
            i18n::status_idle(lang).to_string()
        } else if phase == BarPhase::Listening {
            i18n::status_listening(lang).to_string()
        } else if phase == BarPhase::Thinking {
            i18n::status_thinking(lang).to_string()
        } else {
            String::new()
        };
        let status_color = match phase {
            BarPhase::Error => theme.danger,
            BarPhase::Paused => theme.amber,
            _ => theme.muted,
        };
        let status_line = div()
            .id("sky-status")
            .flex()
            .items_center()
            .justify_between()
            .h(px(12.))
            .px(px(4.))
            .gap_2()
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(status_color)
                    .child(status_left),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(if offline { theme.amber } else { theme.muted })
                    .child(format!("{}{}", if offline { "○ " } else { "● " }, chip)),
            );

        let mut capsule = div()
            .id("sky-capsule")
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .rounded(px(20.))
            .bg(theme.surface)
            .border_1()
            .border_color(if review_pending {
                theme.amber
            } else if matches!(phase, BarPhase::Error) {
                theme.danger
            } else {
                theme.border
            })
            .px(px(8.))
            .py(px(4.))
            .gap_1()
            .child(row)
            .child(status_line);

        if expanded {
            let extra: AnyElement = if let Some((summary, window_name, focus, action_name)) = review
            {
                let allow_focused = focus == ReviewFocus::AllowOnce;
                let cancel_focused = focus == ReviewFocus::Cancel;
                let allow_btn = div()
                    .id("review-allow")
                    .role(gpui::Role::Button)
                    .aria_label(i18n::review_allow(lang))
                    .px(px(10.))
                    .h(px(28.))
                    .rounded(px(10.))
                    .bg(theme.accent)
                    .text_color(theme.accent_text)
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(allow_focused, |el| {
                        el.border_2().border_color(theme.focus_ring)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| {
                            s.review.set_focus(ReviewFocus::AllowOnce);
                            s.review_activate(cx);
                        });
                        this.sync_layout(window, cx);
                    }))
                    .child(i18n::review_allow(lang));
                let cancel_btn = div()
                    .id("review-cancel")
                    .role(gpui::Role::Button)
                    .aria_label(i18n::review_cancel(lang))
                    .px(px(10.))
                    .h(px(28.))
                    .rounded(px(10.))
                    .bg(theme.surface_alt)
                    .text_color(theme.text)
                    .text_size(px(12.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(cancel_focused, |el| {
                        el.border_2().border_color(theme.focus_ring)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| {
                            s.review.set_focus(ReviewFocus::Cancel);
                            s.review_activate(cx);
                        });
                        this.sync_layout(window, cx);
                    }))
                    .child(i18n::review_cancel(lang));
                div()
                    .id("sky-review")
                    .role(gpui::Role::Dialog)
                    .aria_label(i18n::review_title(lang))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px(px(4.))
                    .pt(px(2.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.amber)
                            .child(format!("{} · {}", i18n::review_title(lang), action_name)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.text)
                            .child(summary),
                    )
                    .child(div().text_size(px(10.5)).text_color(theme.muted).child(
                        match window_name {
                            Some(w) if !w.is_empty() => format!("Window: {w}"),
                            _ => "Window: current active window".to_string(),
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt(px(2.))
                            .child(allow_btn)
                            .child(cancel_btn),
                    )
                    .into_any_element()
            } else if !answer.is_empty() {
                let rtl = is_rtl_text(&answer);
                div()
                    .id("sky-answer")
                    .flex()
                    .items_start()
                    .gap_2()
                    .px(px(4.))
                    .pt(px(2.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(theme.text)
                            .overflow_hidden()
                            .when(rtl, |el| el.text_right())
                            .child(answer.clone()),
                    )
                    .child(
                        div()
                            .id("answer-dismiss")
                            .role(gpui::Role::Button)
                            .aria_label("Dismiss")
                            .size(px(22.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_answer_dismiss))
                            .child(div().text_size(px(12.)).text_color(theme.muted).child("×")),
                    )
                    .into_any_element()
            } else {
                let rtl = is_rtl_text(&error);
                let show_settings_link = error.contains("offline")
                    || error.contains("permission")
                    || error.contains("Settings");
                div()
                    .id("sky-error")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(4.))
                    .pt(px(2.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.danger)
                            .overflow_hidden()
                            .when(rtl, |el| el.text_right())
                            .child(error.clone()),
                    )
                    .when(show_settings_link, |el| {
                        el.child(
                            div()
                                .id("error-open-settings")
                                .role(gpui::Role::Button)
                                .aria_label("Open Settings")
                                .px(px(8.))
                                .h(px(24.))
                                .rounded(px(8.))
                                .bg(theme.surface_alt)
                                .text_size(px(11.))
                                .text_color(theme.text)
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_gear_click))
                                .child(i18n::ui_text(lang, "Settings", "تنظیمات")),
                        )
                    })
                    .into_any_element()
            };
            capsule = capsule.child(extra);
        }

        let review_ctx = review_pending;
        let key_context = if review_ctx { "Review" } else { "BarInput" };
        div()
            .id("sky-root")
            .role(gpui::Role::Application)
            .aria_label("sky")
            .size_full()
            .relative()
            .flex()
            .p(px(4.))
            .key_context(key_context)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::history_prev))
            .on_action(cx.listener(Self::history_next))
            .on_action(cx.listener(Self::move_left))
            .on_action(cx.listener(Self::move_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::review_focus_next))
            .on_action(cx.listener(Self::review_focus_prev))
            .on_action(cx.listener(Self::review_activate))
            .child(capsule)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn settings_row(
        &self,
        idx: usize,
        label: String,
        value: String,
        theme: Theme,
        focused: bool,
        role: gpui::Role,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = div()
            .id(("settings-row", idx))
            .role(role)
            .aria_label(format!("{label}: {value}"))
            .flex()
            .items_center()
            .justify_between()
            .h(px(27.))
            .px(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(if focused {
                theme.focus_ring
            } else {
                rgba(0x00000000)
            })
            .when(focused, |el| el.bg(theme.hover))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.store.update(cx, |s, cx| s.settings_click_row(idx, cx));
                this.sync_layout(window, cx);
            }))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.text)
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted)
                    .child(value),
            );
        row.into_any_element()
    }

    fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let lang = store.language();
        let theme = Theme::resolve(store.settings.appearance, window.appearance());
        let settings = store.settings.clone();
        let focus = store.settings_focus;
        let summary = store.current_profile_summary();
        let statuses = store.model_status.clone();
        let operation = store.model_operation.clone();
        let settings_error = store.settings_error.clone();
        let offline = !store.backend_online;
        let model_ops_available = store.model_operations_available();
        let model_server_status = store.model_server_status_label();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("settings-heading")
                    .role(gpui::Role::Heading)
                    .text_size(px(18.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(i18n::ui_text(lang, "Settings", "تنظیمات")),
            )
            .child(
                div()
                    .id("settings-close")
                    .role(gpui::Role::Button)
                    .aria_label("Close settings")
                    .size(px(28.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| s.close_settings(cx));
                        this.sync_layout(window, cx);
                    }))
                    .child(div().text_size(px(16.)).text_color(theme.muted).child("×")),
            );

        let summary_block = if let Some(summary) = summary {
            let model_lines: Vec<AnyElement> = summary
                .model_ids
                .iter()
                .filter_map(|id| {
                    let spec = self.store.read(cx).models.models.get(id).cloned();
                    let status = statuses.get(id).cloned();
                    let spec = spec?;
                    let status_label = status
                        .as_ref()
                        .map(|s| s.label())
                        .unwrap_or_else(|| "Unknown".into());
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text)
                                    .child(format!(
                                        "{} · {:.2} GiB",
                                        spec.title,
                                        spec.total_size_mib() / 1024.0
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(
                                        if status.as_ref().map(|s| s.is_ready()).unwrap_or(false) {
                                            theme.accent
                                        } else {
                                            theme.amber
                                        },
                                    )
                                    .child(status_label),
                            )
                            .into_any_element(),
                    )
                })
                .collect();
            let licenses: String = summary.licenses.join(" · ");
            div()
                .id("settings-profile-summary")
                .flex()
                .flex_col()
                .gap_1()
                .p(px(10.))
                .rounded(px(10.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(format!("{} — {}", summary.id, summary.intent)),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted)
                                .child(summary.estimate.clone()),
                        ),
                )
                .children(model_lines)
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.muted)
                        .child(format!(
                            "License: {}",
                            if licenses.is_empty() {
                                "see model card".into()
                            } else {
                                licenses
                            }
                        )),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(if model_server_status.starts_with("Running") {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .child(format!("Server: {model_server_status}")),
                )
                .into_any_element()
        } else {
            div()
                .text_size(px(12.))
                .text_color(theme.danger)
                .child("No model profile selected")
                .into_any_element()
        };

        let row_text = |en: &'static str, fa: &'static str| i18n::ui_text(lang, en, fa).to_string();
        let on_off = |b: bool| {
            i18n::ui_text(
                lang,
                if b { "On" } else { "Off" },
                if b { "روشن" } else { "خاموش" },
            )
            .to_string()
        };

        let rows = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.settings_row(
                0,
                row_text("Model profile", "پروفایل مدل"),
                settings.model_profile.clone(),
                theme,
                focus == 0,
                gpui::Role::Button,
                cx,
            ))
            .child(self.settings_row(
                1,
                row_text("Language", "زبان"),
                language_label(settings.language).to_string(),
                theme,
                focus == 1,
                gpui::Role::Button,
                cx,
            ))
            .child(self.settings_row(
                2,
                row_text("Appearance", "ظاهر"),
                appearance_label(settings.appearance).to_string(),
                theme,
                focus == 2,
                gpui::Role::Button,
                cx,
            ))
            .child(self.settings_row(
                3,
                row_text(
                    "Share control names with model",
                    "اشتراک نام کنترل‌ها با مدل",
                ),
                on_off(settings.share_control_names),
                theme,
                focus == 3,
                gpui::Role::Switch,
                cx,
            ))
            .child(self.settings_row(
                4,
                row_text("Reduced motion", "کاهش انیمیشن"),
                on_off(settings.reduced_motion),
                theme,
                focus == 4,
                gpui::Role::Switch,
                cx,
            ))
            .child(self.settings_row(
                5,
                row_text("Speak answers (TTS)", "خواندن پاسخ‌ها"),
                on_off(settings.tts_enabled),
                theme,
                focus == 5,
                gpui::Role::Switch,
                cx,
            ))
            .child(self.settings_row(
                6,
                row_text("Pointer tolerance", "حساسیت نشانگر"),
                pointer_label(settings.pointer_mode).to_string(),
                theme,
                focus == 6,
                gpui::Role::Button,
                cx,
            ))
            .child(self.settings_row(
                7,
                row_text("Local logs", "گزارش‌های محلی"),
                on_off(settings.logs_enabled),
                theme,
                focus == 7,
                gpui::Role::Switch,
                cx,
            ));

        let download_btn = div()
            .id("model-download")
            .role(gpui::Role::Button)
            .aria_label(if model_ops_available {
                "Download model files"
            } else {
                "Download model files (unavailable in this build)"
            })
            .px(px(10.))
            .h(px(26.))
            .rounded(px(8.))
            .bg(theme.accent)
            .text_color(theme.accent_text)
            .text_size(px(11.5))
            .flex()
            .items_center()
            .when(model_ops_available, |el| el.cursor_pointer())
            .when(!model_ops_available, |el| {
                el.opacity(0.45).cursor(CursorStyle::OperationNotAllowed)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.store
                    .update(cx, |s, cx| s.settings_download_selected(cx));
                this.sync_layout(window, cx);
            }))
            .child(row_text("Download", "دریافت"));
        let load_btn = div()
            .id("model-load")
            .role(gpui::Role::Button)
            .aria_label(if model_ops_available {
                "Load model"
            } else {
                "Load model (unavailable in this build)"
            })
            .px(px(10.))
            .h(px(26.))
            .rounded(px(8.))
            .bg(theme.surface_alt)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .text_size(px(11.5))
            .flex()
            .items_center()
            .when(model_ops_available, |el| el.cursor_pointer())
            .when(!model_ops_available, |el| {
                el.opacity(0.45).cursor(CursorStyle::OperationNotAllowed)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                let profile = this
                    .store
                    .read_with(cx, |s, _| s.settings.model_profile.clone());
                this.store
                    .update(cx, |s, cx| s.settings_load_profile(profile, cx));
                this.sync_layout(window, cx);
            }))
            .child(row_text("Load", "بارگذاری"));
        let stop_btn = div()
            .id("model-stop")
            .role(gpui::Role::Button)
            .aria_label(if model_ops_available {
                "Stop model server"
            } else {
                "Stop model server (unavailable in this build)"
            })
            .px(px(10.))
            .h(px(26.))
            .rounded(px(8.))
            .bg(theme.surface_alt)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .text_size(px(11.5))
            .flex()
            .items_center()
            .when(model_ops_available, |el| el.cursor_pointer())
            .when(!model_ops_available, |el| {
                el.opacity(0.45).cursor(CursorStyle::OperationNotAllowed)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.store.update(cx, |s, cx| s.settings_stop_model(cx));
                this.sync_layout(window, cx);
            }))
            .child(row_text("Stop", "توقف"));
        let model_action_row = div()
            .id("settings-model-actions")
            .flex()
            .items_center()
            .justify_between()
            .h(px(32.))
            .px(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(if focus == 8 {
                theme.focus_ring
            } else {
                rgba(0x00000000)
            })
            .when(focus == 8, |el| el.bg(theme.hover))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.text)
                    .child(match &operation {
                        Some((msg, ok)) => {
                            let short: String = msg.chars().take(70).collect();
                            if *ok {
                                short
                            } else {
                                format!("! {short}")
                            }
                        }
                        None => row_text("Model actions", "عملیات مدل"),
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(download_btn)
                    .child(load_btn)
                    .child(stop_btn),
            )
            .into_any_element();

        let back_row = self.settings_row(
            SETTINGS_ROW_BACK,
            row_text("Back to bar", "بازگشت به نوار"),
            "Esc".into(),
            theme,
            focus == SETTINGS_ROW_BACK,
            gpui::Role::Button,
            cx,
        );

        let privacy = div()
            .id("settings-privacy")
            .flex()
            .flex_col()
            .gap_1()
            .p(px(8.))
            .rounded(px(10.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(row_text(
                        "What leaves this computer?",
                        "چه چیزی از این رایانه خارج می‌شود؟",
                    )),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted)
                    .child(row_text(
                        "Nothing by default: screen, voice and requests stay local. No account, no telemetry. Model files download from Hugging Face only when you click Download. Optional cloud models are not configured.",
                        "به‌صورت پیش‌فرض هیچ‌چیز: صفحه، صدا و درخواست‌ها محلی می‌مانند. بدون حساب و بدون تلمتری. فایل‌های مدل فقط با کلیک دریافت از Hugging Face دانلود می‌شوند. مدل ابری اختیاری پیکربندی نشده است.",
                    )),
            );

        let chip = if offline {
            row_text("Model chip: Local · offline", "وضعیت: محلی · آفلاین")
        } else {
            row_text(
                "Model chip: Local model reachable",
                "وضعیت: مدل محلی در دسترس",
            )
        };

        div()
            .id("sky-settings-root")
            .role(gpui::Role::Application)
            .aria_label("sky settings")
            .size_full()
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::settings_up))
            .on_action(cx.listener(Self::settings_down))
            .on_action(cx.listener(Self::settings_left))
            .on_action(cx.listener(Self::settings_right))
            .on_action(cx.listener(Self::settings_activate))
            .flex()
            .flex_col()
            .gap_2()
            .p(px(14.))
            .bg(theme.surface_alt)
            .text_color(theme.text)
            .child(header)
            .child(summary_block)
            .child(rows)
            .child(model_action_row)
            .child(privacy)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(back_row)
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(if offline { theme.amber } else { theme.muted })
                            .child(chip),
                    ),
            )
            .children(operation.filter(|(_, ok)| !*ok).map(|(msg, _)| {
                div()
                    .text_size(px(10.5))
                    .text_color(theme.danger)
                    .child(msg)
            }))
            .children(settings_error.map(|msg| {
                div()
                    .text_size(px(10.5))
                    .text_color(theme.danger)
                    .child(format!("Settings error: {msg}"))
            }))
            .into_any_element()
    }

    fn onboarding_button(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        theme: Theme,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        self.onboarding_button_with_enabled(id, label, primary, true, theme, cx, handler)
    }

    #[allow(clippy::too_many_arguments)]
    fn onboarding_button_with_enabled(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        enabled: bool,
        theme: Theme,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .px(px(12.))
            .h(px(30.))
            .rounded(px(10.))
            .when(primary, |el| {
                el.bg(theme.accent).text_color(theme.accent_text)
            })
            .when(!primary, |el| {
                el.bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.text)
            })
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .flex()
            .items_center()
            .when(enabled, |el| el.cursor_pointer().hover(|s| s.opacity(0.9)))
            .when(!enabled, |el| {
                el.opacity(0.45).cursor(CursorStyle::OperationNotAllowed)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                handler(this, window, cx);
                this.sync_layout(window, cx);
            }))
            .child(label)
            .into_any_element()
    }

    fn render_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let lang = store.language();
        let theme = Theme::resolve(store.settings.appearance, window.appearance());
        let step = store.onboarding_step.min(ONBOARDING_STEPS - 1);
        let permissions = store.permissions;
        let summary = store.current_profile_summary();
        let statuses = store.model_status.clone();
        let operation = store.model_operation.clone();
        let model_ops_available = store.model_operations_available();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .child(format!("sky · {}/{}", step + 1, ONBOARDING_STEPS)),
            )
            .child(
                div()
                    .id("onboarding-skip-top")
                    .role(gpui::Role::Button)
                    .aria_label("Skip onboarding")
                    .px(px(8.))
                    .h(px(24.))
                    .rounded(px(8.))
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| s.onboarding_skip(cx));
                        this.sync_layout(window, cx);
                    }))
                    .child(i18n::ui_text(lang, "Skip", "رد شدن")),
            );

        let content: AnyElement = match step {
            0 => div()
                .flex()
                .flex_col()
                .gap_3()
                .flex_1()
                .child(
                    div()
                        .text_size(px(28.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.text)
                        .child("sky"),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .text_color(theme.text)
                        .child(i18n::ui_text(
                            lang,
                            "A private, local-first desktop copilot.",
                            "دستیار دسکتاپ خصوصی و محلی.",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p(px(12.))
                        .rounded(px(12.))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.text)
                                .child(i18n::ui_text(
                                    lang,
                                    "Local by default. No account, no API key.",
                                    "به‌طور پیش‌فرض محلی. بدون حساب و بدون کلید API.",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.text)
                                .child(i18n::ui_text(
                                    lang,
                                    "Active only when you invoke it — no wake word, no background listening or screen watching.",
                                    "فقط وقتی شما صدا می‌زنید فعال است — بدون کلمه بیدارباش و بدون شنیدن یا تماشای صفحه در پس‌زمینه.",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.text)
                                .child(i18n::ui_text(
                                    lang,
                                    "Fast commands work offline. Downloads fetch model files from Hugging Face only on explicit action.",
                                    "فرمان‌های سریع آفلاین کار می‌کنند. دریافت مدل فقط با اقدام صریح شما از Hugging Face انجام می‌شود.",
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .mt_auto()
                        .child(self.onboarding_button(
                            "onboarding-next",
                            i18n::ui_text(lang, "Get started", "شروع").into(),
                            true,
                            theme,
                            cx,
                            |this, _w, cx| {
                                this.store.update(cx, |s, cx| s.onboarding_next(cx));
                            },
                        )),
                )
                .into_any_element(),
            1 => {
                let perm_row = |name: &'static str, state: sky_platform::PermissionState,
                                theme: Theme| {
                    let (text, color) = match state {
                        sky_platform::PermissionState::Granted => ("Granted", theme.accent),
                        sky_platform::PermissionState::Denied => ("Denied", theme.danger),
                        sky_platform::PermissionState::NotRequired => ("Not required", theme.muted),
                        sky_platform::PermissionState::Unknown => ("Ask on first use", theme.amber),
                    };
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(12.5)).text_color(theme.text).child(name))
                        .child(div().text_size(px(11.5)).text_color(color).child(text))
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .child(
                        div()
                            .id("onboarding-heading-a")
                            .role(gpui::Role::Heading)
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::ui_text(lang, "Permissions", "مجوزها")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p(px(12.))
                            .rounded(px(12.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .child(perm_row("Screen capture", permissions.screen_capture, theme))
                            .child(perm_row("Input control", permissions.input_control, theme))
                            .child(perm_row("Microphone", permissions.microphone, theme))
                            .child(perm_row("Accessibility (control map)", permissions.accessibility, theme)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(i18n::ui_text(
                                lang,
                                "COSMIC's portal has no GlobalShortcuts interface: bind `sky --toggle` to a custom shortcut in COSMIC Settings → Shortcuts → Custom. Screen and mic only start during a turn you invoke.",
                                "پورتال COSMIC رابط GlobalShortcuts ندارد: `sky --toggle` را در تنظیمات COSMIC → میانبرها → سفارشی به یک میانبر اختصاص دهید. صفحه و میکروفون فقط در چرخی که شما آغاز کنید فعال می‌شوند.",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt_auto()
                            .child(self.onboarding_button(
                                "onboarding-back",
                                i18n::ui_text(lang, "Back", "قبلی").into(),
                                false,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.onboarding_back();
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(self.onboarding_button(
                                "onboarding-next",
                                i18n::ui_text(lang, "Next", "بعدی").into(),
                                true,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| s.onboarding_next(cx));
                                },
                            )),
                    )
                    .into_any_element()
            }
            2 => {
                let summary_block = if let Some(summary) = summary {
                    let status_line = summary
                        .model_ids
                        .iter()
                        .map(|id| {
                            let s = statuses
                                .get(id)
                                .map(|s| s.label())
                                .unwrap_or_else(|| "Unknown".into());
                            format!("{id}: {s}")
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p(px(12.))
                        .rounded(px(12.))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(format!("{} — {}", summary.id, summary.intent)),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text)
                                .child(format!(
                                    "Models: {} · {:.2} GiB on disk · {}",
                                    summary.model_ids.join(", "),
                                    summary.total_mib / 1024.0,
                                    summary.estimate
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted)
                                .child(format!("Licenses: {}", summary.licenses.join(" · "))),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.amber)
                                .child(status_line),
                        )
                        .children(operation.clone().map(|(msg, ok)| {
                            div()
                                .text_size(px(11.))
                                .text_color(if ok { theme.accent } else { theme.danger })
                                .child(msg)
                        }))
                } else {
                    div().text_color(theme.danger).child("No profile configured")
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .child(
                        div()
                            .id("onboarding-heading-b")
                            .role(gpui::Role::Heading)
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::ui_text(lang, "Local model setup", "راه‌اندازی مدل محلی")),
                    )
                    .child(summary_block)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(i18n::ui_text(
                                lang,
                                "You can skip this and use local fast commands right now. Nothing is downloaded without your click.",
                                "می‌توانید این مرحله را رد کنید و همین حالا از فرمان‌های سریع محلی استفاده کنید. بدون کلیک شما چیزی دانلود نمی‌شود.",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt_auto()
                            .child(self.onboarding_button(
                                "onboarding-back",
                                i18n::ui_text(lang, "Back", "قبلی").into(),
                                false,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.onboarding_back();
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(self.onboarding_button_with_enabled(
                                "onboarding-download",
                                i18n::ui_text(lang, "Download", "دریافت").into(),
                                true,
                                model_ops_available,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| s.settings_download_selected(cx));
                                },
                            ))
                            .child(self.onboarding_button(
                                "onboarding-next",
                                i18n::ui_text(lang, "Skip — local commands only", "رد شدن — فقط فرمان‌های محلی").into(),
                                false,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| s.onboarding_skip(cx));
                                },
                            )),
                    )
                    .into_any_element()
            }
            _ => {
                let cmds = [
                    ("label Hello", "label Hello"),
                    ("scroll down", "scroll down"),
                    ("point to the Search button", "point to the Search button"),
                ];
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .child(
                        div()
                            .id("onboarding-heading-c")
                            .role(gpui::Role::Heading)
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::ui_text(lang, "Try three commands", "سه فرمان را امتحان کنید")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(i18n::ui_text(
                                lang,
                                "Click one to run it in the bar. Fast commands need no model; pointing needs the local model server.",
                                "یکی را کلیک کنید تا در نوار اجرا شود. فرمان‌های سریع به مدل نیاز ندارند؛ اشاره به سرور مدل محلی نیاز دارد.",
                            )),
                    )
                    .children(cmds.iter().enumerate().map(|(i, (label, cmd))| {
                        let cmd = *cmd;
                        let label = label.to_string();
                        div()
                            .id(("onboarding-cmd", i))
                            .role(gpui::Role::Button)
                            .aria_label(label.clone())
                            .flex()
                            .items_center()
                            .justify_between()
                            .h(px(34.))
                            .px(px(10.))
                            .rounded(px(10.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(12.5))
                            .text_color(theme.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.store.update(cx, |s, cx| s.onboarding_try_command(cmd, cx));
                                this.sync_layout(window, cx);
                            }))
                            .child(label)
                            .child(div().text_size(px(12.)).text_color(theme.accent).child("→"))
                    }))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt_auto()
                            .child(self.onboarding_button(
                                "onboarding-back",
                                i18n::ui_text(lang, "Back", "قبلی").into(),
                                false,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.onboarding_back();
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(self.onboarding_button(
                                "onboarding-finish",
                                i18n::ui_text(lang, "Finish", "پایان").into(),
                                true,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| s.onboarding_finish(cx));
                                },
                            )),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("sky-onboarding-root")
            .role(gpui::Role::Application)
            .aria_label("sky onboarding")
            .size_full()
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::settings_up))
            .on_action(cx.listener(Self::settings_down))
            .on_action(cx.listener(Self::settings_left))
            .on_action(cx.listener(Self::settings_right))
            .on_action(cx.listener(Self::settings_activate))
            .flex()
            .flex_col()
            .gap_2()
            .p(px(16.))
            .bg(theme.surface_alt)
            .text_color(theme.text)
            .child(header)
            .child(content)
            .into_any_element()
    }
}

impl Focusable for SkyRoot {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SkyRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.store.read_with(cx, |s, _| s.view);
        match view {
            ViewMode::Bar => self.render_bar_shell(window, cx),
            ViewMode::Settings => self.render_settings(window, cx),
            ViewMode::Onboarding => self.render_onboarding(window, cx),
        }
    }
}

impl EntityInputHandler for SkyRoot {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range.clone()),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_range_internal(range_utf16, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len()).max(start);
        let mut content = String::with_capacity(self.content.len() + new_text.len());
        content.push_str(&self.content[..start]);
        content.push_str(new_text);
        content.push_str(&self.content[end..]);
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(start);
        let inserted_len_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + sel.start.min(inserted_len_utf16)
                        ..insertion_start_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| start + new_text.len()..start + new_text.len());
        self.selection_reversed = false;
        self.set_content(content, cx);
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            gpui::point(
                bounds.left() + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            gpui::point(
                bounds.left() + last_layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return None;
        }
        let utf8_index = last_layout.closest_index_for_x(line_point.x);
        Some(self.offset_to_utf16(utf8_index))
    }
}

/// Key bindings registered once at startup.
pub fn key_bindings() -> Vec<KeyBinding> {
    use gpui::KeyBinding;
    let mut bindings = vec![
        KeyBinding::new("enter", Submit, None),
        KeyBinding::new("escape", Escape, None),
        // Bar input editing
        KeyBinding::new("backspace", Backspace, Some("BarInput")),
        KeyBinding::new("delete", Delete, Some("BarInput")),
        KeyBinding::new("left", MoveLeft, Some("BarInput")),
        KeyBinding::new("right", MoveRight, Some("BarInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("BarInput")),
        KeyBinding::new("shift-right", SelectRight, Some("BarInput")),
        KeyBinding::new("ctrl-a", SelectAll, Some("BarInput")),
        KeyBinding::new("cmd-a", SelectAll, Some("BarInput")),
        KeyBinding::new("ctrl-v", Paste, Some("BarInput")),
        KeyBinding::new("cmd-v", Paste, Some("BarInput")),
        KeyBinding::new("ctrl-c", Copy, Some("BarInput")),
        KeyBinding::new("cmd-c", Copy, Some("BarInput")),
        KeyBinding::new("ctrl-x", Cut, Some("BarInput")),
        KeyBinding::new("cmd-x", Cut, Some("BarInput")),
        KeyBinding::new("home", Home, Some("BarInput")),
        KeyBinding::new("end", End, Some("BarInput")),
        KeyBinding::new("up", HistoryPrev, Some("BarInput")),
        KeyBinding::new("down", HistoryNext, Some("BarInput")),
        // Settings / onboarding navigation
        KeyBinding::new("up", SettingsUp, Some("Settings")),
        KeyBinding::new("down", SettingsDown, Some("Settings")),
        KeyBinding::new("left", SettingsLeft, Some("Settings")),
        KeyBinding::new("right", SettingsRight, Some("Settings")),
        KeyBinding::new("enter", SettingsActivate, Some("Settings")),
        KeyBinding::new("escape", Escape, Some("Settings")),
        // Review sheet
        KeyBinding::new("left", ReviewFocusNext, Some("Review")),
        KeyBinding::new("right", ReviewFocusNext, Some("Review")),
        KeyBinding::new("tab", ReviewFocusNext, Some("Review")),
        KeyBinding::new("shift-tab", ReviewFocusPrev, Some("Review")),
        KeyBinding::new("enter", ReviewActivate, Some("Review")),
        KeyBinding::new("escape", Escape, Some("Review")),
    ];
    bindings.shrink_to_fit();
    bindings
}

#[cfg(all(test, feature = "test-support"))]
mod gpui_tests {
    use super::*;
    use crate::services::{
        agent_settings, offline_agent_model, EventQueue, LocalModelBackend, ModelBackend,
        ModelInfo, SpeechService, TurnEngine, UiWake,
    };
    use crate::store::ViewMode;
    use gpui::{TestAppContext, VisualTestContext};
    use sky_agent::PendingAction;
    use sky_core::config::LanguageSetting;
    use sky_core::{Action, ModelsConfig, Settings};
    use sky_platform::{FakeDriver, PlatformDriver};
    use std::sync::Arc;
    use std::time::Duration;

    fn make_store(
        settings: Settings,
        driver: Arc<FakeDriver>,
        settings_path: std::path::PathBuf,
    ) -> AppStore {
        let models = ModelsConfig::embedded().unwrap();
        let queue = EventQueue::new();
        let engine = TurnEngine::spawn(
            offline_agent_model(),
            driver.clone(),
            agent_settings(&settings),
            queue.clone(),
            UiWake::none(),
        );
        let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::with_cache_root(
            std::env::temp_dir().join("sky-gpui-test-no-models"),
        ));
        let speech = SpeechService::production(queue.clone(), UiWake::none());
        AppStore::new(
            settings,
            settings_path,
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
    }

    fn pump_gpui<F>(store: &Entity<AppStore>, cx: &mut VisualTestContext, mut pred: F)
    where
        F: FnMut(&AppStore) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            store.update(cx, |s, cx| {
                s.pump_queue(Instant::now(), cx);
            });
            if store.read_with(cx, |s, _| pred(s)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for GPUI store state"
            );
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    async fn open_root(
        cx: &mut TestAppContext,
        store: AppStore,
    ) -> (
        Entity<AppStore>,
        VisualTestContext,
        gpui::WindowHandle<SkyRoot>,
    ) {
        let store_entity = cx.new(|_| store);
        let store_for_view = store_entity.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), move |window, cx| {
                    cx.new(|cx| SkyRoot::new(window, cx, store_for_view, None))
                })
            })
            .await
            .unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx);
        (store_entity, cx, window)
    }

    fn temp_settings_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sky-gpui-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[gpui::test]
    async fn typed_label_hello_updates_overlay_and_answers(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let driver = Arc::new(FakeDriver::new());
        let store = make_store(settings, driver.clone(), temp_settings_path("label"));
        let (store, mut cx, _window) = open_root(cx, store).await;

        cx.simulate_input("label Hello");
        cx.dispatch_action(Submit);
        pump_gpui(&store, &mut cx, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });

        store.read_with(&cx, |s, _| {
            assert_eq!(s.bar.phase, BarPhase::Answer);
            assert_eq!(s.overlay.marks().len(), 1);
            assert_eq!(
                s.overlay.marks()[0],
                crate::state::overlay::Mark::Label {
                    text: "Hello".into(),
                    x: 500.0,
                    y: 400.0
                }
            );
            let latency = s.overlay.last_update_latency_us().unwrap();
            assert!(latency < 20_000, "latency {latency}us");
            assert!(s.overlay.last_callback_latency_us().is_some());
        });
        assert!(driver.actions().is_empty());
        assert_eq!(driver.capture_count(), 0);
    }

    #[gpui::test]
    async fn unmatched_request_shows_honest_offline_error(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("offline"),
        );
        let (store, mut cx, _window) = open_root(cx, store).await;

        cx.simulate_input("summarize this");
        cx.dispatch_action(Submit);
        pump_gpui(&store, &mut cx, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Error
        });
        store.read_with(&cx, |s, _| {
            assert_eq!(s.bar.phase, BarPhase::Error);
            assert!(s.bar.error.contains("Local model offline"));
            assert!(s.bar.answer.is_empty());
        });
    }

    #[gpui::test]
    async fn escape_clears_result_then_second_escape_hides(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("escape"),
        );
        let (store, mut cx, window) = open_root(cx, store).await;

        cx.simulate_input("label Hello");
        cx.dispatch_action(Submit);
        pump_gpui(&store, &mut cx, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });

        // First Esc clears the answer.
        cx.dispatch_action(Escape);
        store.read_with(&cx, |s, _| {
            assert_eq!(s.bar.phase, BarPhase::Idle);
            assert!(s.bar.answer.is_empty());
        });
        assert!(window.update(&mut cx, |_, _, _| ()).is_ok());

        // Esc again hides (removes) the window.
        cx.dispatch_action(Escape);
        cx.run_until_parked();
        assert!(window.update(&mut cx, |_, _, _| ()).is_err());
        let _ = store;
    }

    #[gpui::test]
    async fn review_sheet_cancels_with_escape_and_toggles_focus(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("review"),
        );
        let store_entity = cx.new(|_| store);
        let store_for_view = store_entity.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), move |window, cx| {
                    cx.new(|cx| SkyRoot::new(window, cx, store_for_view, None))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        store_entity.update(&mut cx, |s, cx| {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            s.review.present_pending(PendingAction {
                id: 1,
                action: Action::Click {
                    x: Some(500.0),
                    y: Some(250.0),
                },
                summary: "Click at (500, 250)".into(),
                created_ms: now_ms,
                expires_ms: now_ms + 45_000,
                window: None,
            });
            s.bar.begin_thinking("Waiting for your approval…");
            cx.notify();
        });
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert!(s.review.is_pending());
            assert_eq!(s.review.focus(), ReviewFocus::AllowOnce);
        });
        cx.dispatch_action(ReviewFocusNext);
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.review.focus(), ReviewFocus::Cancel)
        });
        cx.dispatch_action(Escape);
        store_entity.read_with(&cx, |s, _| {
            assert!(!s.review.is_pending());
            assert_eq!(s.bar.phase, BarPhase::Idle);
        });
    }

    #[gpui::test]
    async fn settings_cycle_language_saves_and_escape_returns_to_bar(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            ..Default::default()
        };
        let path = temp_settings_path("settings");
        let store = make_store(settings, Arc::new(FakeDriver::new()), path.clone());
        let (store_entity, mut cx, _window) = open_root(cx, store).await;

        store_entity.update(&mut cx, |s, cx| s.open_settings(cx));
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.view, ViewMode::Settings));

        cx.dispatch_action(SettingsDown);
        cx.dispatch_action(SettingsRight);
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.settings_focus, 1);
            assert_eq!(s.settings.language, LanguageSetting::En);
        });
        let saved = Settings::load_from(&path).unwrap();
        assert_eq!(saved.language, LanguageSetting::En);

        cx.dispatch_action(Escape);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.view, ViewMode::Bar));
    }

    #[gpui::test]
    async fn onboarding_renders_and_completes(cx: &mut TestAppContext) {
        let settings = Settings::default(); // onboarding_done = false
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("onboarding"),
        );
        let (store_entity, mut cx, _window) = open_root(cx, store).await;
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.view, ViewMode::Onboarding);
            assert_eq!(s.onboarding_step, 0);
            assert!(!s.settings.share_control_names);
        });
        store_entity.update(&mut cx, |s, cx| s.onboarding_next(cx));
        cx.run_until_parked();
        store_entity.update(&mut cx, |s, cx| s.onboarding_next(cx));
        cx.run_until_parked();
        store_entity.update(&mut cx, |s, cx| s.onboarding_finish(cx));
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.view, ViewMode::Bar);
            assert!(s.settings.onboarding_done);
        });
    }
}
