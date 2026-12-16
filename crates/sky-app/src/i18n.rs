//! Minimal EN/FA UI strings. `Auto` follows the system locale heuristic
//! (English unless the session language starts with `fa`), manual EN/FA wins.

use sky_core::config::LanguageSetting;

pub fn is_persian(setting: LanguageSetting) -> bool {
    match setting {
        LanguageSetting::Fa => true,
        LanguageSetting::En => false,
        LanguageSetting::Auto => std::env::var("LANG")
            .or_else(|_| std::env::var("LC_ALL"))
            .or_else(|_| std::env::var("LC_MESSAGES"))
            .map(|v| v.to_ascii_lowercase().starts_with("fa"))
            .unwrap_or(false),
    }
}

pub fn placeholder(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "بپرسید یا فرمان دهید…"
    } else {
        "Ask or command…"
    }
}

pub fn status_idle(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "آماده"
    } else {
        "Ready"
    }
}

pub fn status_listening(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "در حال شنیدن…"
    } else {
        "Listening…"
    }
}

pub fn status_thinking(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "در حال پردازش محلی…"
    } else {
        "Thinking locally…"
    }
}

pub fn status_done(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "انجام شد"
    } else {
        "Done"
    }
}

pub fn status_stopped(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "متوقف شد"
    } else {
        "Stopped"
    }
}

pub fn status_error(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "خطا"
    } else {
        "Error"
    }
}

pub fn status_waiting_approval(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "در انتظار تأیید شما…"
    } else {
        "Waiting for your approval…"
    }
}

pub fn offline_message(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "مدل محلی آفلاین است — فرمان‌های سریع هنوز کار می‌کنند"
    } else {
        "Local model offline — fast commands still work"
    }
}

pub fn voice_unavailable(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "ورودی صوتی در دسترس نیست"
    } else {
        "Voice input unavailable"
    }
}

pub fn status_starting_mic(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "در حال شروع ضبط صدا…"
    } else {
        "Starting microphone…"
    }
}

pub fn review_title(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "اجازه می‌دهید؟"
    } else {
        "Allow this action?"
    }
}

pub fn review_allow(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "اجازه یک‌بار"
    } else {
        "Allow once"
    }
}

pub fn review_cancel(setting: LanguageSetting) -> &'static str {
    if is_persian(setting) {
        "لغو"
    } else {
        "Cancel"
    }
}

pub fn ui_text(setting: LanguageSetting, en: &'static str, fa: &'static str) -> &'static str {
    if is_persian(setting) {
        fa
    } else {
        en
    }
}
