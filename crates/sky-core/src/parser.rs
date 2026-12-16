//! Deterministic local command parser (fast path, zero model/screenshot calls).
//! English + Persian phrase tables, prefix stripping, literal `type`/`label`,
//! and the safe "a little more" scroll follow-up.

use crate::action::{canonical_app, validate_chord, Action};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Auto,
    En,
    Fa,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedCommand {
    Action(Action),
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocalCommand {
    Action(Action),
    Stop,
}

impl LocalCommand {
    pub fn action(&self) -> Option<&Action> {
        match self {
            LocalCommand::Action(a) => Some(a),
            LocalCommand::Stop => None,
        }
    }

    pub fn into_action(self) -> Option<Action> {
        match self {
            LocalCommand::Action(a) => Some(a),
            LocalCommand::Stop => None,
        }
    }
}

/// True if the first strong directional character is Persian/Arabic/Hebrew.
pub fn is_rtl_text(text: &str) -> bool {
    for c in text.chars() {
        let u = c as u32;
        if (0x0590..=0x05FF).contains(&u)
            || (0x0600..=0x06FF).contains(&u)
            || (0x0750..=0x077F).contains(&u)
            || (0x08A0..=0x08FF).contains(&u)
            || (0xFB50..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFF).contains(&u)
        {
            return true;
        }
        if c.is_ascii_alphabetic() {
            return false;
        }
    }
    false
}

fn strip_diacritics(s: &str) -> String {
    s.chars()
        .filter(|c| {
            let u = *c as u32;
            !((0x064B..=0x0652).contains(&u) || u == 0x0640)
        })
        .collect()
}

/// Lowercase, normalize whitespace/punctuation, strip diacritics/tatweel.
pub fn normalize_phrase(input: &str) -> String {
    let lowered = strip_diacritics(&input.trim().to_lowercase().replace('’', "'"));
    let mut out = String::with_capacity(lowered.len());
    let mut last_space = false;
    for c in lowered.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    let mut t = out.trim().to_string();
    loop {
        let before = t.len();
        t = t
            .trim_end_matches(|c: char| {
                matches!(c, '.' | '!' | '?' | '؟' | '۔' | '।' | '።' | '…' | ',' | '،')
            })
            .trim()
            .to_string();
        if t.len() == before {
            break;
        }
    }
    t
}

fn strip_prefixes(normalized: &str) -> String {
    let mut s = normalized.trim().to_string();
    loop {
        let before = s.clone();
        for p in [
            "hey sky, ",
            "hey sky ",
            "hey, sky ",
            "hey, sky, ",
            "open sky, ",
            "open sky ",
            "hey open sky, ",
            "hey open sky ",
            "sky, ",
            "sky ",
            "can you ",
            "could you ",
            "would you ",
            "please, ",
            "please ",
            "لطفا ",
            "لطفاً ",
            "میشه ",
            "می‌شه ",
            "می‌توانی ",
            "اسکای ",
            "hey ",
            "لطفا، ",
        ] {
            if let Some(rest) = s.strip_prefix(p) {
                s = rest.trim_start().to_string();
            }
        }
        if let Some(rest) = s.strip_suffix(", please") {
            s = rest.trim_end().to_string();
        } else if let Some(rest) = s.strip_suffix(" please") {
            s = rest.trim_end().to_string();
        } else if let Some(rest) = s.strip_suffix(" لطفا") {
            s = rest.trim_end().to_string();
        }
        if s == before {
            break;
        }
    }
    s
}

fn scroll_command(direction: &str, amount: Option<&str>) -> Option<Action> {
    let dy = match amount {
        None => 600,
        Some(a) if a.starts_with("a ") => 200,
        Some("more") | Some("again") => 600,
        Some(n) => n.parse::<i64>().ok()?,
    };
    if !(0..=3000).contains(&dy) {
        return None;
    }
    Some(Action::Scroll {
        dy: if direction == "up" { -dy } else { dy },
    })
}

fn press(text: &str) -> Option<LocalCommand> {
    validate_chord(text).ok()?;
    Some(LocalCommand::Action(Action::Press {
        text: text.to_string(),
    }))
}

/// Parse one input with no follow-up state. This is the fast-path entry point
/// for typed and transcribed commands.
pub fn parse_command(input: &str, language: Language) -> Option<LocalCommand> {
    parse_with_platform(input, language, false)
}

/// Platform-aware parse (`mac` selects macOS navigation chords).
pub fn parse_with_platform(input: &str, _language: Language, mac: bool) -> Option<LocalCommand> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }
    // Literal commands preserve content (including trailing spaces) after the
    // first separating space; only leading whitespace is ignored.
    let literal_raw = input.trim_start();

    if let Some(text) =
        strip_literal_prefix(literal_raw, &["type", "label", "تایپ کن", "بنویس", "برچسب"])
    {
        let (kind, text) = text;
        if text.is_empty() {
            return None;
        }
        return match kind {
            0 | 2 | 3 => Some(LocalCommand::Action(Action::Type {
                text: text.to_string(),
            })),
            _ => Some(LocalCommand::Action(Action::label(text))),
        };
    }
    if let Some(text) = case_insensitive_prefix_after_space(literal_raw, "type") {
        if !text.is_empty() {
            return Some(LocalCommand::Action(Action::Type {
                text: text.to_string(),
            }));
        }
    }
    if let Some(text) = case_insensitive_prefix_after_space(literal_raw, "label") {
        if !text.is_empty() {
            return Some(LocalCommand::Action(Action::label(text)));
        }
    }
    // Also allow `type` preserved when input has leading prefix stripped? Opensky
    // checks literal on raw input before prefix stripping; keep that behavior.

    let normalized = normalize_phrase(raw);
    let text = strip_prefixes(&normalized);
    if text.is_empty() {
        return None;
    }
    // Literal type/label after a stripped wake/prefix phrase (e.g. "hey sky type hello").
    if let Some(rest) = text.strip_prefix("type ") {
        if !rest.is_empty() {
            return Some(LocalCommand::Action(Action::Type {
                text: rest.to_string(),
            }));
        }
    }
    if let Some(rest) = text.strip_prefix("label ") {
        if !rest.is_empty() {
            return Some(LocalCommand::Action(Action::label(rest)));
        }
    }

    // Stop
    if matches!(
        text.as_str(),
        "stop" | "cancel" | "never mind" | "توقف" | "لغو" | "لغو کن" | "بس کن" | "توقف کن"
    ) {
        return Some(LocalCommand::Stop);
    }

    // Open app / folder (aliases, multi-word names allowed).
    if let Some(rest) = text.strip_prefix("open ") {
        let rest = rest
            .strip_prefix("the ")
            .or_else(|| rest.strip_prefix("my "))
            .unwrap_or(rest);
        let name = rest
            .strip_suffix(" folder")
            .or_else(|| rest.strip_suffix(" app"))
            .unwrap_or(rest)
            .trim();
        // `open new tab` etc. are handled below as shortcuts, not apps.
        if !matches!(name, "new tab" | "a new tab" | "a tab") {
            if let Some(app) = canonical_app(name) {
                let is_folder = matches!(
                    app,
                    "desktop" | "downloads" | "documents" | "pictures" | "videos"
                );
                let _ = is_folder;
                return Some(LocalCommand::Action(Action::Open {
                    text: app.to_string(),
                }));
            }
        }
    }
    // Persian open phrases
    if let Some(app) = fa_open_app(&text) {
        return Some(LocalCommand::Action(Action::Open {
            text: app.to_string(),
        }));
    }

    // Keyboard shortcuts / navigation.
    if let Some(cmd) = shortcut_command(&text, mac) {
        return Some(cmd);
    }

    // Relative tabs
    if let Some(tab) = text
        .strip_prefix("go to ")
        .or_else(|| text.strip_prefix("switch to "))
    {
        let tab = tab.strip_prefix("the ").unwrap_or(tab);
        let chord = match tab {
            "next tab" => Some("ctrl+tab"),
            "previous tab" | "prev tab" => Some("ctrl+shift+tab"),
            "last tab" => Some("primary+9"),
            _ => None,
        };
        if let Some(c) = chord {
            return press(c);
        }
        if let Some(n) = tab.strip_prefix("tab ").and_then(|n| n.chars().next()) {
            if ('1'..='9').contains(&n) && tab.len() == "tab 1".len() {
                return press(&format!("primary+{n}"));
            }
        }
    }
    if let Some(n) = text.strip_prefix("tab ").and_then(|n| n.chars().next()) {
        if ('1'..='9').contains(&n) && text.len() == "tab 1".len() {
            return press(&format!("primary+{n}"));
        }
    }

    // Arrow key phrasing (must precede generic `press`).
    if let Some(rest) = text.strip_prefix("press ") {
        let rest = rest.strip_prefix("the ").unwrap_or(rest);
        let arrow = rest
            .strip_suffix(" arrow key")
            .or_else(|| rest.strip_suffix(" arrow"))
            .unwrap_or(rest);
        if matches!(arrow, "left" | "right" | "up" | "down") {
            return press(arrow);
        }
        // Generic chord (must use original casing? grammar is case-insensitive).
        let chord = normalized_press_chord(raw);
        if let Some(chord) = chord {
            return press(&chord);
        }
        return None;
    }

    // Scroll
    if let Some(rest) = text.strip_prefix("scroll ") {
        let (direction, amount) = if let Some(r) = rest.strip_prefix("up") {
            ("up", r.trim())
        } else {
            let r = rest.strip_prefix("down")?;
            ("down", r.trim())
        };
        let amount = if amount.is_empty() {
            None
        } else {
            Some(amount)
        };
        if let Some(a) = amount {
            // allow only documented forms
            let ok =
                a.starts_with("a ") || matches!(a, "more" | "again") || a.parse::<i64>().is_ok();
            if !ok {
                return None;
            }
        }
        return scroll_command(direction, amount).map(LocalCommand::Action);
    }
    if let Some(dy) = fa_scroll(&text) {
        return Some(LocalCommand::Action(Action::Scroll { dy }));
    }

    // Click family
    match text.as_str() {
        "click" | "left click" | "کلیک" | "کلیک کن" | "کلیک چپ" => {
            return Some(LocalCommand::Action(Action::Click { x: None, y: None }))
        }
        "double click"
        | "double-click"
        | "دابل کلیک"
        | "دوبار کلیک"
        | "دوبار کلیک کن"
        | "دو بار کلیک کن" => {
            return Some(LocalCommand::Action(Action::DoubleClick {
                x: None,
                y: None,
            }))
        }
        "right click"
        | "right-click"
        | "راست کلیک"
        | "راست کلیک کن"
        | "کلیک راست"
        | "کلیک راست کن" => {
            return Some(LocalCommand::Action(Action::RightClick {
                x: None,
                y: None,
            }))
        }
        _ => {}
    }

    // Screenshot
    if matches!(
        text.as_str(),
        "screenshot"
            | "take a screenshot"
            | "copy a screenshot"
            | "take screenshot"
            | "اسکرین شات"
            | "اسکرین‌شات"
            | "اسکرین شات بگیر"
            | "اسکرین‌شات بگیر"
            | "عکس بگیر"
            | "اسکرین شات کن"
    ) {
        return Some(LocalCommand::Action(Action::CopyRegion {
            x: 0.0,
            y: 0.0,
            w: 1000.0,
            h: 1000.0,
        }));
    }

    // Record N (seconds optional)
    if let Some(rest) = text.strip_prefix("record ") {
        let n = rest
            .strip_suffix(" seconds")
            .or_else(|| rest.strip_suffix(" second"))
            .unwrap_or(rest);
        if let Ok(seconds) = n.parse::<i64>() {
            if (1..=15).contains(&seconds) {
                return Some(LocalCommand::Action(Action::Record { seconds }));
            }
        }
        return None;
    }
    if let Some(rest) = text.strip_prefix("ضبط ") {
        let n = rest.strip_suffix(" ثانیه").unwrap_or(rest);
        if let Ok(seconds) = n.parse::<i64>() {
            if (1..=15).contains(&seconds) {
                return Some(LocalCommand::Action(Action::Record { seconds }));
            }
        }
    }

    // Wait N (0..10s)
    if let Some(rest) = text.strip_prefix("wait ") {
        let n = rest.strip_suffix(" seconds").unwrap_or(rest);
        if let Ok(seconds) = n.parse::<f32>() {
            if (0.0..=10.0).contains(&seconds) {
                return Some(LocalCommand::Action(Action::Wait { seconds }));
            }
        }
    }

    None
}

/// Extract literal text for `type`/`label` from the raw input before
/// normalization. Returns (kind index, literal text). Persian prefixes require
/// a separating space.
fn strip_literal_prefix<'a>(raw: &'a str, prefixes: &[&str]) -> Option<(usize, &'a str)> {
    let lower = raw.to_lowercase();
    for (i, p) in prefixes.iter().enumerate() {
        if lower.starts_with(p) {
            let after = &raw[p.len()..];
            if let Some(rest) = after.strip_prefix(' ') {
                if matches!(*p, "type" | "label") {
                    // case-insensitive English prefix must be followed by a space
                    return Some((i, rest));
                }
                if p.chars().next().map(|c| c.is_ascii()).unwrap_or(false) {
                    return Some((i, rest));
                }
                // Persian prefix: may be followed by optional space already stripped
                let rest2 = rest.trim_start();
                if rest2.is_empty() {
                    return None;
                }
                return Some((i, rest2));
            }
            if !p.chars().next().map(|c| c.is_ascii()).unwrap_or(false) {
                let rest = after.trim_start();
                if !rest.is_empty() {
                    return Some((i, rest));
                }
            }
        }
    }
    None
}

fn case_insensitive_prefix_after_space<'a>(raw: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = raw.as_bytes();
    let p = prefix.as_bytes();
    if bytes.len() > p.len()
        && bytes[..p.len()].eq_ignore_ascii_case(p)
        && bytes[p.len()] == b' '
        && raw.is_char_boundary(p.len() + 1)
    {
        Some(&raw[p.len() + 1..])
    } else {
        None
    }
}

fn normalized_press_chord(raw: &str) -> Option<String> {
    // Preserve punctuation keys; trim outer whitespace and normalize modifiers.
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("press ")
        .or_else(|| trimmed.strip_prefix("Press "))?;
    let chord = rest.trim();
    if validate_chord(chord).is_err() {
        return None;
    }
    let parts: Vec<String> = chord
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .collect();
    Some(parts.join("+"))
}

fn shortcut_command(text: &str, mac: bool) -> Option<LocalCommand> {
    let chord = match text {
        "new tab"
        | "open a new tab"
        | "open new tab"
        | "تب جدید"
        | "تب جدید باز کن"
        | "تب تازه باز کن" => "primary+t",
        "next tab" | "تب بعدی" | "برو به تب بعدی" | "تب بعدی برو" => {
            "ctrl+tab"
        }
        "previous tab" | "prev tab" | "تب قبلی" | "تب قبلی برو" => "ctrl+shift+tab",
        "last tab" | "آخرین تب" => "primary+9",
        "reopen closed tab" | "reopen the last tab" | "تب بسته شده را باز کن" => {
            "primary+shift+t"
        }
        "address bar"
        | "select the address bar"
        | "focus the address bar"
        | "نوار آدرس"
        | "نوار آدرس را انتخاب کن" => "primary+l",
        "find on page" | "find on this page" | "جستجو در صفحه" | "در صفحه جستجو کن" => {
            "primary+f"
        }
        "zoom in" | "بزرگنمایی کن" | "زوم کن" | "بزرگتر کن" => "primary+=",
        "zoom out" | "کوچک‌نمایی کن" | "کوچکنمایی کن" | "کوچکتر کن" => {
            "primary+-"
        }
        "reset zoom" | "actual size" | "بازنشانی بزرگنمایی" | "اندازه اصلی" => {
            "primary+0"
        }
        "page down" | "صفحه پایین" => "pagedown",
        "page up" | "صفحه بالا" => "pageup",
        "select all" | "انتخاب همه" | "همه را انتخاب کن" => "primary+a",
        "copy selection"
        | "copy the selection"
        | "copy selected text"
        | "کپی کن"
        | "کپی انتخاب" => "primary+c",
        "paste" | "paste text" | "بچسبان" | "جایگذاری کن" | "جای‌گذاری کن" => {
            "primary+v"
        }
        "cut selection" | "cut selected text" | "برش" | "انتخاب را برش بده" => {
            "primary+x"
        }
        "bold the selection" | "bold selected text" | "پررنگ کن" => "primary+b",
        "italicize the selection" | "italicize selected text" | "کج کن" => "primary+i",
        "underline the selection" | "underline selected text" => "primary+u",
        "go back" | "برگشت" | "برو عقب" => {
            if mac {
                "primary+["
            } else {
                "alt+left"
            }
        }
        "go forward" | "برو جلو" => {
            if mac {
                "primary+]"
            } else {
                "alt+right"
            }
        }
        "switch apps" | "تعویض برنامه" | "تغییر برنامه" => {
            if mac {
                "primary+tab"
            } else {
                "alt+tab"
            }
        }
        "scroll to the top"
        | "scroll to top"
        | "برو به بالای صفحه"
        | "بالای صفحه برو"
        | "برو به اول صفحه" => {
            if mac {
                "primary+up"
            } else {
                "ctrl+home"
            }
        }
        "scroll to the bottom"
        | "scroll to bottom"
        | "برو به پایین صفحه"
        | "پایین صفحه برو"
        | "برو به آخر صفحه" => {
            if mac {
                "primary+down"
            } else {
                "ctrl+end"
            }
        }
        "start of line" | "شروع خط" => {
            if mac {
                "primary+left"
            } else {
                "home"
            }
        }
        "end of line" | "انتهای خط" => {
            if mac {
                "primary+right"
            } else {
                "end"
            }
        }
        "select to the start of the line" | "select to start of line" => {
            if mac {
                "primary+shift+left"
            } else {
                "shift+home"
            }
        }
        "select to the end of the line" | "select to end of line" => {
            if mac {
                "primary+shift+right"
            } else {
                "shift+end"
            }
        }
        "select previous word" => {
            if mac {
                "alt+shift+left"
            } else {
                "ctrl+shift+left"
            }
        }
        "select next word" => {
            if mac {
                "alt+shift+right"
            } else {
                "ctrl+shift+right"
            }
        }
        _ => return None,
    };
    press(chord)
}

fn fa_open_app(text: &str) -> Option<&'static str> {
    match text {
        "ماشین حساب را باز کن"
        | "ماشین‌حساب را باز کن"
        | "ماشین حساب باز کن"
        | "ماشین حساب رو باز کن"
        | "حسابگر را باز کن" => Some("calculator"),
        "مرورگر را باز کن" | "مرورگر باز کن" | "مرورگر رو باز کن" => {
            Some("browser")
        }
        "تنظیمات را باز کن" | "تنظیمات باز کن" => Some("settings"),
        "فایل‌ها را باز کن" | "فایل ها را باز کن" | "مدیر فایل را باز کن" => {
            Some("files")
        }
        "دانلودها را باز کن" | "پوشه دانلودها را باز کن" => {
            Some("downloads")
        }
        "اسناد را باز کن" | "پوشه اسناد را باز کن" => Some("documents"),
        "تصاویر را باز کن" | "پوشه تصاویر را باز کن" => {
            Some("pictures")
        }
        "ویدیوها را باز کن" | "پوشه ویدیوها را باز کن" => {
            Some("videos")
        }
        "تقویم را باز کن" => Some("calendar"),
        "یادداشت‌ها را باز کن" | "یادداشت ها را باز کن" => {
            Some("notes")
        }
        "موسیقی را باز کن" => Some("music"),
        _ => None,
    }
}

fn fa_scroll(text: &str) -> Option<i64> {
    let down = [
        "به پایین برو",
        "به پایین پیمایش کن",
        "به پایین اسکرول کن",
        "پایین برو",
        "پایین اسکرول کن",
        "اسکرول کن پایین",
        "اسکرول پایین",
    ];
    let up = [
        "به بالا برو",
        "به بالا پیمایش کن",
        "به بالا اسکرول کن",
        "بالا برو",
        "بالا اسکرول کن",
        "اسکرول کن بالا",
        "اسکرول بالا",
    ];
    if down.contains(&text) {
        return Some(600);
    }
    if up.contains(&text) {
        return Some(-600);
    }
    // Persian amount: "به پایین برو ۴۰۰" / "به پایین برو 400"
    for (list, sign) in [(down, 1), (up, -1)] {
        for phrase in list {
            if let Some(rest) = text.strip_prefix(phrase) {
                let rest = rest.trim();
                if let Some(dy) = parse_fa_amount(rest) {
                    if (0..=3000).contains(&dy) {
                        return Some(dy * sign);
                    }
                }
            }
        }
    }
    None
}

fn parse_fa_amount(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    let mut out = String::new();
    for c in text.chars() {
        let d = match c {
            '0'..='9' => c,
            '۰'..='۹' => char::from_u32('0' as u32 + (c as u32 - '۰' as u32))?,
            '٠'..='٩' => char::from_u32('0' as u32 + (c as u32 - '٠' as u32))?,
            _ => return None,
        };
        out.push(d);
    }
    out.parse::<i64>().ok()
}

fn is_little_more(text: &str) -> bool {
    matches!(
        text,
        "a little more"
            | "a bit more"
            | "scroll a little more"
            | "a little bit more"
            | "scroll a bit more"
            | "scroll more"
            | "کمی بیشتر"
            | "یه کم بیشتر"
            | "یکم بیشتر"
            | "کمی بیشتر اسکرول کن"
            | "کمی پایین‌تر"
    )
}

/// Stateful fast-path parser with the 15-second, one-shot "a little more"
/// follow-up allowed only after a successful local scroll.
#[derive(Debug)]
pub struct LocalCommandParser {
    previous: Option<(Instant, i64)>,
    mac: bool,
    /// Clock injection hook for tests.
    test_clock: Option<Instant>,
}

impl Default for LocalCommandParser {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalCommandParser {
    pub fn new() -> Self {
        Self {
            previous: None,
            mac: false,
            test_clock: None,
        }
    }

    /// Platform-aware parser using macOS navigation chords when `mac` is true.
    pub fn with_mac(mut self, mac: bool) -> Self {
        self.mac = mac;
        self
    }

    pub fn set_mac(&mut self, mac: bool) {
        self.mac = mac;
    }

    pub fn mac(&self) -> bool {
        self.mac
    }

    /// Test helper: freeze the parser's notion of "now".
    #[doc(hidden)]
    pub fn set_test_now(&mut self, now: Option<Instant>) {
        self.test_clock = now;
    }

    fn now(&self) -> Instant {
        self.test_clock.unwrap_or_else(Instant::now)
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }

    pub fn previous_scroll(&self) -> Option<(Instant, i64)> {
        self.previous
    }

    /// Parse an input. Follow-up is consumed on this call (one-shot).
    pub fn match_command(&mut self, input: &str, language: Language) -> Option<LocalCommand> {
        let previous = self.previous.take();
        let normalized = normalize_phrase(input);
        let text = strip_prefixes(&normalized);
        if let (Some((at, direction)), true) = (previous, is_little_more(&text)) {
            if self.now().saturating_duration_since(at) < Duration::from_secs(15) {
                return Some(LocalCommand::Action(Action::Scroll {
                    dy: direction * 200,
                }));
            }
        }
        parse_with_platform(input, language, self.mac)
    }

    /// Record a dispatched local action so a follow-up scroll can reference it.
    pub fn completed(&mut self, action: &Action) {
        match action {
            Action::Scroll { dy } if *dy != 0 => {
                self.previous = Some((self.now(), dy.signum()));
            }
            _ => {
                // An intervening command clears follow-up direction.
                self.previous = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn parse(input: &str) -> Option<ParsedCommand> {
        parse_command(input, Language::Auto).map(|c| match c {
            LocalCommand::Action(a) => ParsedCommand::Action(a),
            LocalCommand::Stop => ParsedCommand::Stop,
        })
    }

    fn act(input: &str) -> Action {
        parse(input)
            .and_then(|c| match c {
                ParsedCommand::Action(a) => Some(a),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected action for {input:?}"))
    }

    #[test]
    fn literal_type_and_label_preserve_text() {
        assert_eq!(
            act("type Hello, world!"),
            Action::Type {
                text: "Hello, world!".into()
            }
        );
        assert_eq!(
            act("TYPE  Two  Spaces "),
            Action::Type {
                text: " Two  Spaces ".into()
            }
        );
        assert_eq!(
            act("label Hello"),
            Action::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0
            }
        );
        assert_eq!(
            act("Label  مرحبا، دنیا!"),
            Action::Label {
                text: " مرحبا، دنیا!".into(),
                x: 500.0,
                y: 400.0
            }
        );
        assert_eq!(parse("type "), None);
        // type literal must not trim punctuation
        assert_eq!(
            act("type press ctrl+a"),
            Action::Type {
                text: "press ctrl+a".into()
            }
        );
    }

    #[test]
    fn prefix_stripping() {
        assert_eq!(
            act("hey sky, can you scroll down please?"),
            Action::Scroll { dy: 600 }
        );
        assert_eq!(
            act("Could you open calculator please"),
            Action::Open {
                text: "calculator".into()
            }
        );
        assert_eq!(
            act("please, open my downloads folder"),
            Action::Open {
                text: "downloads".into()
            }
        );
        assert_eq!(
            act("hey sky new tab"),
            Action::Press {
                text: "primary+t".into()
            }
        );
        // literal `type` is not prefix-stripped
        assert_eq!(
            act("hey sky type hello"),
            Action::Type {
                text: "hello".into()
            }
        );
    }

    #[test]
    fn scroll_variants_en() {
        assert_eq!(act("scroll down"), Action::Scroll { dy: 600 });
        assert_eq!(act("scroll up"), Action::Scroll { dy: -600 });
        assert_eq!(act("scroll down 400"), Action::Scroll { dy: 400 });
        assert_eq!(act("scroll up 1200"), Action::Scroll { dy: -1200 });
        assert_eq!(act("scroll down a bit"), Action::Scroll { dy: 200 });
        assert_eq!(act("scroll up a little"), Action::Scroll { dy: -200 });
        assert_eq!(act("scroll down more"), Action::Scroll { dy: 600 });
        assert_eq!(act("scroll down again"), Action::Scroll { dy: 600 });
        assert_eq!(parse("scroll down 9999"), None);
        assert_eq!(parse("scroll sideways"), None);
        assert_eq!(parse("scroll down please don't"), None);
    }

    #[test]
    fn shortcuts_and_navigation() {
        assert_eq!(
            act("new tab"),
            Action::Press {
                text: "primary+t".into()
            }
        );
        assert_eq!(
            act("open a new tab"),
            Action::Press {
                text: "primary+t".into()
            }
        );
        assert_eq!(
            act("next tab"),
            Action::Press {
                text: "ctrl+tab".into()
            }
        );
        assert_eq!(
            act("previous tab"),
            Action::Press {
                text: "ctrl+shift+tab".into()
            }
        );
        assert_eq!(
            act("last tab"),
            Action::Press {
                text: "primary+9".into()
            }
        );
        assert_eq!(
            act("switch to tab 3"),
            Action::Press {
                text: "primary+3".into()
            }
        );
        assert_eq!(
            act("go to the next tab"),
            Action::Press {
                text: "ctrl+tab".into()
            }
        );
        assert_eq!(
            act("reopen closed tab"),
            Action::Press {
                text: "primary+shift+t".into()
            }
        );
        assert_eq!(
            act("address bar"),
            Action::Press {
                text: "primary+l".into()
            }
        );
        assert_eq!(
            act("find on page"),
            Action::Press {
                text: "primary+f".into()
            }
        );
        assert_eq!(
            act("zoom in"),
            Action::Press {
                text: "primary+=".into()
            }
        );
        assert_eq!(
            act("zoom out"),
            Action::Press {
                text: "primary+-".into()
            }
        );
        assert_eq!(
            act("reset zoom"),
            Action::Press {
                text: "primary+0".into()
            }
        );
        assert_eq!(
            act("select all"),
            Action::Press {
                text: "primary+a".into()
            }
        );
        assert_eq!(
            act("copy selection"),
            Action::Press {
                text: "primary+c".into()
            }
        );
        assert_eq!(
            act("paste"),
            Action::Press {
                text: "primary+v".into()
            }
        );
        assert_eq!(
            act("page down"),
            Action::Press {
                text: "pagedown".into()
            }
        );
        assert_eq!(
            act("press the left arrow key"),
            Action::Press {
                text: "left".into()
            }
        );
        assert_eq!(
            act("press primary+."),
            Action::Press {
                text: "primary+.".into()
            }
        );
        assert_eq!(
            act("press Ctrl+Shift+S"),
            Action::Press {
                text: "ctrl+shift+s".into()
            }
        );
        assert_eq!(parse("press ctrl+bogus"), None);
        assert_eq!(parse("press ctrl+a+b+c+d+e"), None);
        assert_eq!(
            act("switch apps"),
            Action::Press {
                text: "alt+tab".into()
            }
        );
        assert_eq!(
            act("go back"),
            Action::Press {
                text: "alt+left".into()
            }
        );
        let mac = parse_with_platform("go back", Language::Auto, true).unwrap();
        assert_eq!(
            mac,
            LocalCommand::Action(Action::Press {
                text: "primary+[".into()
            })
        );
        let mut mac_parser = LocalCommandParser::new().with_mac(true);
        assert!(mac_parser.mac());
        assert_eq!(
            mac_parser.match_command("go back", Language::Auto),
            Some(LocalCommand::Action(Action::Press {
                text: "primary+[".into()
            }))
        );
        assert_eq!(
            LocalCommandParser::new().match_command("go back", Language::Auto),
            Some(LocalCommand::Action(Action::Press {
                text: "alt+left".into()
            }))
        );
        mac_parser.set_mac(false);
        assert!(!mac_parser.mac());
        assert_eq!(
            mac_parser.match_command("go back", Language::Auto),
            Some(LocalCommand::Action(Action::Press {
                text: "alt+left".into()
            }))
        );
        assert_eq!(
            act("scroll to the top"),
            Action::Press {
                text: "ctrl+home".into()
            }
        );
        assert_eq!(
            act("scroll to the bottom"),
            Action::Press {
                text: "ctrl+end".into()
            }
        );
    }

    #[test]
    fn open_apps_and_aliases() {
        for (phrase, app) in [
            ("open calculator", "calculator"),
            ("open the calculator", "calculator"),
            ("open Google Chrome", "chrome"),
            ("open my pictures folder", "pictures"),
            ("open downloads", "downloads"),
            ("open system settings", "settings"),
            ("open safari", "browser"),
        ] {
            assert_eq!(act(phrase), Action::Open { text: app.into() }, "{phrase}");
        }
        assert_eq!(parse("open terminal"), None);
        assert_eq!(parse("open /* shell */"), None);
        assert_eq!(parse("open files and type hello"), None);
    }

    #[test]
    fn clicks_screenshot_record_stop() {
        assert_eq!(act("click"), Action::Click { x: None, y: None });
        assert_eq!(
            act("double-click"),
            Action::DoubleClick { x: None, y: None }
        );
        assert_eq!(act("right click"), Action::RightClick { x: None, y: None });
        assert_eq!(
            act("screenshot"),
            Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0
            }
        );
        assert_eq!(
            act("take a screenshot"),
            Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0
            }
        );
        assert_eq!(act("record 3"), Action::Record { seconds: 3 });
        assert_eq!(act("record 3 seconds"), Action::Record { seconds: 3 });
        assert_eq!(parse("record 16"), None);
        assert_eq!(parse("record 0"), None);
        assert_eq!(parse("stop"), Some(ParsedCommand::Stop));
        assert_eq!(act("wait 1.5"), Action::Wait { seconds: 1.5 });
    }

    #[test]
    fn persian_phrases() {
        let cases: Vec<(&str, Action)> = vec![
            ("به پایین برو", Action::Scroll { dy: 600 }),
            ("به پایین پیمایش کن", Action::Scroll { dy: 600 }),
            ("به پایین اسکرول کن", Action::Scroll { dy: 600 }),
            ("به بالا برو", Action::Scroll { dy: -600 }),
            ("به بالا اسکرول کن", Action::Scroll { dy: -600 }),
            ("به پایین برو ۳۰۰", Action::Scroll { dy: 300 }),
            (
                "ماشین حساب را باز کن",
                Action::Open {
                    text: "calculator".into(),
                },
            ),
            (
                "ماشین‌حساب را باز کن",
                Action::Open {
                    text: "calculator".into(),
                },
            ),
            (
                "مرورگر را باز کن",
                Action::Open {
                    text: "browser".into(),
                },
            ),
            (
                "تب جدید باز کن",
                Action::Press {
                    text: "primary+t".into(),
                },
            ),
            (
                "تب بعدی",
                Action::Press {
                    text: "ctrl+tab".into(),
                },
            ),
            (
                "تب قبلی",
                Action::Press {
                    text: "ctrl+shift+tab".into(),
                },
            ),
            (
                "نوار آدرس",
                Action::Press {
                    text: "primary+l".into(),
                },
            ),
            (
                "بزرگنمایی کن",
                Action::Press {
                    text: "primary+=".into(),
                },
            ),
            (
                "کپی کن",
                Action::Press {
                    text: "primary+c".into(),
                },
            ),
            ("کلیک کن", Action::Click { x: None, y: None }),
            ("دوبار کلیک کن", Action::DoubleClick { x: None, y: None }),
            ("راست کلیک کن", Action::RightClick { x: None, y: None }),
            (
                "اسکرین شات",
                Action::CopyRegion {
                    x: 0.0,
                    y: 0.0,
                    w: 1000.0,
                    h: 1000.0,
                },
            ),
            (
                "تایپ کن سلام",
                Action::Type {
                    text: "سلام".into()
                },
            ),
            (
                "بنویس hello world",
                Action::Type {
                    text: "hello world".into(),
                },
            ),
            (
                "برچسب درود",
                Action::Label {
                    text: "درود".into(),
                    x: 500.0,
                    y: 400.0,
                },
            ),
            ("لطفا به پایین برو", Action::Scroll { dy: 600 }),
        ];
        for (phrase, expected) in cases {
            assert_eq!(act(phrase), expected, "{phrase}");
        }
        assert_eq!(parse("توقف"), Some(ParsedCommand::Stop));
        assert_eq!(parse("چیزی نامعلوم"), None);
    }

    #[test]
    fn rtl_detection() {
        assert!(is_rtl_text("سلام دنیا"));
        assert!(!is_rtl_text("Hello سلام"));
        assert!(is_rtl_text("   سلام abc"));
        assert!(!is_rtl_text("12345"));
        assert!(is_rtl_text(format!("…{}", "سلام").as_str()) || !is_rtl_text("…"));
    }

    #[test]
    fn follow_up_scroll_only_after_success_within_15s() {
        let mut p = LocalCommandParser::new();
        // No previous scroll: "a little more" is not a command.
        assert_eq!(p.match_command("a little more", Language::Auto), None);
        let t0 = Instant::now();
        p.set_test_now(Some(t0));
        let a = p.match_command("scroll down", Language::Auto).unwrap();
        let Action::Scroll { dy: 600 } = a.into_action().unwrap() else {
            panic!()
        };
        p.completed(&Action::Scroll { dy: 600 });
        p.set_test_now(Some(t0 + Duration::from_secs(5)));
        assert_eq!(
            p.match_command("a little more", Language::Auto),
            Some(LocalCommand::Action(Action::Scroll { dy: 200 }))
        );
        // One-shot: a second "a little more" without completion does nothing.
        assert_eq!(p.match_command("a little more", Language::Auto), None);
        // Follow-up itself doesn't update previous until completed.
        p.completed(&Action::Scroll { dy: -600 });
        p.set_test_now(Some(t0 + Duration::from_secs(21)));
        assert_eq!(p.match_command("a bit more", Language::Auto), None);
        // Intervening non-scroll clears.
        p.completed(&Action::Scroll { dy: -600 });
        p.completed(&Action::Click { x: None, y: None });
        p.set_test_now(Some(t0 + Duration::from_secs(22)));
        assert_eq!(p.match_command("a little more", Language::Auto), None);
    }

    #[test]
    fn unmatched_requests_fall_through() {
        for input in [
            "",
            "   ",
            "what is on my screen?",
            "point to the Search button",
            "click the Save button",
            "summarize this",
            "hello",
            "draft an email",
        ] {
            assert_eq!(parse(input), None, "{input:?}");
        }
    }
}
