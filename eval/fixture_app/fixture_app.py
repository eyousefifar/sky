#!/usr/bin/env python3
"""Eval-only GTK3 fixture window for `A-TASK-LOOP` live task evaluation.

This is test tooling under `eval/` only — never shipped with the app. It opens a
small, deterministic window with a text entry, an "Add Note" button, an
"Enable Reminders" checkbox, and a scrollable list. Every interaction is written
atomically to `--state PATH` as JSON so the Rust harness can verify the final
fixture state without reading pixels or private windows.

Runs headless helpers without GTK:
  --self-test             pure state-machine self-test
  --init-state PATH       write the initial state JSON and exit
"""

import argparse
import json
import os
import signal
import sys

APP = "sky-eval-fixture"
INITIAL_NOTE = "Buy milk"
VISIBLE_LIST_ROWS = 24


def initial_state(title, pid=None):
    return {
        "schema": 1,
        "app": APP,
        "ready": False,
        "pid": pid,
        "window_title": title,
        "typed_text": "",
        "add_note_clicks": 0,
        "notes": [],
        "reminders": False,
        "scrolled": False,
        "scroll_value": 0.0,
        "last_event": "init",
        "targets": {},
    }


def save_state(path, state):
    """Atomic JSON write so the harness never sees a partial state file."""
    directory = os.path.dirname(os.path.abspath(path)) or "."
    os.makedirs(directory, exist_ok=True)
    tmp = f"{path}.{os.getpid()}.tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(state, f, sort_keys=True, indent=2)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


class FixtureModel:
    """Pure state transitions reused by the GTK callbacks and --self-test."""

    def __init__(self, state):
        self.state = state

    def text_changed(self, text):
        self.state["typed_text"] = text
        self.state["last_event"] = "text_changed"

    def add_note(self):
        # Single-shot button: extra clicks do not append duplicates.
        if self.state["add_note_clicks"] != 0:
            return False
        note = self.state["typed_text"].strip() or INITIAL_NOTE
        self.state["notes"].append(note)
        self.state["add_note_clicks"] = 1
        self.state["last_event"] = f"add_note:{note}"
        return True

    def set_reminders(self, active):
        self.state["reminders"] = bool(active)
        self.state["last_event"] = "reminders_on" if active else "reminders_off"

    def scroll_changed(self, value):
        value = float(value)
        if abs(value - float(self.state.get("scroll_value", 0.0))) < 0.01:
            return False
        self.state["scroll_value"] = round(value, 2)
        if value > 0.01:
            self.state["scrolled"] = True
        self.state["last_event"] = "scroll"
        return True


def self_test():
    # Task shape 1: click Add Note (default note), toggle reminders.
    s = initial_state("self-test")
    m = FixtureModel(s)
    assert m.add_note() is True
    assert m.add_note() is False
    m.set_reminders(True)
    assert s["add_note_clicks"] == 1
    assert s["notes"] == [INITIAL_NOTE]
    assert s["reminders"] is True

    # Task shape 2: type hello, click Add Note.
    s = initial_state("self-test")
    m = FixtureModel(s)
    m.text_changed("hello")
    assert m.add_note() is True
    assert s["typed_text"] == "hello"
    assert s["notes"] == ["hello"]
    assert s["add_note_clicks"] == 1

    # Task shape 3: scroll list, toggle reminders.
    s = initial_state("self-test")
    m = FixtureModel(s)
    assert m.scroll_changed(0.0) is False
    assert m.scroll_changed(180.0) is True
    m.set_reminders(True)
    assert s["scrolled"] is True
    assert s["scroll_value"] == 180.0
    assert s["reminders"] is True

    print(json.dumps({"ok": True, "cases": 3}))
    return 0


def run_gui(args):
    # COSMIC's XWayland drops XTest synthetic input and GTK3's default XI2
    # path ignores core XSendEvent synthetic events; core device events accept
    # window-targeted events from the guarded eval driver.
    os.environ.setdefault("GDK_CORE_DEVICE_EVENTS", "1")
    try:
        import gi

        gi.require_version("Gdk", "3.0")
        gi.require_version("Gtk", "3.0")
        from gi.repository import Gdk, GLib, Gtk
    except Exception as exc:  # pragma: no cover - environment dependent
        print(f"GTK3/PyGObject unavailable: {exc}", file=sys.stderr)
        return 2

    title = args.title
    state_path = args.state
    state = initial_state(title, os.getpid())
    model = FixtureModel(state)
    save_state(state_path, state)

    css = b"""
    window { background-color: #ffffff; }
    label, button, entry, checkbutton { color: #111111; font-size: 18px; }
    .sky-header { font-size: 24px; font-weight: bold; }
    .sky-button { min-height: 52px; min-width: 180px; padding: 10px 22px; }
    .note-row { padding: 8px 12px; }
    """
    provider = Gtk.CssProvider()
    provider.load_from_data(css)
    Gtk.StyleContext.add_provider_for_screen(
        Gdk.Screen.get_default(),
        provider,
        Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
    )

    window = Gtk.Window(title=title)
    window.set_default_size(780, 620)
    window.move(40, 40)
    window.set_keep_above(True)
    try:
        window.set_wmclass("sky-eval-fixture", "SkyEvalFixture")
    except Exception:
        pass

    outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14)
    outer.set_border_width(18)
    window.add(outer)

    header = Gtk.Label(label="Sky Eval Fixture")
    header.get_style_context().add_class("sky-header")
    header.set_halign(Gtk.Align.START)
    outer.pack_start(header, False, False, 0)

    entry_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
    entry_label = Gtk.Label(label="Note text")
    entry = Gtk.Entry()
    entry.set_placeholder_text("Type a note")
    entry.set_hexpand(True)
    entry.set_size_request(520, 48)
    entry_row.pack_start(entry_label, False, False, 0)
    entry_row.pack_start(entry, True, True, 0)
    outer.pack_start(entry_row, False, False, 0)

    controls = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=28)
    add_button = Gtk.Button(label="Add Note")
    add_button.get_style_context().add_class("sky-button")
    reminders = Gtk.CheckButton(label="Enable Reminders")
    controls.pack_start(add_button, False, False, 0)
    controls.pack_start(reminders, False, False, 0)
    outer.pack_start(controls, False, False, 0)

    list_label = Gtk.Label(label="Notes list")
    list_label.set_halign(Gtk.Align.START)
    outer.pack_start(list_label, False, False, 0)

    scrolled = Gtk.ScrolledWindow()
    scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.ALWAYS)
    scrolled.set_shadow_type(Gtk.ShadowType.IN)
    scrolled.set_size_request(720, 280)
    listbox = Gtk.ListBox()
    listbox.set_selection_mode(Gtk.SelectionMode.NONE)
    for i in range(1, VISIBLE_LIST_ROWS + 1):
        row = Gtk.ListBoxRow()
        label = Gtk.Label(label=f"List note {i:02d} — scrollable fixture row")
        label.set_halign(Gtk.Align.START)
        label.get_style_context().add_class("note-row")
        row.add(label)
        listbox.add(row)
    scrolled.add(listbox)
    outer.pack_start(scrolled, True, True, 0)

    def persist():
        save_state(state_path, state)

    def on_entry_changed(entry_widget):
        model.text_changed(entry_widget.get_text())
        persist()

    def on_add_note(_button):
        if model.add_note():
            add_button.set_sensitive(False)
            persist()

    def on_reminders_toggled(check):
        model.set_reminders(check.get_active())
        persist()

    def on_scroll(_adjustment):
        if not state["ready"]:
            return
        adj = scrolled.get_vadjustment()
        if model.scroll_changed(adj.get_value()):
            persist()

    entry.connect("changed", on_entry_changed)
    add_button.connect("clicked", on_add_note)
    reminders.connect("toggled", on_reminders_toggled)
    scrolled.get_vadjustment().connect("value-changed", on_scroll)

    def target_center(widget):
        translated = widget.translate_coordinates(window, 0, 0)
        if len(translated) == 3:
            ok, x, y = translated
        else:
            ok = True
            x, y = translated
        alloc = widget.get_allocation()
        win_w = window.get_allocated_width()
        win_h = window.get_allocated_height()
        if not ok or win_w <= 0 or win_h <= 0 or alloc.width <= 0 or alloc.height <= 0:
            return None
        return [
            round((x + alloc.width / 2) / win_w * 1000, 1),
            round((y + alloc.height / 2) / win_h * 1000, 1),
        ]

    def update_targets():
        state["targets"] = {
            "entry": target_center(entry),
            "add_note": target_center(add_button),
            "reminders": target_center(reminders),
            "notes_list": target_center(scrolled),
        }

    def mark_ready():
        if not state["ready"]:
            state["ready"] = True
            state["last_event"] = "ready"
            update_targets()
            persist()
            entry.grab_focus()
        return False

    def focus_entry():
        if not entry.is_focus():
            entry.grab_focus()
        return False

    def on_focus_in(_widget, _event):
        GLib.idle_add(focus_entry)
        return False

    def on_destroy(_widget):
        Gtk.main_quit()
        return False

    window.connect("destroy", on_destroy)
    window.connect("focus-in-event", on_focus_in)
    window.show_all()
    window.present()
    GLib.timeout_add(120, mark_ready)
    GLib.timeout_add(350, focus_entry)

    def handle_signal(_signum, _frame):
        GLib.idle_add(lambda: (Gtk.main_quit(), False)[1])

    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)
    Gtk.main()
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--init-state", metavar="PATH")
    parser.add_argument("--state", metavar="PATH")
    parser.add_argument("--title", default="Sky Eval Fixture")
    args = parser.parse_args()

    if args.self_test:
        return self_test()
    if args.init_state:
        title = args.title
        save_state(args.init_state, initial_state(title))
        return 0
    if not args.state:
        parser.error("--state PATH is required unless --self-test/--init-state is used")
    return run_gui(args)


if __name__ == "__main__":
    sys.exit(main())
