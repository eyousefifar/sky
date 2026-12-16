//! Settings helpers: profile/language/appearance cycling, localized labels
//! and model summary derived from the embedded `models.toml`.

use crate::i18n;
use crate::services::models::{ModelServerStatus, ModelUiStatus};
use sky_core::config::{Appearance, LanguageSetting, PointerMode};
use sky_core::{ModelsConfig, Profile, Settings};

pub fn profile_ids(cfg: &ModelsConfig) -> Vec<String> {
    cfg.profiles.keys().cloned().collect()
}

/// Cycle the selected profile by `delta` over the embedded profile list.
/// Returns true if settings changed.
pub fn cycle_profile(settings: &mut Settings, cfg: &ModelsConfig, delta: i32) -> bool {
    let ids = profile_ids(cfg);
    if ids.is_empty() {
        return false;
    }
    let cur = ids
        .iter()
        .position(|id| id == &settings.model_profile)
        .unwrap_or(0) as i32;
    let n = ids.len() as i32;
    let next = ((cur + delta) % n + n) % n;
    let new_id = ids[next as usize].clone();
    if new_id != settings.model_profile {
        settings.model_profile = new_id;
        true
    } else {
        false
    }
}

pub fn cycle_language(settings: &mut Settings, delta: i32) -> bool {
    let order = [
        LanguageSetting::Auto,
        LanguageSetting::En,
        LanguageSetting::Fa,
    ];
    let cur = order
        .iter()
        .position(|v| *v == settings.language)
        .unwrap_or(0) as i32;
    let n = order.len() as i32;
    let next = order[(((cur + delta) % n + n) % n) as usize];
    if next != settings.language {
        settings.language = next;
        true
    } else {
        false
    }
}

pub fn cycle_appearance(settings: &mut Settings, delta: i32) -> bool {
    let order = [Appearance::System, Appearance::Light, Appearance::Dark];
    let cur = order
        .iter()
        .position(|v| *v == settings.appearance)
        .unwrap_or(0) as i32;
    let n = order.len() as i32;
    let next = order[(((cur + delta) % n + n) % n) as usize];
    if next != settings.appearance {
        settings.appearance = next;
        true
    } else {
        false
    }
}

pub fn cycle_pointer_mode(settings: &mut Settings, delta: i32) -> bool {
    let order = [
        PointerMode::Sensitive,
        PointerMode::Standard,
        PointerMode::Controller,
    ];
    let cur = order
        .iter()
        .position(|v| *v == settings.pointer_mode)
        .unwrap_or(0) as i32;
    let n = order.len() as i32;
    let next = order[(((cur + delta) % n + n) % n) as usize];
    if next != settings.pointer_mode {
        settings.pointer_mode = next;
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSummary {
    pub id: String,
    pub intent: String,
    pub machine: String,
    pub model_ids: Vec<String>,
    pub total_mib: f64,
    pub licenses: Vec<String>,
    pub estimate: String,
    pub vram: Option<String>,
    pub ram: Option<String>,
    pub notes: String,
}

pub fn profile_summary(cfg: &ModelsConfig, profile_id: &str) -> Option<ProfileSummary> {
    let profile: &Profile = cfg.profiles.get(profile_id)?;
    let model_ids = cfg.profile_model_ids(profile);
    let mut total_mib = 0.0;
    let mut licenses = Vec::new();
    for id in &model_ids {
        if let Some(spec) = cfg.models.get(id) {
            total_mib += spec.total_size_mib();
            licenses.push(format!("{} — {}", spec.title, spec.license));
        }
    }
    if let Some(id) = profile.speech_asr.as_deref() {
        if let Some(engine) = cfg.speech.asr.get(id) {
            licenses.push(format!("{} — {}", engine.title, engine.license));
        }
    }
    for id in [&profile.speech_tts_en, &profile.speech_tts_fa]
        .into_iter()
        .flatten()
    {
        if let Some(engine) = cfg.speech.tts.get(id) {
            let line = format!("{} — {}", engine.title, engine.license);
            if !licenses.contains(&line) {
                licenses.push(line);
            }
        }
    }
    let vram = profile.estimated_vram_gib.clone();
    let ram = profile.estimated_memory_gib.clone();
    let estimate = i18n::estimate_text(LanguageSetting::En, vram.as_deref(), ram.as_deref());
    Some(ProfileSummary {
        id: profile_id.to_string(),
        intent: profile.intent.clone(),
        machine: profile.machine.clone(),
        model_ids,
        total_mib,
        licenses,
        estimate,
        vram,
        ram,
        notes: profile.notes.clone(),
    })
}

/// Localized estimate label for the profile summary (the stored `estimate`
/// stays English for compatibility with non-UI callers/tests).
pub fn localized_estimate(ui: LanguageSetting, summary: &ProfileSummary) -> String {
    i18n::estimate_text(ui, summary.vram.as_deref(), summary.ram.as_deref())
}

pub fn language_label(ui: LanguageSetting, value: LanguageSetting) -> &'static str {
    i18n::language_value_label(ui, value)
}

pub fn appearance_label(ui: LanguageSetting, value: Appearance) -> &'static str {
    i18n::appearance_value_label(ui, value)
}

pub fn pointer_label(ui: LanguageSetting, value: PointerMode) -> &'static str {
    i18n::pointer_value_label(ui, value)
}

pub fn model_status_label(ui: LanguageSetting, status: &ModelUiStatus) -> String {
    match status {
        ModelUiStatus::NotDownloaded { present: 0, .. } => {
            i18n::ui_text(ui, "Not downloaded", "دانلود نشده").to_string()
        }
        ModelUiStatus::NotDownloaded { present, total } => {
            i18n::status_incomplete(ui, *present, *total)
        }
        ModelUiStatus::Downloading => {
            i18n::ui_text(ui, "Downloading…", "در حال دریافت…").to_string()
        }
        ModelUiStatus::Ready => i18n::ui_text(ui, "Ready on disk", "آماده روی دیسک").to_string(),
    }
}

pub fn model_server_status_label(ui: LanguageSetting, status: &ModelServerStatus) -> String {
    match status {
        ModelServerStatus::Unloaded => i18n::ui_text(ui, "Not loaded", "بارگذاری نشده").to_string(),
        ModelServerStatus::Loading(model) => i18n::server_starting(ui, model),
        ModelServerStatus::Ready { model_id, port, .. } => {
            i18n::server_running(ui, model_id, *port)
        }
        ModelServerStatus::Error(err) => i18n::server_error(ui, err),
    }
}

pub fn permission_state_label(
    ui: LanguageSetting,
    state: sky_platform::PermissionState,
) -> &'static str {
    match state {
        sky_platform::PermissionState::Granted => i18n::permission_granted(ui),
        sky_platform::PermissionState::Denied => i18n::permission_denied(ui),
        sky_platform::PermissionState::NotRequired => i18n::permission_not_required(ui),
        sky_platform::PermissionState::Unknown => i18n::permission_unknown(ui),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_core::parse_models_toml;

    fn cfg() -> ModelsConfig {
        ModelsConfig::embedded().expect("embedded models config")
    }

    #[test]
    fn cycles_through_profiles_languages_and_appearance() {
        let cfg = cfg();
        let mut s = Settings::default();
        let original = s.model_profile.clone();
        assert!(cycle_profile(&mut s, &cfg, 1));
        assert_ne!(s.model_profile, original);
        assert!(cycle_profile(&mut s, &cfg, -1));
        assert_eq!(s.model_profile, original);

        assert!(cycle_language(&mut s, 1));
        assert_eq!(s.language, LanguageSetting::En);
        assert!(cycle_language(&mut s, 1));
        assert_eq!(s.language, LanguageSetting::Fa);
        assert!(cycle_language(&mut s, 1));
        assert_eq!(s.language, LanguageSetting::Auto);

        assert!(cycle_appearance(&mut s, 1));
        assert_eq!(s.appearance, Appearance::Light);
        assert!(cycle_appearance(&mut s, 1));
        assert_eq!(s.appearance, Appearance::Dark);
        assert!(cycle_pointer_mode(&mut s, 1));
        assert_eq!(s.pointer_mode, PointerMode::Standard);
    }

    #[test]
    fn embedded_profile_summary_has_models_and_licenses() {
        let cfg = cfg();
        let summary = profile_summary(&cfg, "linux_fast").unwrap();
        assert_eq!(summary.model_ids, vec!["lfm3_vl_2b"]);
        assert!(summary.total_mib > 1000.0);
        assert!(summary.licenses.iter().any(|l| l.contains("LFM")));
        assert!(summary.estimate.contains("VRAM"));
        assert!(profile_summary(&cfg, "does-not-exist").is_none());
    }

    #[test]
    fn labels_and_statuses_localize_en_fa() {
        let en = LanguageSetting::En;
        let fa = LanguageSetting::Fa;
        assert_eq!(language_label(en, LanguageSetting::Auto), "Auto");
        assert_eq!(language_label(fa, LanguageSetting::Auto), "خودکار");
        assert_eq!(language_label(fa, LanguageSetting::En), "انگلیسی");
        assert_eq!(language_label(fa, LanguageSetting::Fa), "فارسی");
        assert_eq!(appearance_label(en, Appearance::System), "System");
        assert_eq!(appearance_label(fa, Appearance::Light), "روشن");
        assert_eq!(pointer_label(en, PointerMode::Sensitive), "Sensitive");
        assert_eq!(pointer_label(fa, PointerMode::Controller), "کنترل‌ر");

        assert_eq!(
            model_status_label(fa, &ModelUiStatus::Ready),
            "آماده روی دیسک"
        );
        assert_eq!(
            model_status_label(en, &ModelUiStatus::Downloading),
            "Downloading…"
        );
        assert_eq!(
            model_status_label(
                fa,
                &ModelUiStatus::NotDownloaded {
                    present: 1,
                    total: 4
                }
            ),
            "ناقص (1/4 فایل)"
        );
        assert_eq!(
            model_status_label(
                fa,
                &ModelUiStatus::NotDownloaded {
                    present: 0,
                    total: 4
                }
            ),
            "دانلود نشده"
        );
        assert_eq!(
            model_server_status_label(fa, &ModelServerStatus::Unloaded),
            "بارگذاری نشده"
        );
        assert_eq!(
            model_server_status_label(
                fa,
                &ModelServerStatus::Ready {
                    model_id: "lfm3_vl_2b".into(),
                    port: 8080,
                    url: "http://127.0.0.1:8080/v1".into(),
                    pid: 1
                }
            ),
            "در حال اجرا lfm3_vl_2b (پورت 8080)"
        );
        assert_eq!(
            model_server_status_label(fa, &ModelServerStatus::Loading("m".into())),
            "در حال شروع m…"
        );
        assert!(
            model_server_status_label(en, &ModelServerStatus::Error("x".into()))
                .contains("Model error")
        );
        assert_eq!(
            permission_state_label(fa, sky_platform::PermissionState::Granted),
            "اعطا شده"
        );
        assert_eq!(
            permission_state_label(en, sky_platform::PermissionState::NotRequired),
            "Not required"
        );

        let summary = profile_summary(&cfg(), "linux_fast").unwrap();
        assert!(localized_estimate(fa, &summary).contains("VRAM"));
    }

    #[test]
    fn settings_round_trip_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let s = Settings {
            onboarding_done: true,
            language: LanguageSetting::Fa,
            ..Default::default()
        };
        s.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(s, loaded);
    }

    #[test]
    fn malformed_models_toml_is_rejected_by_core() {
        assert!(parse_models_toml("[serving]\nruntime='x'\n").is_err());
    }
}
