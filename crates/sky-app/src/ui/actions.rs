//! GPUI actions (keyboard shortcuts) for the bar, review sheet and settings.

use gpui::actions;

actions!(
    sky,
    [
        Submit,
        Escape,
        OpenSettings,
        HistoryPrev,
        HistoryNext,
        MoveLeft,
        MoveRight,
        SelectLeft,
        SelectRight,
        SelectAll,
        Backspace,
        Delete,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        SettingsUp,
        SettingsDown,
        SettingsLeft,
        SettingsRight,
        SettingsActivate,
        ReviewFocusNext,
        ReviewFocusPrev,
        ReviewActivate,
    ]
);
