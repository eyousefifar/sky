//! Intent router: local fast-path commands first, then pointing, then
//! screen-grounded Ask/Act or plain chat. Pure logic, no I/O.

use sky_core::{Language, LocalCommand, LocalCommandParser};
use sky_platform::{point_target, PointTarget};

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// Deterministic local command: zero screenshots, zero model calls.
    Fast(LocalCommand),
    /// Local point request: marker only, never a click.
    Point(PointTarget),
    /// Needs the screen (question or multi-step task).
    AskAct { question: String },
    /// Text-only conversation/answer, no screen needed.
    Chat { question: String },
}

impl Route {
    pub fn is_fast(&self) -> bool {
        matches!(self, Route::Fast(_))
    }

    pub fn needs_screen(&self) -> bool {
        matches!(self, Route::AskAct { .. })
    }

    pub fn needs_model(&self) -> bool {
        !matches!(self, Route::Fast(_))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Route::Fast(_) => "fast",
            Route::Point(_) => "point",
            Route::AskAct { .. } => "ask_act",
            Route::Chat { .. } => "chat",
        }
    }
}

/// Route raw typed/transcribed input.
pub fn route(parser: &mut LocalCommandParser, input: &str, language: Language) -> Route {
    let question = input.trim().to_string();
    if let Some(cmd) = parser.match_command(input, language) {
        return Route::Fast(cmd);
    }
    if let Some(target) = point_target(input) {
        return Route::Point(target);
    }
    if looks_like_screen_task(&question) {
        Route::AskAct { question }
    } else {
        Route::Chat { question }
    }
}

/// Screen tasks mention the desktop/UI or ask to look/act on what is visible.
pub fn looks_like_screen_task(text: &str) -> bool {
    let lower = text.to_lowercase();
    const EN: &[&str] = &[
        "screen",
        "window",
        "this page",
        "the page",
        "button",
        "button",
        "checkbox",
        "check box",
        "text field",
        "text box",
        "input field",
        "dialog",
        "menu",
        "dropdown",
        "toolbar",
        "sidebar",
        "tab ",
        "click ",
        "double-click",
        "double click",
        "right-click",
        "what do you see",
        "what's on",
        "what is on",
        "look at",
        "visible",
        "on the left",
        "on the right",
        "top right",
        "bottom left",
        "in the app",
        "in this app",
        "in the browser",
        "form",
        "fill in",
        "fill out",
        "select the",
        "toggle",
    ];
    if EN.iter().any(|k| lower.contains(k)) {
        return true;
    }
    // Persian screen keywords.
    const FA: &[&str] = &[
        "صفحه",
        "پنجره",
        "دکمه",
        "کادر",
        "فرم",
        "منو",
        "تب ",
        "کلیک",
        "روی تصویر",
        "چه می‌بینی",
        "چه میبینی",
        "چی می‌بینی",
        "چی میبینی",
        "اینجا",
        "سمت چپ",
        "سمت راست",
        "بالای صفحه",
        "پایین صفحه",
        "مرورگر",
        "برنامه",
    ];
    FA.iter().any(|k| text.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(input: &str) -> Route {
        let mut p = LocalCommandParser::new();
        route(&mut p, input, Language::Auto)
    }

    #[test]
    fn fast_path_always_wins_and_touches_no_model() {
        for (input, expected) in [
            ("scroll down", "fast"),
            ("label Hello", "fast"),
            ("open calculator", "fast"),
            ("new tab", "fast"),
            ("screenshot", "fast"),
            ("type hello", "fast"),
            ("stop", "fast"),
            ("به پایین برو", "fast"),
            ("ماشین حساب را باز کن", "fast"),
        ] {
            let route = r(input);
            assert_eq!(route.label(), expected, "{input}");
            assert!(!route.needs_screen());
        }
    }

    #[test]
    fn point_requests_route_to_point_not_act() {
        let route = r("point to the Save button");
        assert!(matches!(route, Route::Point(_)));
        assert_eq!(route.label(), "point");
        assert!(!route.needs_screen());
        assert!(matches!(r("highlight Save"), Route::Point(_)));
        assert!(matches!(r("به ذخیره اشاره کن"), Route::Point(_)));
    }

    #[test]
    fn screen_questions_route_to_ask_act() {
        for input in [
            "what is on my screen?",
            "click the Save button",
            "what does this window show?",
            "fill in the form",
            "find the checkbox for notifications",
            "روی صفحه چه می‌بینی؟",
            "دکمه ذخیره را کلیک کن",
        ] {
            assert!(
                matches!(r(input), Route::AskAct { .. }),
                "{input} -> {:?}",
                r(input)
            );
        }
    }

    #[test]
    fn general_questions_route_to_chat() {
        for input in [
            "hello",
            "summarize this",
            "draft an email",
            "what is the capital of France?",
            "explain Rust lifetimes",
            "سلام حال شما چطوره",
        ] {
            let route = r(input);
            assert!(matches!(route, Route::Chat { .. }), "{input} -> {route:?}");
            assert_eq!(route.label(), "chat");
            assert!(!route.needs_screen());
        }
    }

    #[test]
    fn route_keeps_question_text_trimmed() {
        let Route::Chat { question } = r("  hello there  ") else {
            panic!()
        };
        assert_eq!(question, "hello there");
    }
}
