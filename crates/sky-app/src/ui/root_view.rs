//! Root GPUI view for the capsule bar, review sheet, settings and onboarding.
//! One window resizes between compact bar / expanded sheet / full settings.

use crate::i18n;
use crate::services::models::ModelServerStatus;
use crate::state::review::summary_for_lang;
use crate::state::settings_state::{
    appearance_label, language_label, localized_estimate, model_server_status_label,
    model_status_label, permission_state_label, pointer_label,
};
use crate::state::{BarPhase, ReviewFocus};
use crate::store::{AppStore, ViewMode, ONBOARDING_STEPS, SETTINGS_ROW_BACK};
use crate::ui::actions::*;
use crate::ui::icons;
use crate::ui::input_element::TextElement;
use crate::ui::theme::Theme;
use crate::ui::window::WindowState;
use gpui::prelude::*;
use gpui::{
    div, px, rgba, size, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity,
    EntityInputHandler, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollHandle, ShapedLine, SharedString,
    Styled, Subscription, Toggled, UTF16Selection, Window,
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
    settings_scroll: ScrollHandle,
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
        let initial = store.read_with(cx, |s, _| {
            (s.input_draft.clone(), s.view, s.settings.reduced_motion)
        });
        let content: SharedString = initial.0.into();
        if cx.reduce_motion() != initial.2 {
            cx.set_reduce_motion(initial.2);
        }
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
            settings_scroll: ScrollHandle::new(),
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
        let (w, h, view, reduced_motion) = self.store.read_with(cx, |s, _| {
            let (w, h) = s.desired_window_size();
            (w, h, s.view, s.settings.reduced_motion)
        });
        if cx.reduce_motion() != reduced_motion {
            cx.set_reduce_motion(reduced_motion);
        }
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

    fn open_settings_action(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.store.read_with(cx, |s, _| s.view);
        if view == ViewMode::Bar {
            self.store.update(cx, |s, cx| s.open_settings(cx));
            self.sync_layout(window, cx);
        }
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

    fn on_gear_click(&mut self, _: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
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
        _: &gpui::ClickEvent,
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
        let rtl_ui = i18n::is_persian(lang);
        let theme = Theme::resolve(store.settings.appearance, window.appearance());
        let phase = store.bar.phase;
        let status = store.bar.status.clone();
        let answer = store.bar.answer.clone();
        let error = store.bar.error.clone();
        let review = store.review.pending().map(|p| {
            (
                summary_for_lang(&p.action, lang),
                p.window.clone(),
                store.review.focus(),
                i18n::action_kind(lang, p.action.name()),
            )
        });
        let chip = i18n::model_chip(lang, &store.settings.model_profile, store.backend_online);
        let offline = !store.backend_online;
        let mic_available = store.mic_available();
        let listening = phase == BarPhase::Listening || store.mic_active;
        let expanded = review.is_some() || !answer.is_empty() || !error.is_empty();
        let busy = matches!(phase, BarPhase::Listening | BarPhase::Thinking);
        let review_pending = review.is_some();
        let placeholder = self.placeholder_text(cx);
        let input_focused = self.focus_handle.is_focused(window);

        let logo = div()
            .id("sky-logo")
            .role(gpui::Role::Button)
            .aria_label(i18n::drag_window(lang))
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .cursor(gpui::CursorStyle::OpenHand)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_drag_mouse_down))
            .child(icons::brand_mark(theme, 26.0));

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
            .aria_placeholder(placeholder.clone())
            .aria_keyshortcuts(i18n::keyboard_shortcut_enter(lang))
            .track_focus(&self.focus_handle)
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

        let send_label = if review_pending {
            i18n::cancel(lang)
        } else if busy {
            i18n::stop(lang)
        } else {
            i18n::send(lang)
        };
        let send_arrow = if rtl_ui { "←" } else { "→" };
        let send_glyph = if review_pending {
            "×"
        } else if busy {
            ""
        } else {
            send_arrow
        };
        let send_bg = if busy || review_pending {
            theme.danger
        } else {
            theme.accent
        };
        let send_fg = if busy || review_pending {
            theme.danger_text
        } else {
            theme.accent_text
        };
        let send_shortcut = if review_pending || busy {
            i18n::keyboard_shortcut_escape(lang)
        } else {
            i18n::keyboard_shortcut_enter(lang)
        };
        let send_button = div()
            .id("sky-send-stop")
            .role(gpui::Role::Button)
            .aria_label(send_label)
            .aria_keyshortcuts(send_shortcut)
            .size(px(28.))
            .rounded_full()
            .bg(send_bg)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .on_click(cx.listener(|this, _, window, cx| {
                this.on_send_or_stop(window, cx);
            }))
            .child(if busy && !review_pending {
                icons::stop_square(send_fg, 8.0)
            } else {
                div()
                    .text_size(px(16.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(send_fg)
                    .child(send_glyph)
                    .into_any_element()
            });

        let mic_label = if !mic_available {
            i18n::microphone_unavailable(lang)
        } else if listening {
            i18n::stop_microphone(lang)
        } else {
            i18n::microphone(lang)
        };
        let mic_button = div()
            .id("sky-mic")
            .role(gpui::Role::Button)
            .aria_label(mic_label)
            .aria_description(if mic_available {
                i18n::speech_engine_note(lang)
            } else {
                i18n::microphone_unavailable(lang)
            })
            .size(px(28.))
            .rounded_full()
            .when(listening, |el| el.bg(theme.accent_2))
            .flex()
            .items_center()
            .justify_center()
            .cursor(if mic_available {
                CursorStyle::PointingHand
            } else {
                CursorStyle::OperationNotAllowed
            })
            .opacity(if mic_available { 1.0 } else { 0.4 })
            .when(mic_available && !listening, |el| {
                el.hover(|s| s.bg(theme.surface_raised))
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mic_click))
            .child(if listening {
                icons::stop_square(theme.accent_2_text, 8.0)
            } else {
                icons::mic_icon(if mic_available {
                    theme.text
                } else {
                    theme.subtle
                })
            });

        let gear_button = div()
            .id("sky-gear")
            .role(gpui::Role::Button)
            .aria_label(i18n::settings(lang))
            .aria_keyshortcuts("Ctrl+,")
            .size(px(28.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme.surface_raised))
            .on_click(cx.listener(Self::on_gear_click))
            .child(icons::sliders_icon(theme, theme.muted));

        let row = div()
            .id("sky-row")
            .flex()
            .items_center()
            .h(px(32.))
            .gap_2()
            .px(px(2.))
            .when(rtl_ui, |el| el.flex_row_reverse())
            .child(logo)
            .child(input_area)
            .child(send_button)
            .child(mic_button)
            .child(gear_button);

        let status_left = if !status.is_empty() {
            status.clone()
        } else {
            match phase {
                BarPhase::Idle if store.bar.was_escape_stopped() => {
                    i18n::status_stopped(lang).to_string()
                }
                BarPhase::Idle => i18n::status_idle(lang).to_string(),
                BarPhase::Listening => i18n::status_listening(lang).to_string(),
                BarPhase::Thinking => i18n::status_thinking(lang).to_string(),
                BarPhase::Paused => i18n::status_paused(lang).to_string(),
                BarPhase::Answer | BarPhase::Error => i18n::status_idle(lang).to_string(),
            }
        };
        let status_color = match phase {
            BarPhase::Error => theme.danger,
            BarPhase::Paused => theme.amber,
            _ => theme.muted,
        };
        let status_aria = format!("{status_left} · {chip}");
        let chip_color = if offline { theme.amber } else { theme.accent_2 };
        let status_line = div()
            .id("sky-status")
            .role(gpui::Role::Label)
            .aria_label(status_aria)
            .flex()
            .items_center()
            .justify_between()
            .h(px(12.))
            .px(px(4.))
            .gap_2()
            .when(rtl_ui, |el| el.flex_row_reverse())
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(status_color)
                    .when(is_rtl_text(&status_left), |el| el.text_right())
                    .child(status_left),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(icons::status_dot(chip_color, 5.0))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(if offline { theme.amber } else { theme.muted })
                            .child(chip),
                    ),
            );

        let border_color = if review_pending {
            theme.amber
        } else if matches!(phase, BarPhase::Error) {
            theme.danger
        } else if matches!(phase, BarPhase::Paused) {
            theme.amber
        } else if input_focused {
            theme.focus_ring
        } else {
            theme.border
        };
        let mut capsule = div()
            .id("sky-capsule")
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .rounded(px(20.))
            .bg(theme.surface)
            .border_1()
            .border_color(border_color)
            .px(px(8.))
            .py(px(4.))
            .gap_1()
            .child(row)
            .child(status_line);

        if expanded {
            let extra: AnyElement = if let Some((summary, window_name, focus, action_kind)) = review
            {
                let allow_focused = focus == ReviewFocus::AllowOnce;
                let cancel_focused = focus == ReviewFocus::Cancel;
                let allow_border = if allow_focused {
                    theme.focus_ring
                } else {
                    theme.accent
                };
                let cancel_border = if cancel_focused {
                    theme.focus_ring
                } else {
                    theme.border
                };
                let allow_btn = div()
                    .id("review-allow")
                    .role(gpui::Role::Button)
                    .aria_label(i18n::review_allow(lang))
                    .aria_keyshortcuts(i18n::keyboard_shortcut_enter(lang))
                    .px(px(10.))
                    .h(px(26.))
                    .rounded(px(8.))
                    .bg(theme.accent)
                    .border_2()
                    .border_color(allow_border)
                    .text_color(theme.accent_text)
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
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
                    .aria_keyshortcuts(i18n::keyboard_shortcut_escape(lang))
                    .px(px(10.))
                    .h(px(26.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_2()
                    .border_color(cancel_border)
                    .text_color(theme.text)
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_raised))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| {
                            s.review.set_focus(ReviewFocus::Cancel);
                            s.review_activate(cx);
                        });
                        this.sync_layout(window, cx);
                    }))
                    .child(i18n::review_cancel(lang));
                let review_heading = format!("{} · {}", i18n::review_title(lang), action_kind);
                let window_line = i18n::review_window(lang, window_name.as_deref());
                div()
                    .id("sky-review")
                    .role(gpui::Role::Dialog)
                    .aria_label(i18n::review_title(lang))
                    .aria_description(format!("{summary} · {window_line}"))
                    .flex()
                    .items_start()
                    .gap_2()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(12.))
                    .bg(theme.accent_soft)
                    .border_1()
                    .border_color(theme.accent)
                    .when(rtl_ui, |el| el.flex_row_reverse())
                    .when(rtl_ui, |el| el.text_right())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .when(rtl_ui, |el| el.flex_row_reverse())
                                    .child(icons::status_dot(theme.accent, 5.0))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.accent)
                                            .child(review_heading),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(16.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .line_clamp(2)
                                    .when(is_rtl_text(&summary), |el| el.text_right())
                                    .child(summary),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.muted)
                                    .line_clamp(1)
                                    .when(is_rtl_text(&window_line), |el| el.text_right())
                                    .child(window_line),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .when(rtl_ui, |el| el.flex_row_reverse())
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
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(12.))
                    .bg(theme.surface_alt)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_none()
                            .w(px(2.))
                            .h(px(28.))
                            .rounded_full()
                            .bg(theme.accent_2),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .pt(px(1.))
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(theme.text)
                            .line_clamp(3)
                            .overflow_hidden()
                            .when(rtl, |el| el.text_right())
                            .child(answer.clone()),
                    )
                    .child(
                        div()
                            .id("answer-dismiss")
                            .role(gpui::Role::Button)
                            .aria_label(i18n::dismiss(lang))
                            .aria_keyshortcuts(i18n::keyboard_shortcut_escape(lang))
                            .size(px(24.))
                            .rounded_full()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_raised))
                            .on_click(cx.listener(Self::on_answer_dismiss))
                            .child(div().text_size(px(13.)).text_color(theme.muted).child("×")),
                    )
                    .into_any_element()
            } else {
                let rtl = is_rtl_text(&error);
                let show_settings_link = i18n::error_offers_settings(&error);
                div()
                    .id("sky-error")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(12.))
                    .bg(theme.danger_soft)
                    .border_1()
                    .border_color(theme.danger)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.danger)
                            .line_clamp(3)
                            .overflow_hidden()
                            .when(rtl, |el| el.text_right())
                            .child(error.clone()),
                    )
                    .when(show_settings_link, |el| {
                        el.child(
                            div()
                                .id("error-open-settings")
                                .role(gpui::Role::Button)
                                .aria_label(i18n::open_settings(lang))
                                .px(px(8.))
                                .h(px(24.))
                                .rounded(px(8.))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border_strong)
                                .text_size(px(11.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .flex()
                                .flex_none()
                                .items_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_raised))
                                .on_click(cx.listener(Self::on_gear_click))
                                .child(i18n::settings(lang)),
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
            .when(rtl_ui, |el| el.text_right())
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::open_settings_action))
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
        toggled: Option<bool>,
        description: Option<&'static str>,
        rtl: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div()
            .id(("settings-row", idx))
            .role(role)
            .aria_label(format!("{label}: {value}"));
        if let Some(desc) = description {
            row = row.aria_description(desc);
        }
        if let Some(toggled) = toggled {
            row = row.aria_toggled(if toggled {
                Toggled::True
            } else {
                Toggled::False
            });
        }
        let trailing: AnyElement = if let Some(on) = toggled {
            let track = if on {
                theme.accent
            } else {
                theme.border_strong
            };
            let knob = if on { theme.accent_text } else { theme.surface };
            div()
                .w(px(26.))
                .h(px(14.))
                .p(px(2.))
                .rounded_full()
                .bg(track)
                .flex()
                .items_center()
                .when(on, |el| el.justify_end())
                .when(!on, |el| el.justify_start())
                .child(div().size(px(10.)).rounded_full().bg(knob))
                .into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(value)
                .into_any_element()
        };
        let row = row
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .when(rtl, |el| el.flex_row_reverse())
            .h(px(28.))
            .px(px(9.))
            .rounded(px(9.))
            .border_1()
            .border_color(if focused {
                theme.focus_ring
            } else {
                rgba(0x00000000)
            })
            .when(focused, |el| el.bg(theme.surface_raised))
            .cursor_pointer()
            .hover(|s| s.bg(theme.surface_raised))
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
            .child(trailing);
        row.into_any_element()
    }

    fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let lang = store.language();
        let rtl = i18n::is_persian(lang);
        let theme = Theme::resolve(store.settings.appearance, window.appearance());
        let settings = store.settings.clone();
        let focus = store.settings_focus;
        let summary = store.current_profile_summary();
        let statuses = store.model_status.clone();
        let operation = store.model_operation.clone();
        let settings_error = store.settings_error.clone();
        let speech_error = store.speech_error.clone();
        let permissions = store.permissions;
        let offline = !store.backend_online;
        let model_ops_available = store.model_operations_available();
        let server_status = store.model_backend.server_status();
        let model_server_status = model_server_status_label(lang, &server_status);
        let server_ready = matches!(server_status, ModelServerStatus::Ready { .. });

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .when(rtl, |el| el.flex_row_reverse())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(rtl, |el| el.flex_row_reverse())
                    .child(icons::brand_mark(theme, 24.0))
                    .child(
                        div()
                            .id("settings-heading")
                            .role(gpui::Role::Heading)
                            .aria_label(i18n::settings_heading(lang))
                            .text_size(px(19.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::settings_heading(lang)),
                    ),
            )
            .child(
                div()
                    .id("settings-close")
                    .role(gpui::Role::Button)
                    .aria_label(i18n::settings_close(lang))
                    .size(px(28.))
                    .rounded_full()
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_raised))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| s.close_settings(cx));
                        this.sync_layout(window, cx);
                    }))
                    .child(div().text_size(px(15.)).text_color(theme.text).child("×")),
            );

        let info_row = |label: String, value: String, theme: Theme| -> AnyElement {
            div()
                .flex()
                .items_center()
                .justify_between()
                .when(rtl, |el| el.flex_row_reverse())
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.muted)
                        .child(value),
                )
                .into_any_element()
        };

        let summary_block = if let Some(summary) = &summary {
            let model_lines: Vec<AnyElement> =
                summary
                    .model_ids
                    .iter()
                    .filter_map(|id| {
                        let spec = self.store.read(cx).models.models.get(id).cloned();
                        let status = statuses.get(id);
                        let spec = spec?;
                        let status_label = status
                            .map(|s| model_status_label(lang, s))
                            .unwrap_or_else(|| i18n::unknown(lang).to_string());
                        let ready = status.map(|s| s.is_ready()).unwrap_or(false);
                        Some(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .when(rtl, |el| el.flex_row_reverse())
                                .child(div().text_size(px(11.5)).text_color(theme.text).child(
                                    format!(
                                        "{} · {:.2} GiB",
                                        spec.title,
                                        spec.total_size_mib() / 1024.0
                                    ),
                                ))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(if ready { theme.accent } else { theme.amber })
                                        .child(status_label),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect();
            let licenses = summary.licenses.join(" · ");
            let estimate = localized_estimate(lang, summary);
            div()
                .id("settings-profile-summary")
                .flex()
                .flex_col()
                .gap(px(5.))
                .p(px(10.))
                .rounded(px(12.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .when(rtl, |el| el.flex_row_reverse())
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
                                .child(estimate),
                        ),
                )
                .children(model_lines)
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.muted)
                        .child(i18n::license_line(lang, &licenses)),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(if server_ready {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .child(i18n::server_line(lang, &model_server_status)),
                )
                .into_any_element()
        } else {
            div()
                .text_size(px(12.))
                .text_color(theme.danger)
                .child(i18n::no_model_profile_selected(lang))
                .into_any_element()
        };

        let on_off = |b: bool| if b { i18n::on(lang) } else { i18n::off(lang) }.to_string();

        let rows = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(4.))
            .rounded(px(13.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .child(self.settings_row(
                0,
                i18n::row_model_profile(lang).into(),
                settings.model_profile.clone(),
                theme,
                focus == 0,
                gpui::Role::Button,
                None,
                Some(i18n::hint_model_profile(lang)),
                rtl,
                cx,
            ))
            .child(self.settings_row(
                1,
                i18n::row_language(lang).into(),
                language_label(lang, settings.language).into(),
                theme,
                focus == 1,
                gpui::Role::Button,
                None,
                None,
                rtl,
                cx,
            ))
            .child(self.settings_row(
                2,
                i18n::row_appearance(lang).into(),
                appearance_label(lang, settings.appearance).into(),
                theme,
                focus == 2,
                gpui::Role::Button,
                None,
                None,
                rtl,
                cx,
            ))
            .child(self.settings_row(
                3,
                i18n::row_share_control_names(lang).into(),
                on_off(settings.share_control_names),
                theme,
                focus == 3,
                gpui::Role::Switch,
                Some(settings.share_control_names),
                Some(i18n::hint_share_control_names(lang)),
                rtl,
                cx,
            ))
            .child(self.settings_row(
                4,
                i18n::row_reduced_motion(lang).into(),
                on_off(settings.reduced_motion),
                theme,
                focus == 4,
                gpui::Role::Switch,
                Some(settings.reduced_motion),
                Some(i18n::hint_reduced_motion(lang)),
                rtl,
                cx,
            ))
            .child(self.settings_row(
                5,
                i18n::row_speak_answers(lang).into(),
                on_off(settings.tts_enabled),
                theme,
                focus == 5,
                gpui::Role::Switch,
                Some(settings.tts_enabled),
                Some(i18n::hint_speak_answers(lang)),
                rtl,
                cx,
            ))
            .child(self.settings_row(
                6,
                i18n::row_pointer_tolerance(lang).into(),
                pointer_label(lang, settings.pointer_mode).into(),
                theme,
                focus == 6,
                gpui::Role::Button,
                None,
                Some(i18n::hint_pointer_tolerance(lang)),
                rtl,
                cx,
            ))
            .child(self.settings_row(
                7,
                i18n::row_local_logs(lang).into(),
                on_off(settings.logs_enabled),
                theme,
                focus == 7,
                gpui::Role::Switch,
                Some(settings.logs_enabled),
                Some(i18n::hint_local_logs(lang)),
                rtl,
                cx,
            ));

        let download_btn = div()
            .id("model-download")
            .role(gpui::Role::Button)
            .aria_label(if model_ops_available {
                i18n::download_model_files(lang)
            } else {
                i18n::download_model_files_unavailable(lang)
            })
            .px(px(10.))
            .h(px(26.))
            .rounded(px(8.))
            .bg(theme.accent)
            .text_color(theme.accent_text)
            .font_weight(gpui::FontWeight::SEMIBOLD)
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
            .child(i18n::action_download(lang));
        let load_btn = div()
            .id("model-load")
            .role(gpui::Role::Button)
            .aria_label(if model_ops_available {
                i18n::load_model(lang)
            } else {
                i18n::load_model_unavailable(lang)
            })
            .px(px(10.))
            .h(px(26.))
            .rounded(px(8.))
            .bg(theme.surface_alt)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .font_weight(gpui::FontWeight::MEDIUM)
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
            .child(i18n::action_load(lang));
        let stop_btn = div()
            .id("model-stop")
            .role(gpui::Role::Button)
            .aria_label(if model_ops_available {
                i18n::stop_model_server(lang)
            } else {
                i18n::stop_model_server_unavailable(lang)
            })
            .px(px(10.))
            .h(px(26.))
            .rounded(px(8.))
            .bg(theme.surface_alt)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .font_weight(gpui::FontWeight::MEDIUM)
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
            .child(i18n::action_stop(lang));
        let operation_label = match &operation {
            Some((msg, ok)) => {
                let short: String = msg.chars().take(70).collect();
                if *ok {
                    short
                } else {
                    format!("! {short}")
                }
            }
            None => i18n::model_actions(lang).to_string(),
        };
        let model_action_row = div()
            .id("settings-model-actions")
            .flex()
            .items_center()
            .justify_between()
            .when(rtl, |el| el.flex_row_reverse())
            .h(px(34.))
            .px(px(10.))
            .rounded(px(10.))
            .bg(theme.surface)
            .border_1()
            .border_color(if focus == 8 {
                theme.focus_ring
            } else {
                theme.border
            })
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.text)
                    .child(operation_label),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .when(rtl, |el| el.flex_row_reverse())
                    .child(download_btn)
                    .child(load_btn)
                    .child(stop_btn),
            )
            .into_any_element();

        let speech_block = div()
            .id("settings-speech")
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(9.))
            .rounded(px(12.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(i18n::speech_heading(lang)),
            )
            .child(info_row(
                i18n::speech_status_language(lang).into(),
                language_label(lang, settings.language).into(),
                theme,
            ))
            .child(info_row(
                i18n::speech_status_tts(lang).into(),
                on_off(settings.tts_enabled),
                theme,
            ))
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted)
                    .child(i18n::speech_engine_note(lang)),
            )
            .children(speech_error.map(|err| {
                div()
                    .text_size(px(10.5))
                    .text_color(theme.danger)
                    .child(format!("{}: {err}", i18n::voice_error_prefix(lang)))
            }));

        let perm_row = |name: &str, state: sky_platform::PermissionState| -> AnyElement {
            let color = match state {
                sky_platform::PermissionState::Granted => theme.accent,
                sky_platform::PermissionState::Denied => theme.danger,
                sky_platform::PermissionState::NotRequired => theme.muted,
                sky_platform::PermissionState::Unknown => theme.amber,
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .when(rtl, |el| el.flex_row_reverse())
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text)
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(color)
                        .child(permission_state_label(lang, state)),
                )
                .into_any_element()
        };
        let permissions_block = div()
            .id("settings-permissions")
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(9.))
            .rounded(px(12.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(i18n::permissions_heading(lang)),
            )
            .child(perm_row(
                i18n::permission_screen_capture(lang),
                permissions.screen_capture,
            ))
            .child(perm_row(
                i18n::permission_input_control(lang),
                permissions.input_control,
            ))
            .child(perm_row(
                i18n::permission_microphone(lang),
                permissions.microphone,
            ))
            .child(perm_row(
                i18n::permission_accessibility(lang),
                permissions.accessibility,
            ));

        let back_row = self.settings_row(
            SETTINGS_ROW_BACK,
            i18n::row_back_to_bar(lang).into(),
            "Esc".into(),
            theme,
            focus == SETTINGS_ROW_BACK,
            gpui::Role::Button,
            None,
            None,
            rtl,
            cx,
        );

        let privacy = div()
            .id("settings-privacy")
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(9.))
            .rounded(px(12.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(i18n::privacy_heading(lang)),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted)
                    .child(i18n::privacy_body(lang)),
            );

        let about = div()
            .id("settings-about")
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(9.))
            .rounded(px(12.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(i18n::about_heading(lang)),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted)
                    .child(i18n::about_body(lang)),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted)
                    .child(format!("sky {}", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.muted)
                    .child(i18n::license_line(
                        lang,
                        &summary
                            .as_ref()
                            .map(|s| s.licenses.join(" · "))
                            .unwrap_or_default(),
                    )),
            );

        let chip = if offline {
            i18n::chip_offline(lang)
        } else {
            i18n::chip_online(lang)
        };

        div()
            .id("sky-settings-root")
            .role(gpui::Role::Application)
            .aria_label(i18n::settings_app_label(lang))
            .size_full()
            .key_context("Settings")
            .when(rtl, |el| el.text_right())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::open_settings_action))
            .on_action(cx.listener(Self::settings_up))
            .on_action(cx.listener(Self::settings_down))
            .on_action(cx.listener(Self::settings_left))
            .on_action(cx.listener(Self::settings_right))
            .on_action(cx.listener(Self::settings_activate))
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(14.))
            .bg(theme.surface_alt)
            .text_color(theme.text)
            .overflow_y_scroll()
            .track_scroll(&self.settings_scroll)
            .child(header)
            .child(summary_block)
            .child(rows)
            .child(model_action_row)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_start()
                    .when(rtl, |el| el.flex_row_reverse())
                    .child(div().flex_1().min_w(px(0.)).child(speech_block))
                    .child(div().flex_1().min_w(px(0.)).child(permissions_block)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_start()
                    .when(rtl, |el| el.flex_row_reverse())
                    .child(div().flex_1().min_w(px(0.)).child(privacy))
                    .child(div().flex_1().min_w(px(0.)).child(about)),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(theme.muted)
                    .child(i18n::keyboard_hint_settings(lang)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(rtl, |el| el.flex_row_reverse())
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
                    .child(i18n::settings_error_line(lang, &msg))
            }))
            .into_any_element()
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
            .px(px(14.))
            .h(px(32.))
            .rounded(px(9.))
            .when(primary, |el| {
                el.bg(theme.accent)
                    .text_color(theme.accent_text)
                    .border_1()
                    .border_color(theme.accent)
            })
            .when(!primary, |el| {
                el.bg(theme.surface)
                    .border_1()
                    .border_color(theme.border_strong)
                    .text_color(theme.text)
            })
            .text_size(px(12.))
            .font_weight(if primary {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .flex()
            .items_center()
            .when(enabled, |el| {
                el.cursor_pointer().hover(|s| {
                    if primary {
                        s.opacity(0.9)
                    } else {
                        s.bg(theme.surface_raised)
                    }
                })
            })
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
        let rtl = i18n::is_persian(lang);
        let theme = Theme::resolve(store.settings.appearance, window.appearance());
        let step = store.onboarding_step.min(ONBOARDING_STEPS - 1);
        let permissions = store.permissions;
        let summary = store.current_profile_summary();
        let statuses = store.model_status.clone();
        let operation = store.model_operation.clone();
        let model_ops_available = store.model_operations_available();

        let progress = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .children((0..ONBOARDING_STEPS).map(|i| {
                let w = if i == step { 18.0 } else { 6.0 };
                let color = if i == step {
                    theme.accent
                } else if i < step {
                    theme.accent_2
                } else {
                    theme.border_strong
                };
                div().w(px(w)).h(px(3.)).rounded_full().bg(color)
            }));
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .when(rtl, |el| el.flex_row_reverse())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(rtl, |el| el.flex_row_reverse())
                    .child(progress)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .child(i18n::step_label(lang, step + 1, ONBOARDING_STEPS)),
                    ),
            )
            .child(
                div()
                    .id("onboarding-skip-top")
                    .role(gpui::Role::Button)
                    .aria_label(i18n::onboarding_skip_label(lang))
                    .px(px(9.))
                    .h(px(24.))
                    .rounded(px(8.))
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_raised))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.store.update(cx, |s, cx| s.onboarding_skip(cx));
                        this.sync_layout(window, cx);
                    }))
                    .child(i18n::onboarding_skip(lang)),
            );

        let content: AnyElement = match step {
            0 => {
                let feature = |dot_color, text: String| {
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .when(rtl, |el| el.flex_row_reverse())
                        .child(
                            div()
                                .flex_none()
                                .mt(px(5.5))
                                .size(px(5.))
                                .rounded_full()
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .line_height(px(17.))
                                .text_color(theme.text)
                                .child(text),
                        )
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(rtl, |el| el.flex_row_reverse())
                            .child(icons::brand_mark(theme, 42.0))
                            .child(
                                div()
                                    .text_size(px(30.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child("sky"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(i18n::onboarding_welcome_title(lang)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.))
                            .p(px(12.))
                            .rounded(px(14.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .child(feature(
                                theme.accent,
                                i18n::onboarding_welcome_local(lang).to_string(),
                            ))
                            .child(feature(
                                theme.accent_2,
                                i18n::onboarding_welcome_active(lang).to_string(),
                            ))
                            .child(feature(
                                theme.subtle,
                                i18n::onboarding_welcome_offline(lang).to_string(),
                            )),
                    )
                    .child(div().flex().gap_2().mt_auto().child(
                        self.onboarding_button_with_enabled(
                            "onboarding-next",
                            i18n::onboarding_get_started(lang).into(),
                            true,
                            true,
                            theme,
                            cx,
                            |this, _w, cx| {
                                this.store.update(cx, |s, cx| s.onboarding_next(cx));
                            },
                        ),
                    ))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(theme.muted)
                            .child(i18n::keyboard_hint_onboarding(lang)),
                    )
                    .into_any_element()
            }
            1 => {
                let perm_row = |name: &str, state: sky_platform::PermissionState| -> AnyElement {
                    let color = match state {
                        sky_platform::PermissionState::Granted => theme.accent_2,
                        sky_platform::PermissionState::Denied => theme.danger,
                        sky_platform::PermissionState::NotRequired => theme.muted,
                        sky_platform::PermissionState::Unknown => theme.amber,
                    };
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .when(rtl, |el| el.flex_row_reverse())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(rtl, |el| el.flex_row_reverse())
                                .child(icons::status_dot(color, 5.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text)
                                        .child(name.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(color)
                                .child(permission_state_label(lang, state)),
                        )
                        .into_any_element()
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
                            .aria_label(i18n::onboarding_permissions_heading(lang))
                            .text_size(px(20.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::onboarding_permissions_heading(lang)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.))
                            .p(px(12.))
                            .rounded(px(14.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .child(perm_row(
                                i18n::permission_screen_capture(lang),
                                permissions.screen_capture,
                            ))
                            .child(perm_row(
                                i18n::permission_input_control(lang),
                                permissions.input_control,
                            ))
                            .child(perm_row(
                                i18n::permission_microphone(lang),
                                permissions.microphone,
                            ))
                            .child(perm_row(
                                i18n::permission_accessibility(lang),
                                permissions.accessibility,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(i18n::onboarding_permissions_note(lang)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt_auto()
                            .when(rtl, |el| el.flex_row_reverse())
                            .child(self.onboarding_button_with_enabled(
                                "onboarding-back",
                                i18n::onboarding_back(lang).into(),
                                false,
                                true,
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
                                "onboarding-next",
                                i18n::onboarding_next(lang).into(),
                                true,
                                true,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store.update(cx, |s, cx| s.onboarding_next(cx));
                                },
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(theme.muted)
                            .child(i18n::keyboard_hint_onboarding(lang)),
                    )
                    .into_any_element()
            }
            2 => {
                let summary_block = if let Some(summary) = &summary {
                    let status_line = summary
                        .model_ids
                        .iter()
                        .map(|id| {
                            let status = statuses
                                .get(id)
                                .map(|s| model_status_label(lang, s))
                                .unwrap_or_else(|| i18n::unknown(lang).to_string());
                            format!("{id}: {status}")
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let estimate = localized_estimate(lang, summary);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(12.))
                        .rounded(px(14.))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(format!("{} — {}", summary.id, summary.intent)),
                        )
                        .child(div().text_size(px(12.)).text_color(theme.text).child(
                            i18n::onboarding_models_line(
                                lang,
                                &summary.model_ids.join(", "),
                                summary.total_mib / 1024.0,
                                &estimate,
                            ),
                        ))
                        .child(div().text_size(px(11.)).text_color(theme.muted).child(
                            i18n::onboarding_licenses_line(lang, &summary.licenses.join(" · ")),
                        ))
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
                    div()
                        .text_color(theme.danger)
                        .child(i18n::onboarding_no_profile(lang))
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
                            .aria_label(i18n::onboarding_model_heading(lang))
                            .text_size(px(20.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::onboarding_model_heading(lang)),
                    )
                    .child(summary_block)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(i18n::onboarding_model_note(lang)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt_auto()
                            .when(rtl, |el| el.flex_row_reverse())
                            .child(self.onboarding_button_with_enabled(
                                "onboarding-back",
                                i18n::onboarding_back(lang).into(),
                                false,
                                true,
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
                                i18n::action_download(lang).into(),
                                true,
                                model_ops_available,
                                theme,
                                cx,
                                |this, _w, cx| {
                                    this.store
                                        .update(cx, |s, cx| s.settings_download_selected(cx));
                                },
                            ))
                            .child(self.onboarding_button_with_enabled(
                                "onboarding-next",
                                i18n::onboarding_skip_local(lang).into(),
                                false,
                                true,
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
                let cmds = i18n::onboarding_commands(lang);
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .child(
                        div()
                            .id("onboarding-heading-c")
                            .role(gpui::Role::Heading)
                            .aria_label(i18n::onboarding_commands_heading(lang))
                            .text_size(px(20.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(i18n::onboarding_commands_heading(lang)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(i18n::onboarding_commands_note(lang)),
                    )
                    .children(cmds.iter().enumerate().map(|(i, cmd)| {
                        let cmd = *cmd;
                        let label = cmd.to_string();
                        div()
                            .id(("onboarding-cmd", i))
                            .role(gpui::Role::Button)
                            .aria_label(label.clone())
                            .flex()
                            .items_center()
                            .justify_between()
                            .when(rtl, |el| el.flex_row_reverse())
                            .h(px(34.))
                            .px(px(10.))
                            .rounded(px(10.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_raised))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.store
                                    .update(cx, |s, cx| s.onboarding_try_command(cmd, cx));
                                this.sync_layout(window, cx);
                            }))
                            .child(label)
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.accent)
                                    .child(if rtl { "←" } else { "→" }),
                            )
                    }))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .mt_auto()
                            .when(rtl, |el| el.flex_row_reverse())
                            .child(self.onboarding_button_with_enabled(
                                "onboarding-back",
                                i18n::onboarding_back(lang).into(),
                                false,
                                true,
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
                                "onboarding-finish",
                                i18n::onboarding_finish(lang).into(),
                                true,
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
            .aria_label(i18n::onboarding_app_label(lang))
            .size_full()
            .key_context("Settings")
            .when(rtl, |el| el.text_right())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::open_settings_action))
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
        // Global command to open settings (sidebar shortcut shown in aria).
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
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
            language: LanguageSetting::En,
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
    fn a11y_tree(
        window: &gpui::WindowHandle<SkyRoot>,
        cx: &mut VisualTestContext,
    ) -> serde_json::Value {
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        let json = window
            .update(&mut cx.cx, |_, window, _| window.debug_a11y_tree_json())
            .ok()
            .flatten()
            .expect("accessibility tree should be captured");
        serde_json::from_str(&json).expect("accessibility tree json")
    }

    fn a11y_nodes(tree: &serde_json::Value) -> Vec<&serde_json::Value> {
        tree.get("nodes")
            .and_then(|n| n.as_object())
            .map(|m| m.values().collect())
            .unwrap_or_default()
    }

    fn node_role(node: &serde_json::Value) -> &str {
        node.get("aria")
            .and_then(|a| a.get("role"))
            .and_then(|r| r.as_str())
            .unwrap_or("")
    }

    fn node_label(node: &serde_json::Value) -> &str {
        node.get("aria")
            .and_then(|a| a.get("label"))
            .and_then(|l| l.as_str())
            .unwrap_or("")
    }

    fn tree_has_role_label(tree: &serde_json::Value, role: &str, label: &str) -> bool {
        a11y_nodes(tree)
            .into_iter()
            .any(|n| node_role(n) == role && node_label(n) == label)
    }

    fn tree_has_label_prefix(tree: &serde_json::Value, role: &str, prefix: &str) -> bool {
        a11y_nodes(tree)
            .into_iter()
            .any(|n| node_role(n) == role && node_label(n).starts_with(prefix))
    }

    fn tree_node_with_label<'a>(
        tree: &'a serde_json::Value,
        label: &str,
    ) -> Option<&'a serde_json::Value> {
        a11y_nodes(tree)
            .into_iter()
            .find(|n| node_label(n) == label)
    }

    #[gpui::test]
    async fn fa_bar_renders_persian_rtl_and_accessibility_roles(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            language: LanguageSetting::Fa,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("fa-bar"),
        );
        let (store_entity, mut cx, window) = open_root(cx, store).await;

        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree, "Application", "sky"));
        assert!(tree_has_role_label(
            &tree,
            "TextInput",
            i18n::placeholder(LanguageSetting::Fa)
        ));
        assert!(tree_has_role_label(
            &tree,
            "Button",
            i18n::microphone(LanguageSetting::Fa)
        ));
        assert!(tree_has_role_label(
            &tree,
            "Button",
            i18n::send(LanguageSetting::Fa)
        ));
        assert!(tree_has_role_label(
            &tree,
            "Button",
            i18n::settings(LanguageSetting::Fa)
        ));
        assert!(tree_has_label_prefix(
            &tree,
            "Label",
            i18n::status_idle(LanguageSetting::Fa)
        ));
        let input_node = tree_node_with_label(&tree, i18n::placeholder(LanguageSetting::Fa))
            .expect("text input node");
        assert_eq!(node_role(input_node), "TextInput");
        let aria = input_node.get("aria").unwrap();
        assert!(aria
            .get("on_action")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().any(|v| v == "Focus"))
            .unwrap_or(false));

        // Typing Persian input updates the draft and paints RTL geometry.
        cx.simulate_input("سلام دنیا");
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.input_draft, "سلام دنیا");
        });
        assert!(sky_core::is_rtl_text("سلام دنیا"));
        // Rendering persists while the input holds RTL text.
        cx.run_until_parked();
        assert!(window.update(&mut cx.cx, |_, _, _| ()).is_ok());
    }

    #[gpui::test]
    async fn en_fa_switch_updates_placeholder_settings_ui_and_persists(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            language: LanguageSetting::En,
            ..Default::default()
        };
        let path = temp_settings_path("lang-switch");
        let store = make_store(settings, Arc::new(FakeDriver::new()), path.clone());
        let (store_entity, mut cx, window) = open_root(cx, store).await;

        let tree_en = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree_en, "Button", "Send"));
        assert!(tree_has_role_label(&tree_en, "Button", "Settings"));
        assert!(tree_has_role_label(
            &tree_en,
            "TextInput",
            "Ask or command…"
        ));

        // Cmd/Ctrl+, opens settings through the global action.
        cx.dispatch_action(OpenSettings);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.view, ViewMode::Settings);
            assert_eq!(s.language(), LanguageSetting::En);
        });

        // Row 1 is Language; Right cycles En -> Fa and saves JSON.
        cx.dispatch_action(SettingsDown);
        cx.dispatch_action(SettingsRight);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.settings_focus, 1);
            assert_eq!(s.settings.language, LanguageSetting::Fa);
        });
        let saved = Settings::load_from(&path).unwrap();
        assert_eq!(saved.language, LanguageSetting::Fa);

        let tree_fa = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree_fa, "Application", "تنظیمات sky"));
        assert!(tree_has_role_label(&tree_fa, "Heading", "تنظیمات"));
        assert!(tree_has_role_label(&tree_fa, "Button", "زبان: فارسی"));
        assert!(tree_has_role_label(
            &tree_fa,
            "Switch",
            "کاهش انیمیشن: خاموش"
        ));
        let switch_node = tree_node_with_label(&tree_fa, "کاهش انیمیشن: خاموش").unwrap();
        assert_eq!(switch_node["aria"]["toggled"].as_str(), Some("False"));
        assert_eq!(
            switch_node["aria"]["on_action"]
                .as_array()
                .map(|a| a.iter().any(|v| v == "Click")),
            Some(true)
        );
        assert!(tree_has_role_label(
            &tree_fa,
            "Button",
            "بازگشت به نوار: Esc"
        ));

        // Back to the bar with Esc: placeholder and labels are now Persian.
        cx.dispatch_action(Escape);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.view, ViewMode::Bar));
        let tree_bar_fa = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(
            &tree_bar_fa,
            "TextInput",
            "بپرسید یا فرمان دهید…"
        ));
        assert!(tree_has_role_label(&tree_bar_fa, "Button", "ارسال"));
    }

    #[gpui::test]
    async fn settings_toggles_reduced_motion_pointer_and_switches_persist(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            language: LanguageSetting::En,
            ..Default::default()
        };
        let path = temp_settings_path("settings-toggles");
        let store = make_store(settings, Arc::new(FakeDriver::new()), path.clone());
        let (store_entity, mut cx, window) = open_root(cx, store).await;

        cx.dispatch_action(OpenSettings);
        cx.run_until_parked();
        // Move to Pointer tolerance (row 6) and switch Sensitive -> Standard.
        for _ in 0..6 {
            cx.dispatch_action(SettingsDown);
        }
        cx.dispatch_action(SettingsRight);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.settings_focus, 6);
            assert_eq!(
                s.settings.pointer_mode,
                sky_core::config::PointerMode::Standard
            );
        });

        // Schedule a synthetic worker event channel to verify on/off switches
        // keep default-off and persisted state.
        let tree = a11y_tree(&window, &mut cx);
        let pointer_node = tree_node_with_label(&tree, "Pointer tolerance: Standard").unwrap();
        assert_eq!(node_role(pointer_node), "Button");

        // Reduced motion (row 4): toggle on, verify app-level motion flag and save.
        cx.dispatch_action(SettingsUp);
        cx.dispatch_action(SettingsUp);
        cx.dispatch_action(SettingsActivate);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.settings_focus, 4);
            assert!(s.settings.reduced_motion);
        });
        assert!(cx.read(|app| app.reduce_motion()));
        let saved = Settings::load_from(&path).unwrap();
        assert!(saved.reduced_motion);
        assert_eq!(saved.pointer_mode, sky_core::config::PointerMode::Standard);
        assert!(!saved.share_control_names);
        let tree = a11y_tree(&window, &mut cx);
        let motion_node = tree_node_with_label(&tree, "Reduced motion: On").unwrap();
        assert_eq!(node_role(motion_node), "Switch");
        assert_eq!(motion_node["aria"]["toggled"].as_str(), Some("True"));
    }

    #[gpui::test]
    async fn bar_phases_render_localized_status_and_models_stay_honest(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            language: LanguageSetting::En,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("bar-phases"),
        );
        let (store_entity, mut cx, window) = open_root(cx, store).await;

        store_entity.update(&mut cx.cx, |s, cx| {
            s.bar.begin_listening(i18n::status_listening(s.language()));
            cx.notify();
        });
        cx.run_until_parked();
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_label_prefix(&tree, "Label", "Listening…"));
        assert!(tree_has_role_label(&tree, "Button", "Stop microphone"));
        assert!(tree_has_role_label(&tree, "Button", "Stop"));

        store_entity.update(&mut cx.cx, |s, cx| {
            s.bar.begin_thinking(i18n::status_thinking(s.language()));
            s.overlay.record_submit(Instant::now());
            s.overlay
                .apply_action(&sky_core::Action::label("Hello"), Instant::now());
            cx.notify();
        });
        cx.run_until_parked();
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_label_prefix(&tree, "Label", "Thinking locally…"));
        assert!(tree_has_role_label(&tree, "Button", "Stop"));

        // Esc stops busy work and renders localized "Stopped" via the escape flag.
        cx.dispatch_action(Escape);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.bar.phase, BarPhase::Idle);
            assert!(s.bar.status.is_empty());
            assert!(s.bar.was_escape_stopped());
        });
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_label_prefix(&tree, "Label", "Stopped"));

        store_entity.update(&mut cx.cx, |s, cx| {
            s.bar.pause(i18n::status_paused(s.language()));
            cx.notify();
        });
        cx.run_until_parked();
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_label_prefix(
            &tree,
            "Label",
            "Paused · you took control"
        ));

        store_entity.update(&mut cx.cx, |s, cx| {
            s.bar
                .answer("Two plus two is four.", i18n::status_done(s.language()));
            cx.notify();
        });
        cx.run_until_parked();
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree, "Button", "Dismiss"));
        assert!(tree_has_label_prefix(&tree, "Label", "Done"));

        store_entity.update(&mut cx.cx, |s, cx| {
            s.bar.error(
                i18n::offline_message(s.language()),
                i18n::status_error(s.language()),
            );
            cx.notify();
        });
        cx.run_until_parked();
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree, "Button", "Open Settings"));
        assert!(tree_has_label_prefix(&tree, "Label", "Error"));
    }

    #[gpui::test]
    async fn history_keyboard_and_open_settings_shortcut(cx: &mut TestAppContext) {
        let settings = Settings {
            onboarding_done: true,
            language: LanguageSetting::En,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("history-keys"),
        );
        let (store_entity, mut cx, _window) = open_root(cx, store).await;
        cx.cx.update(|cx| cx.bind_keys(key_bindings()));

        cx.simulate_input("label Hello");
        cx.dispatch_action(Submit);
        pump_gpui(&store_entity, &mut cx, |s| {
            s.completed_turns >= 1 && s.bar.phase == BarPhase::Answer
        });
        cx.simulate_input("draft text");
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.input_draft, "draft text"));

        cx.simulate_keystrokes("up");
        store_entity.read_with(&cx, |s, _| assert_eq!(s.input_draft, "label Hello"));
        cx.simulate_keystrokes("down");
        store_entity.read_with(&cx, |s, _| assert_eq!(s.input_draft, "draft text"));

        // Esc clears the answer, then Ctrl+, opens Settings from the bar.
        cx.dispatch_action(Escape);
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-,");
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.view, ViewMode::Settings));
    }

    #[gpui::test]
    async fn review_approve_once_and_cancel_with_localized_fa_accessibility(
        cx: &mut TestAppContext,
    ) {
        let settings = Settings {
            onboarding_done: true,
            language: LanguageSetting::Fa,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("review-fa"),
        );
        let (store_entity, mut cx, window) = open_root(cx, store).await;

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        store_entity.update(&mut cx.cx, |s, cx| {
            s.review.present_pending(PendingAction {
                id: 1,
                action: Action::Click {
                    x: Some(500.0),
                    y: Some(200.0),
                },
                summary: "Click at (500, 200)".into(),
                created_ms: now_ms,
                expires_ms: now_ms + 45_000,
                window: Some("Writer".into()),
            });
            s.bar
                .begin_thinking(i18n::status_waiting_approval(s.language()));
            cx.notify();
        });
        cx.run_until_parked();
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree, "Dialog", "اجازه می‌دهید؟"));
        assert!(tree_has_role_label(&tree, "Button", "اجازه یک‌بار"));
        assert!(tree_has_role_label(&tree, "Button", "لغو"));
        let dialog = tree_node_with_label(&tree, "اجازه می‌دهید؟").unwrap();
        let description = dialog["aria"]["description"].as_str().unwrap();
        assert!(description.contains("کلیک"));
        assert!(description.contains("Writer"));

        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.review.focus(), ReviewFocus::AllowOnce);
        });
        // Enter on focused Allow once approves exactly once.
        cx.dispatch_action(ReviewActivate);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert!(!s.review.is_pending());
            assert_eq!(s.bar.phase, BarPhase::Thinking);
        });

        // Focus Cancel and activate: nothing executes, bar returns Idle/Stopped.
        store_entity.update(&mut cx.cx, |s, cx| {
            s.review.present_pending(PendingAction {
                id: 2,
                action: Action::Type {
                    text: "hello".into(),
                },
                summary: "Type hello".into(),
                created_ms: now_ms,
                expires_ms: now_ms + 45_000,
                window: None,
            });
            s.bar
                .begin_thinking(i18n::status_waiting_approval(s.language()));
            cx.notify();
        });
        cx.dispatch_action(ReviewFocusNext);
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.review.focus(), ReviewFocus::Cancel);
        });
        cx.dispatch_action(ReviewActivate);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert!(!s.review.is_pending());
            assert_eq!(s.bar.phase, BarPhase::Idle);
            assert_eq!(s.bar.status, i18n::status_stopped(s.language()));
        });
    }

    #[gpui::test]
    async fn onboarding_keyboard_navigation_skip_and_finish_persist(cx: &mut TestAppContext) {
        let path = temp_settings_path("onboarding-keys");
        let store = make_store(
            Settings::default(),
            Arc::new(FakeDriver::new()),
            path.clone(),
        );
        let (store_entity, mut cx, _window) = open_root(cx, store).await;
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.view, ViewMode::Onboarding);
            assert_eq!(s.onboarding_step, 0);
        });

        // Right goes forward, Left goes back, Enter on step 0 advances.
        cx.dispatch_action(SettingsRight);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.onboarding_step, 1));
        cx.dispatch_action(SettingsLeft);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.onboarding_step, 0));
        cx.dispatch_action(SettingsActivate);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.onboarding_step, 1));

        // Esc from step 0 skips offline and saves onboarding_done.
        cx.dispatch_action(SettingsLeft);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.onboarding_step, 0));
        cx.dispatch_action(Escape);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.view, ViewMode::Bar);
            assert!(s.settings.onboarding_done);
        });
        let saved = Settings::load_from(&path).unwrap();
        assert!(saved.onboarding_done);
    }

    #[gpui::test]
    async fn onboarding_finish_with_keyboard_persists(cx: &mut TestAppContext) {
        let path = temp_settings_path("onboarding-finish-keys");
        let store = make_store(
            Settings::default(),
            Arc::new(FakeDriver::new()),
            path.clone(),
        );
        let (store_entity, mut cx, _window) = open_root(cx, store).await;
        for _ in 0..3 {
            cx.dispatch_action(SettingsRight);
            cx.run_until_parked();
        }
        store_entity.read_with(&cx, |s, _| assert_eq!(s.onboarding_step, 3));
        cx.dispatch_action(SettingsActivate);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| {
            assert_eq!(s.view, ViewMode::Bar);
            assert!(s.settings.onboarding_done);
        });
        assert!(Settings::load_from(&path).unwrap().onboarding_done);
    }
    #[gpui::test]
    async fn fa_onboarding_renders_localized_skip_actions_and_permissions_step(
        cx: &mut TestAppContext,
    ) {
        let settings = Settings {
            language: LanguageSetting::Fa,
            ..Default::default()
        };
        let store = make_store(
            settings,
            Arc::new(FakeDriver::new()),
            temp_settings_path("onboarding-fa"),
        );
        let (store_entity, mut cx, window) = open_root(cx, store).await;
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree, "Application", "راه‌اندازی sky"));
        assert!(tree_has_role_label(&tree, "Button", "رد کردن راه‌اندازی"));
        assert!(tree_has_role_label(&tree, "Button", "شروع"));

        cx.dispatch_action(SettingsRight);
        cx.run_until_parked();
        store_entity.read_with(&cx, |s, _| assert_eq!(s.onboarding_step, 1));
        let tree = a11y_tree(&window, &mut cx);
        assert!(tree_has_role_label(&tree, "Heading", "مجوزها"));
        assert!(tree_has_role_label(&tree, "Button", "قبلی"));
        assert!(tree_has_role_label(&tree, "Button", "بعدی"));
        assert!(tree_has_role_label(&tree, "Button", "رد کردن راه‌اندازی"));
    }
}
