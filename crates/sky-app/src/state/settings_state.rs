//! Settings helpers: profile/language/appearance cycling and model summary
//! derived from the embedded `models.toml`.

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
    let estimate = profile
        .estimated_vram_gib
        .as_ref()
        .map(|v| format!("VRAM ~{v} GiB"))
        .or_else(|| {
            profile
                .estimated_memory_gib
                .as_ref()
                .map(|v| format!("RAM ~{v} GiB"))
        })
        .unwrap_or_else(|| "estimate not listed".into());
    Some(ProfileSummary {
        id: profile_id.to_string(),
        intent: profile.intent.clone(),
        machine: profile.machine.clone(),
        model_ids,
        total_mib,
        licenses,
        estimate,
        notes: profile.notes.clone(),
    })
}

pub fn language_label(lang: LanguageSetting) -> &'static str {
    match lang {
        LanguageSetting::Auto => "Auto",
        LanguageSetting::En => "English",
        LanguageSetting::Fa => "فارسی",
    }
}

pub fn appearance_label(a: Appearance) -> &'static str {
    match a {
        Appearance::System => "System",
        Appearance::Light => "Light",
        Appearance::Dark => "Dark",
    }
}

pub fn pointer_label(p: PointerMode) -> &'static str {
    match p {
        PointerMode::Sensitive => "Sensitive",
        PointerMode::Standard => "Standard",
        PointerMode::Controller => "Controller",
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
