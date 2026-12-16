//! EN/FA UI string table and RTL/locale helpers.
//!
//! All user-facing strings rendered by `sky-app` live here (or in pure helpers
//! that format these templates) so views never hard-code English. `Auto`
//! follows the session locale (`LC_ALL` > `LC_MESSAGES` > `LANGUAGE` > `LANG`:
//! Persian when the first non-empty locale starts with `fa`), while manual
//! `En`/`Fa` always wins.

use sky_core::config::LanguageSetting;

fn locale_is_persian(locale: Option<&str>) -> bool {
    let Some(locale) = locale else {
        return false;
    };
    // `LANGUAGE` is a colon-separated preference list; inspect the first
    // non-empty tag. Other variables contain one locale.
    let first = locale
        .split(':')
        .map(str::trim)
        .find(|tag| !tag.is_empty())
        .unwrap_or("");
    let lower = first.to_ascii_lowercase();
    lower == "fa"
        || lower.starts_with("fa_")
        || lower.starts_with("fa-")
        || lower.starts_with("fa.")
}

fn env_locale() -> Option<String> {
    for key in ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            if !value.trim().is_empty() {
                return Some(value);
            }
        }
    }
    None
}

/// Resolve the UI language. Manual `En`/`Fa` always win; `Auto` detects a
/// Persian locale from the environment and otherwise falls back to English.
pub fn is_persian(setting: LanguageSetting) -> bool {
    match setting {
        LanguageSetting::Fa => true,
        LanguageSetting::En => false,
        LanguageSetting::Auto => locale_is_persian(env_locale().as_deref()),
    }
}

macro_rules! texts {
    ($( $name:ident : $en:literal => $fa:literal ),* $(,)?) => {
        $(
            pub fn $name(setting: LanguageSetting) -> &'static str {
                if is_persian(setting) { $fa } else { $en }
            }
        )*
    };
}

texts! {
    // Bar / capsule
    placeholder: "Ask or command…" => "بپرسید یا فرمان دهید…",
    status_idle: "Ready" => "آماده",
    status_listening: "Listening…" => "در حال شنیدن…",
    status_thinking: "Thinking locally…" => "در حال پردازش محلی…",
    status_transcribing: "Transcribing…" => "در حال رونویسی…",
    status_looking: "Looking at your screen…" => "در حال نگاه کردن به صفحه…",
    status_opening: "Opening…" => "در حال باز کردن…",
    status_done: "Done" => "انجام شد",
    status_stopped: "Stopped" => "متوقف شد",
    status_error: "Error" => "خطا",
    status_paused: "Paused · you took control" => "متوقف‌شده · کنترل را به دست گرفتید",
    status_waiting_approval: "Waiting for your approval…" => "در انتظار تأیید شما…",
    status_starting_mic: "Starting microphone…" => "در حال شروع ضبط صدا…",
    offline_message: "Local model offline — fast commands still work" => "مدل محلی آفلاین است — فرمان‌های سریع هنوز کار می‌کنند",
    voice_unavailable: "Voice input unavailable" => "ورودی صوتی در دسترس نیست",
    drag_window: "Drag window" => "جابه‌جایی پنجره",
    send: "Send" => "ارسال",
    stop: "Stop" => "توقف",
    cancel: "Cancel" => "لغو",
    microphone: "Microphone" => "میکروفون",
    stop_microphone: "Stop microphone" => "توقف میکروفون",
    microphone_unavailable: "Microphone (unavailable in this build)" => "میکروفون (در این نسخه در دسترس نیست)",
    settings: "Settings" => "تنظیمات",
    dismiss: "Dismiss" => "بستن",
    open_settings: "Open Settings" => "باز کردن تنظیمات",
    settings_app_label: "sky settings" => "تنظیمات sky",
    onboarding_app_label: "sky onboarding" => "راه‌اندازی sky",
    error_action_settings: "Open Settings" => "باز کردن تنظیمات",

    // Review sheet
    review_title: "Allow this action?" => "اجازه می‌دهید؟",
    review_allow: "Allow once" => "اجازه یک‌بار",
    review_cancel: "Cancel" => "لغو",
    review_window_prefix: "Window" => "پنجره",
    review_error_no_pending: "no action is waiting for approval" => "هیچ عملیاتی در انتظار تأیید نیست",
    review_error_denied: "approval was denied" => "تأیید رد شد",
    review_error_timeout: "approval request timed out" => "درخواست تأیید منقضی شد",
    review_error_window_changed: "active window changed; approval cancelled" => "پنجره فعال تغییر کرد؛ تأیید لغو شد",
    review_current_window: "current active window" => "پنجره فعال فعلی",

    // Settings
    settings_heading: "Settings" => "تنظیمات",
    settings_close: "Close settings" => "بستن تنظیمات",
    row_model_profile: "Model profile" => "پروفایل مدل",
    row_language: "Language" => "زبان",
    row_appearance: "Appearance" => "ظاهر",
    row_share_control_names: "Share control names with model" => "اشتراک نام کنترل‌ها با مدل",
    row_reduced_motion: "Reduced motion" => "کاهش انیمیشن",
    row_speak_answers: "Speak answers (TTS)" => "خواندن پاسخ‌ها",
    row_pointer_tolerance: "Pointer tolerance" => "حساسیت نشانگر",
    row_local_logs: "Local logs" => "گزارش‌های محلی",
    model_actions: "Model actions" => "عملیات مدل",
    action_download: "Download" => "دریافت",
    action_load: "Load" => "بارگذاری",
    action_stop: "Stop" => "توقف",
    row_back_to_bar: "Back to bar" => "بازگشت به نوار",
    on: "On" => "روشن",
    off: "Off" => "خاموش",
    unknown: "Unknown" => "نامشخص",
    language_auto: "Auto" => "خودکار",
    language_english: "English" => "انگلیسی",
    language_persian: "فارسی" => "فارسی",
    appearance_system: "System" => "سامانه",
    appearance_light: "Light" => "روشن",
    appearance_dark: "Dark" => "تاریک",
    pointer_sensitive: "Sensitive" => "حساس",
    pointer_standard: "Standard" => "معمولی",
    pointer_controller: "Controller" => "کنترل‌ر",
    license_see_model_card: "see model card" => "به کارت مدل مراجعه کنید",
    server_label: "Server" => "سرور",
    no_model_profile_selected: "No model profile selected" => "هیچ پروفایل مدلی انتخاب نشده",
    settings_error_prefix: "Settings error" => "خطای تنظیمات",
    hint_share_control_names: "Off by default. Sends redacted control names to the local model when on." => "به‌صورت پیش‌فرض خاموش. در حالت روشن نام‌های پاک‌سازی‌شده کنترل‌ها به مدل محلی فرستاده می‌شود.",
    hint_reduced_motion: "Static states; no pulsing or waveform motion." => "حالت‌های ثابت؛ بدون ضربان یا حرکت موج.",
    hint_speak_answers: "Read non-fast answers aloud locally." => "پاسخ‌های غیرسریع را به‌صورت محلی بلند بخوان.",
    hint_pointer_tolerance: "How much pointer movement cancels a turn." => "میزان حرکت نشانگر که نوبت را لغو می‌کند.",
    hint_local_logs: "Local structured events only; no pixels, audio, secrets, or typed text." => "فقط رویدادهای ساخت‌یافته محلی؛ بدون تصویر، صدا، راز یا متن تایپ‌شده.",
    hint_model_profile: "Profile from models.toml; switching stops a mismatched loaded model." => "پروفایل از models.toml؛ تغییر پروفایل مدل بارگذاری‌شده ناسازگار را متوقف می‌کند.",
    privacy_heading: "What leaves this computer?" => "چه چیزی از این رایانه خارج می‌شود؟",
    privacy_body: "Nothing by default: screen, voice and requests stay local. No account, no telemetry. Model files download from Hugging Face only when you click Download. Optional cloud models are not configured." => "به‌صورت پیش‌فرض هیچ‌چیز: صفحه، صدا و درخواست‌ها محلی می‌مانند. بدون حساب و بدون تلمتری. فایل‌های مدل فقط با کلیک دریافت از Hugging Face دانلود می‌شوند. مدل ابری اختیاری پیکربندی نشده است.",
    chip_offline: "Model chip: Local · offline" => "وضعیت: محلی · آفلاین",
    chip_online: "Model chip: Local model reachable" => "وضعیت: مدل محلی در دسترس",
    speech_heading: "Voice" => "صدا",
    speech_status_tts: "Speak answers" => "خواندن پاسخ‌ها",
    speech_status_language: "Speech language" => "زبان گفتار",
    speech_engine_note: "Local speech engines use SKY_SPEECH_* configuration. If an engine is missing, invoking the mic reports an error instead of faking success." => "موتورهای صوتی محلی با پیکربندی SKY_SPEECH_* کار می‌کنند. اگر موتوری موجود نباشد، زدن میکروفون خطا نمایش می‌دهد و موفقیت ساختگی نشان نمی‌دهد.",
    voice_error_prefix: "Voice error" => "خطای صدا",
    download_model_files: "Download model files" => "دریافت فایل‌های مدل",
    download_model_files_unavailable: "Download model files (unavailable in this build)" => "دریافت فایل‌های مدل (در این نسخه در دسترس نیست)",
    load_model: "Load model" => "بارگذاری مدل",
    load_model_unavailable: "Load model (unavailable in this build)" => "بارگذاری مدل (در این نسخه در دسترس نیست)",
    stop_model_server: "Stop model server" => "توقف سرور مدل",
    stop_model_server_unavailable: "Stop model server (unavailable in this build)" => "توقف سرور مدل (در این نسخه در دسترس نیست)",
    keyboard_shortcut_enter: "Enter" => "Enter",
    keyboard_shortcut_escape: "Escape" => "Escape",
    permissions_heading: "Permissions" => "مجوزها",
    permission_screen_capture: "Screen capture" => "ضبط صفحه",
    permission_input_control: "Input control" => "کنترل ورودی",
    permission_microphone: "Microphone" => "میکروفون",
    permission_accessibility: "Accessibility (control map)" => "دسترس‌پذیری (نقشه کنترل‌ها)",
    permission_granted: "Granted" => "اعطا شده",
    permission_denied: "Denied" => "رد شده",
    permission_not_required: "Not required" => "لازم نیست",
    permission_unknown: "Ask on first use" => "در اولین استفاده پرسیده می‌شود",
    about_heading: "About & licenses" => "درباره و مجوزها",
    about_body: "sky runs locally on this computer by default. Model files and licenses are listed here; nothing is sent anywhere unless you explicitly enable it." => "sky به‌صورت پیش‌فرض محلی روی این رایانه اجرا می‌شود. فایل‌ها و مجوزهای مدل اینجا فهرست شده‌اند؛ چیزی ارسال نمی‌شود مگر اینکه خودتان صریحاً فعال کنید.",
    keyboard_hint_settings: "Arrow keys change rows · Enter selects · Esc goes back" => "کلیدهای جهت ردیف‌ها را تغییر می‌دهند · Enter انتخاب می‌کند · Esc بازمی‌گردد",
    keyboard_hint_onboarding: "Right/Enter continues · Left/Esc goes back · Skip stays offline" => "راست/Enter ادامه می‌دهد · چپ/Esc بازمی‌گردد · رد شدن آفلاین می‌ماند",

    // Onboarding
    onboarding_skip: "Skip" => "رد شدن",
    onboarding_skip_label: "Skip onboarding" => "رد کردن راه‌اندازی",
    onboarding_get_started: "Get started" => "شروع",
    onboarding_back: "Back" => "قبلی",
    onboarding_next: "Next" => "بعدی",
    onboarding_finish: "Finish" => "پایان",
    onboarding_skip_local: "Skip — local commands only" => "رد شدن — فقط فرمان‌های محلی",
    onboarding_welcome_title: "A private, local-first desktop copilot." => "دستیار دسکتاپ خصوصی و محلی.",
    onboarding_welcome_local: "Local by default. No account, no API key." => "به‌طور پیش‌فرض محلی. بدون حساب و بدون کلید API.",
    onboarding_welcome_active: "Active only when you invoke it — no wake word, no background listening or screen watching." => "فقط وقتی شما صدا می‌زنید فعال است — بدون کلمه بیدارباش و بدون شنیدن یا تماشای صفحه در پس‌زمینه.",
    onboarding_welcome_offline: "Fast commands work offline. Downloads fetch model files from Hugging Face only on explicit action." => "فرمان‌های سریع آفلاین کار می‌کنند. دریافت مدل فقط با اقدام صریح شما از Hugging Face انجام می‌شود.",
    onboarding_permissions_heading: "Permissions" => "مجوزها",
    onboarding_permissions_note: "COSMIC's portal has no GlobalShortcuts interface: bind `sky --toggle` to a custom shortcut in COSMIC Settings → Shortcuts → Custom. Screen and mic only start during a turn you invoke." => "پورتال COSMIC رابط GlobalShortcuts ندارد: `sky --toggle` را در تنظیمات COSMIC → میانبرها → سفارشی به یک میانبر اختصاص دهید. صفحه و میکروفون فقط در نوبتی که شما آغاز کنید فعال می‌شوند.",
    onboarding_model_heading: "Local model setup" => "راه‌اندازی مدل محلی",
    onboarding_model_note: "You can skip this and use local fast commands right now. Nothing is downloaded without your click." => "می‌توانید این مرحله را رد کنید و همین حالا از فرمان‌های سریع محلی استفاده کنید. بدون کلیک شما چیزی دانلود نمی‌شود.",
    onboarding_no_profile: "No profile configured" => "هیچ پروفایلی پیکربندی نشده",
    onboarding_commands_heading: "Try three commands" => "سه فرمان را امتحان کنید",
    onboarding_commands_note: "Click one to run it in the bar. Fast commands need no model; pointing needs the local model server." => "یکی را کلیک کنید تا در نوار اجرا شود. فرمان‌های سریع به مدل نیاز ندارند؛ اشاره به سرور مدل محلی نیاز دارد.",
}

/// Two-language text helper for one-off pairs (kept for compatibility with
/// existing call sites; new strings should get a named entry above).
pub fn ui_text(setting: LanguageSetting, en: &'static str, fa: &'static str) -> &'static str {
    if is_persian(setting) {
        fa
    } else {
        en
    }
}

pub fn language_value_label(ui: LanguageSetting, value: LanguageSetting) -> &'static str {
    match value {
        LanguageSetting::Auto => language_auto(ui),
        LanguageSetting::En => language_english(ui),
        LanguageSetting::Fa => language_persian(ui),
    }
}

pub fn appearance_value_label(
    ui: LanguageSetting,
    value: sky_core::config::Appearance,
) -> &'static str {
    use sky_core::config::Appearance;
    match value {
        Appearance::System => appearance_system(ui),
        Appearance::Light => appearance_light(ui),
        Appearance::Dark => appearance_dark(ui),
    }
}

pub fn pointer_value_label(
    ui: LanguageSetting,
    value: sky_core::config::PointerMode,
) -> &'static str {
    use sky_core::config::PointerMode;
    match value {
        PointerMode::Sensitive => pointer_sensitive(ui),
        PointerMode::Standard => pointer_standard(ui),
        PointerMode::Controller => pointer_controller(ui),
    }
}

pub fn step_label(setting: LanguageSetting, step: usize, total: usize) -> String {
    if is_persian(setting) {
        format!("sky · مرحله {step}/{total}")
    } else {
        format!("sky · step {step}/{total}")
    }
}

pub fn model_chip(setting: LanguageSetting, profile: &str, online: bool) -> String {
    if is_persian(setting) {
        if online {
            format!("محلی · {profile}")
        } else {
            format!("محلی · {profile} · آفلاین")
        }
    } else if online {
        format!("Local · {profile}")
    } else {
        format!("Local · {profile} · offline")
    }
}

pub fn review_window(setting: LanguageSetting, window: Option<&str>) -> String {
    match window {
        Some(w) if !w.is_empty() => format!("{}: {w}", review_window_prefix(setting)),
        _ => format!(
            "{}: {}",
            review_window_prefix(setting),
            review_current_window(setting)
        ),
    }
}

pub fn license_line(setting: LanguageSetting, licenses: &str) -> String {
    let value = if licenses.trim().is_empty() {
        license_see_model_card(setting)
    } else {
        licenses
    };
    if is_persian(setting) {
        format!("مجوز: {value}")
    } else {
        format!("License: {value}")
    }
}

pub fn server_line(setting: LanguageSetting, status: &str) -> String {
    format!("{}: {status}", server_label(setting))
}

pub fn settings_error_line(setting: LanguageSetting, msg: &str) -> String {
    format!("{}: {msg}", settings_error_prefix(setting))
}

pub fn onboarding_models_line(
    setting: LanguageSetting,
    models: &str,
    gib: f64,
    estimate: &str,
) -> String {
    if is_persian(setting) {
        format!("مدل‌ها: {models} · {gib:.2} GiB روی دیسک · {estimate}")
    } else {
        format!("Models: {models} · {gib:.2} GiB on disk · {estimate}")
    }
}

pub fn onboarding_licenses_line(setting: LanguageSetting, licenses: &str) -> String {
    if is_persian(setting) {
        format!("مجوزها: {licenses}")
    } else {
        format!("Licenses: {licenses}")
    }
}

pub fn estimate_text(setting: LanguageSetting, vram: Option<&str>, ram: Option<&str>) -> String {
    match (vram, ram) {
        (Some(v), _) => format!("VRAM: {v}"),
        (None, Some(v)) => format!("RAM: {v}"),
        _ => {
            if is_persian(setting) {
                "برآورد ثبت نشده".into()
            } else {
                "estimate not listed".into()
            }
        }
    }
}

pub fn status_incomplete(setting: LanguageSetting, present: usize, total: usize) -> String {
    if is_persian(setting) {
        format!("ناقص ({present}/{total} فایل)")
    } else {
        format!("Incomplete ({present}/{total} files)")
    }
}

pub fn server_running(setting: LanguageSetting, model: &str, port: u16) -> String {
    if is_persian(setting) {
        format!("در حال اجرا {model} (پورت {port})")
    } else {
        format!("Running {model} (port {port})")
    }
}

pub fn server_starting(setting: LanguageSetting, model: &str) -> String {
    if is_persian(setting) {
        format!("در حال شروع {model}…")
    } else {
        format!("Starting {model}…")
    }
}

pub fn server_error(setting: LanguageSetting, err: &str) -> String {
    if is_persian(setting) {
        format!("خطای مدل: {err}")
    } else {
        format!("Model error: {err}")
    }
}

pub fn review_summary_click(setting: LanguageSetting, x: Option<f32>, y: Option<f32>) -> String {
    match (x, y) {
        (Some(x), Some(y)) => {
            if is_persian(setting) {
                format!("کلیک در ({x:.0}, {y:.0})")
            } else {
                format!("Click at ({x:.0}, {y:.0})")
            }
        }
        _ => ui_text(setting, "Click at the pointer", "کلیک در محل نشانگر").to_string(),
    }
}

pub fn review_summary_double_click(
    setting: LanguageSetting,
    x: Option<f32>,
    y: Option<f32>,
) -> String {
    match (x, y) {
        (Some(x), Some(y)) => {
            if is_persian(setting) {
                format!("دوبار کلیک در ({x:.0}, {y:.0})")
            } else {
                format!("Double-click at ({x:.0}, {y:.0})")
            }
        }
        _ => ui_text(
            setting,
            "Double-click at the pointer",
            "دوبار کلیک در محل نشانگر",
        )
        .to_string(),
    }
}

pub fn review_summary_right_click(
    setting: LanguageSetting,
    x: Option<f32>,
    y: Option<f32>,
) -> String {
    match (x, y) {
        (Some(x), Some(y)) => {
            if is_persian(setting) {
                format!("کلیک راست در ({x:.0}, {y:.0})")
            } else {
                format!("Right-click at ({x:.0}, {y:.0})")
            }
        }
        _ => ui_text(
            setting,
            "Right-click at the pointer",
            "کلیک راست در محل نشانگر",
        )
        .to_string(),
    }
}

pub fn review_summary_type(setting: LanguageSetting, text: &str) -> String {
    if is_persian(setting) {
        format!("تایپ «{text}»")
    } else {
        format!("Type “{text}”")
    }
}

pub fn review_summary_press(setting: LanguageSetting, text: &str) -> String {
    if is_persian(setting) {
        format!("فشار دادن {text}")
    } else {
        format!("Press {text}")
    }
}

pub fn review_summary_open(setting: LanguageSetting, text: &str) -> String {
    if is_persian(setting) {
        format!("باز کردن {text}")
    } else {
        format!("Open {text}")
    }
}

pub fn review_summary_record(setting: LanguageSetting, seconds: i64) -> String {
    if is_persian(setting) {
        format!("ضبط صفحه به مدت {seconds} ثانیه")
    } else {
        format!("Record the screen for {seconds} s")
    }
}

pub fn review_summary_copy_screen(setting: LanguageSetting) -> String {
    ui_text(setting, "Copy a screenshot of the screen", "کپی تصویر صفحه").to_string()
}

pub fn review_summary_copy_region(
    setting: LanguageSetting,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> String {
    if is_persian(setting) {
        format!("کپی ناحیه ({x:.0}, {y:.0}, {w:.0}×{h:.0})")
    } else {
        format!("Copy region ({x:.0}, {y:.0}, {w:.0}×{h:.0})")
    }
}

pub fn review_summary_scroll(setting: LanguageSetting, dy: i64) -> String {
    if is_persian(setting) {
        format!("پیمایش {dy}")
    } else {
        format!("Scroll {dy}")
    }
}

pub fn review_summary_move(setting: LanguageSetting, x: f32, y: f32) -> String {
    if is_persian(setting) {
        format!("انتقال نشانگر به ({x:.0}, {y:.0})")
    } else {
        format!("Move pointer to ({x:.0}, {y:.0})")
    }
}

pub fn review_summary_label(setting: LanguageSetting, text: &str, x: f32, y: f32) -> String {
    if is_persian(setting) {
        format!("برچسب «{text}» در ({x:.0}, {y:.0})")
    } else {
        format!("Label “{text}” at ({x:.0}, {y:.0})")
    }
}

pub fn review_summary_box(setting: LanguageSetting, text: Option<&str>) -> String {
    match text {
        Some(text) => {
            if is_persian(setting) {
                format!("کشیدن کادر «{text}»")
            } else {
                format!("Draw box “{text}”")
            }
        }
        None => ui_text(setting, "Draw box", "کشیدن کادر").to_string(),
    }
}

pub fn review_summary_line(setting: LanguageSetting) -> String {
    ui_text(setting, "Draw line", "کشیدن خط").to_string()
}

pub fn review_summary_wait(setting: LanguageSetting, seconds: f32) -> String {
    if is_persian(setting) {
        format!("انتظار {seconds:.1} ثانیه")
    } else {
        format!("Wait {seconds:.1} s")
    }
}

pub fn action_kind(setting: LanguageSetting, name: &str) -> &'static str {
    match name {
        "open" => ui_text(setting, "Open", "باز کردن"),
        "move" => ui_text(setting, "Move", "انتقال"),
        "click" => ui_text(setting, "Click", "کلیک"),
        "double_click" => ui_text(setting, "Double-click", "دوبار کلیک"),
        "right_click" => ui_text(setting, "Right-click", "کلیک راست"),
        "scroll" => ui_text(setting, "Scroll", "پیمایش"),
        "press" => ui_text(setting, "Press", "فشار کلید"),
        "type" => ui_text(setting, "Type", "تایپ"),
        "label" => ui_text(setting, "Label", "برچسب"),
        "box" => ui_text(setting, "Box", "کادر"),
        "line" => ui_text(setting, "Line", "خط"),
        "copy_region" => ui_text(setting, "Copy region", "کپی ناحیه"),
        "record" => ui_text(setting, "Record", "ضبط"),
        "wait" => ui_text(setting, "Wait", "انتظار"),
        _ => ui_text(setting, "Action", "عملیات"),
    }
}

/// Onboarding test commands shown on the last step (kept runnable by the
/// parser in each language).
pub fn onboarding_commands(setting: LanguageSetting) -> [&'static str; 3] {
    if is_persian(setting) {
        ["برچسب سلام", "به پایین برو", "به ذخیره اشاره کن"]
    } else {
        ["label Hello", "scroll down", "point to the Search button"]
    }
}

/// True when an inline error should offer the Settings shortcut. Checks both
/// languages so localized errors and store-owned English error fragments both
/// surface the action.
pub fn error_offers_settings(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "offline",
        "permission",
        "settings",
        "record",
        "آفلاین",
        "مجوز",
        "تنظیمات",
        "ضبط",
    ]
    .iter()
    .any(|needle| lower.contains(needle) || text.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_language_selection_and_locale_detection() {
        assert!(!is_persian(LanguageSetting::En));
        assert!(is_persian(LanguageSetting::Fa));
        assert_eq!(placeholder(LanguageSetting::En), "Ask or command…");
        assert_eq!(placeholder(LanguageSetting::Fa), "بپرسید یا فرمان دهید…");
        assert!(locale_is_persian(Some("fa_IR.UTF-8")));
        assert!(locale_is_persian(Some("fa-IR")));
        assert!(locale_is_persian(Some("fa")));
        assert!(locale_is_persian(Some("fa:en")));
        assert!(!locale_is_persian(Some("en_US.UTF-8")));
        assert!(!locale_is_persian(Some("en:fa")));
        assert!(!locale_is_persian(Some("")));
        assert!(!locale_is_persian(None));
    }

    #[test]
    fn key_ui_strings_are_localized_both_ways() {
        for en in [
            status_idle(LanguageSetting::En),
            status_listening(LanguageSetting::En),
            status_thinking(LanguageSetting::En),
            status_waiting_approval(LanguageSetting::En),
            review_title(LanguageSetting::En),
            review_allow(LanguageSetting::En),
            review_cancel(LanguageSetting::En),
            microphone(LanguageSetting::En),
            settings(LanguageSetting::En),
            send(LanguageSetting::En),
            stop(LanguageSetting::En),
        ] {
            assert!(!en.is_empty());
        }
        assert_eq!(status_idle(LanguageSetting::Fa), "آماده");
        assert_eq!(status_listening(LanguageSetting::Fa), "در حال شنیدن…");
        assert_eq!(status_thinking(LanguageSetting::Fa), "در حال پردازش محلی…");
        assert_eq!(review_allow(LanguageSetting::Fa), "اجازه یک‌بار");
        assert_eq!(review_cancel(LanguageSetting::Fa), "لغو");
        assert_eq!(
            language_value_label(LanguageSetting::Fa, LanguageSetting::Auto),
            "خودکار"
        );
        assert_eq!(
            language_value_label(LanguageSetting::En, LanguageSetting::Auto),
            "Auto"
        );
        assert_eq!(
            language_value_label(LanguageSetting::Fa, LanguageSetting::En),
            "انگلیسی"
        );
        assert_eq!(
            pointer_value_label(
                LanguageSetting::Fa,
                sky_core::config::PointerMode::Sensitive
            ),
            "حساس"
        );
        assert_eq!(
            appearance_value_label(LanguageSetting::Fa, sky_core::config::Appearance::Dark),
            "تاریک"
        );
    }

    #[test]
    fn dynamic_templates_localize_and_preserve_values() {
        let fa = LanguageSetting::Fa;
        let en = LanguageSetting::En;
        assert!(model_chip(fa, "linux_fast", false).contains("آفلاین"));
        assert!(model_chip(en, "linux_fast", false).contains("offline"));
        assert!(review_window(fa, Some("Writer")).contains("Writer"));
        assert!(review_window(fa, None).contains("پنجره فعال فعلی"));
        assert!(license_line(fa, "").contains("کارت مدل"));
        assert!(license_line(en, "MIT").contains("MIT"));
        assert!(server_line(fa, "x").starts_with("سرور"));
        assert!(settings_error_line(fa, "disk").contains("disk"));
        assert!(onboarding_models_line(fa, "m", 1.5, "x").contains("مدل‌ها"));
        assert!(onboarding_licenses_line(fa, "MIT").starts_with("مجوزها"));
        assert!(estimate_text(fa, Some("~4 GiB"), None).contains("VRAM"));
        assert!(estimate_text(en, None, Some("~8 GiB")).contains("RAM: ~8 GiB"));
        assert_eq!(estimate_text(en, None, None), "estimate not listed");
        assert!(status_incomplete(fa, 1, 3).contains("1/3"));
        assert!(server_running(fa, "m", 8080).contains("8080"));
        assert!(server_starting(fa, "m").contains("m"));
        assert!(server_error(fa, "oops").contains("oops"));
        assert_eq!(step_label(fa, 2, 4), "sky · مرحله 2/4");
        assert_eq!(step_label(en, 2, 4), "sky · step 2/4");
        assert_eq!(
            review_summary_click(en, Some(10.0), Some(20.0)),
            "Click at (10, 20)"
        );
        assert!(review_summary_click(fa, Some(10.0), Some(20.0)).contains("کلیک"));
        assert!(review_summary_double_click(fa, None, None).contains("دوبار"));
        assert!(review_summary_right_click(fa, None, None).contains("راست"));
        assert!(review_summary_type(fa, "سلام").contains("سلام"));
        assert!(review_summary_press(en, "ctrl+c").contains("ctrl+c"));
        assert!(review_summary_open(en, "browser").contains("browser"));
        assert!(review_summary_record(en, 3).contains("3"));
        assert!(review_summary_copy_screen(fa).contains("کپی"));
        assert!(review_summary_copy_region(fa, 1.0, 2.0, 3.0, 4.0).contains("کپی"));
        assert!(review_summary_scroll(en, 600).contains("600"));
        assert!(review_summary_move(fa, 1.0, 2.0).contains("نشانگر"));
        assert!(review_summary_label(fa, "x", 1.0, 2.0).contains("برچسب"));
        assert!(review_summary_box(fa, Some("x")).contains("کادر"));
        assert!(review_summary_box(en, None).contains("Draw box"));
        assert!(review_summary_line(fa).contains("خط"));
        assert!(review_summary_wait(en, 1.5).contains("1.5"));
        assert_eq!(action_kind(fa, "click"), "کلیک");
        assert_eq!(action_kind(en, "click"), "Click");
        assert_eq!(action_kind(en, "unknown"), "Action");
        assert!(onboarding_commands(fa)[0].contains("سلام"));
        assert_eq!(onboarding_commands(en)[0], "label Hello");
        assert!(error_offers_settings(
            "Local model offline — fast commands still work"
        ));
        assert!(error_offers_settings(
            "مدل محلی آفلاین است — فرمان‌های سریع هنوز کار می‌کنند"
        ));
        assert!(!error_offers_settings("unexpected parser issue"));
    }
}
