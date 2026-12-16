//! `models.toml` parsing and local app settings.

use crate::error::SkyError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const EMBEDDED_MODELS_TOML: &str = include_str!("../../../models.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsConfig {
    pub schema: u32,
    #[serde(default)]
    pub updated: String,
    pub serving: Serving,
    #[serde(default)]
    pub models: BTreeMap<String, ModelSpec>,
    #[serde(default)]
    pub speech: SpeechCatalog,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
}

impl ModelsConfig {
    /// Parse the `models.toml` bundled with the binary.
    pub fn embedded() -> Result<Self, SkyError> {
        parse_models_toml(EMBEDDED_MODELS_TOML)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, SkyError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| SkyError::Config(format!("cannot read models.toml: {e}")))?;
        parse_models_toml(&text)
    }

    /// Resolve a profile to concrete model ids in priority order.
    pub fn profile_model_ids(&self, profile: &Profile) -> Vec<String> {
        let mut ids = Vec::new();
        for field in [&profile.model, &profile.models] {
            let Some(field) = field else { continue };
            for token in field.split(|c: char| {
                c.is_whitespace() || matches!(c, ',' | '/' | '+' | '(' | ')' | '[' | ']')
            }) {
                let t = token.trim();
                if self.models.contains_key(t) && !ids.iter().any(|id| id == t) {
                    ids.push(t.to_string());
                }
            }
        }
        ids
    }

    pub fn model_files(&self, id: &str) -> Option<&[ModelFile]> {
        self.models.get(id).map(|m| m.files.as_slice())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Serving {
    pub runtime: String,
    #[serde(default)]
    pub default_flags: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    pub title: String,
    pub role: ModelRole,
    #[serde(default)]
    pub hf_repo: String,
    #[serde(default)]
    pub files: Vec<ModelFile>,
    #[serde(default)]
    pub alt_files: Vec<ModelFile>,
    #[serde(default)]
    pub params: String,
    #[serde(default)]
    pub context: u64,
    pub license: String,
    #[serde(default)]
    pub languages: String,
    #[serde(default)]
    pub vendor_claims: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub mlx_alt: Option<String>,
    #[serde(default)]
    pub gguf_alt: Option<String>,
    #[serde(default)]
    pub vision_caveat: Option<String>,
    #[serde(default)]
    pub role_in_stack: Option<String>,
}

impl ModelSpec {
    pub fn total_size_mib(&self) -> f64 {
        self.files.iter().map(|f| f.size_mib).sum()
    }

    pub fn model_file(&self) -> Option<&ModelFile> {
        self.files
            .iter()
            .find(|f| f.role == FileRole::Model)
            .or_else(|| self.files.first())
    }

    pub fn mmproj_file(&self) -> Option<&ModelFile> {
        self.files.iter().find(|f| f.role == FileRole::Mmproj)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelRole {
    Vision,
    Text,
    Omni,
    Speech,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileRole {
    #[default]
    Model,
    Mmproj,
    Draft,
    Mtp,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFile {
    pub name: String,
    pub size_mib: f64,
    pub size_bytes: u64,
    #[serde(default)]
    pub role: FileRole,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechCatalog {
    #[serde(default)]
    pub asr: BTreeMap<String, SpeechEngine>,
    #[serde(default)]
    pub tts: BTreeMap<String, SpeechEngine>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechEngine {
    pub title: String,
    #[serde(default)]
    pub runtime: String,
    #[serde(default)]
    pub params: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub languages: String,
    #[serde(default)]
    pub measured: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub machine: String,
    #[serde(default)]
    pub intent: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, deserialize_with = "deserialize_model_list")]
    pub models: Option<String>,
    #[serde(default)]
    pub speech_asr: Option<String>,
    #[serde(default)]
    pub speech_tts_en: Option<String>,
    #[serde(default)]
    pub speech_tts_fa: Option<String>,
    #[serde(default)]
    pub estimated_vram_gib: Option<String>,
    #[serde(default)]
    pub estimated_memory_gib: Option<String>,
    #[serde(default)]
    pub notes: String,
}

fn deserialize_model_list<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrVec {
        One(String),
        Many(Vec<String>),
    }
    let value = Option::<StringOrVec>::deserialize(deserializer)?;
    Ok(value.map(|v| match v {
        StringOrVec::One(s) => s,
        StringOrVec::Many(items) => items.join(" "),
    }))
}

pub fn parse_models_toml(text: &str) -> Result<ModelsConfig, SkyError> {
    let cfg: ModelsConfig =
        toml::from_str(text).map_err(|e| SkyError::Config(format!("models.toml: {e}")))?;
    if cfg.schema != 1 {
        return Err(SkyError::Config(format!(
            "unsupported models.toml schema {}",
            cfg.schema
        )));
    }
    for (id, model) in &cfg.models {
        if model.title.trim().is_empty() {
            return Err(SkyError::Config(format!("model '{id}' has empty title")));
        }
        if model.license.trim().is_empty() {
            return Err(SkyError::Config(format!("model '{id}' has no license")));
        }
        for file in model.files.iter().chain(model.alt_files.iter()) {
            if file.name.trim().is_empty()
                || !file.size_mib.is_finite()
                || file.size_mib <= 0.0
                || file.size_bytes == 0
            {
                return Err(SkyError::Config(format!(
                    "model '{id}' has an invalid file entry"
                )));
            }
            if let Some(hash) = &file.sha256 {
                if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(SkyError::Config(format!(
                        "model '{id}' file '{}' has invalid sha256",
                        file.name
                    )));
                }
            }
        }
        if matches!(model.role, ModelRole::Vision | ModelRole::Omni)
            && !model.files.is_empty()
            && model.mmproj_file().is_none()
        {
            return Err(SkyError::Config(format!(
                "vision model '{id}' has no mmproj file"
            )));
        }
    }
    for (pid, profile) in &cfg.profiles {
        if profile.model.is_none() && profile.models.is_none() {
            return Err(SkyError::Config(format!("profile '{pid}' names no model")));
        }
        if cfg.profile_model_ids(profile).is_empty() {
            return Err(SkyError::Config(format!(
                "profile '{pid}' references no known model id"
            )));
        }
    }
    Ok(cfg)
}

pub fn load_models_toml(path: impl AsRef<Path>) -> Result<ModelsConfig, SkyError> {
    ModelsConfig::load(path)
}

/// Which speech language to expect. `Auto` lets ASR detect the language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LanguageSetting {
    #[default]
    Auto,
    En,
    Fa,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PointerMode {
    #[default]
    Sensitive,
    Standard,
    Controller,
}

impl PointerMode {
    pub fn action_limit_px(self) -> f32 {
        match self {
            PointerMode::Sensitive => 5.0,
            PointerMode::Standard => 10.0,
            PointerMode::Controller => 16.0,
        }
    }

    pub fn wait_limit_px(self) -> f32 {
        match self {
            PointerMode::Sensitive => 6.0,
            PointerMode::Standard => 10.0,
            PointerMode::Controller => 16.0,
        }
    }
}

/// User preferences stored as JSON in `~/.config/sky/settings.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub model_profile: String,
    pub language: LanguageSetting,
    pub appearance: Appearance,
    pub reduced_motion: bool,
    pub pointer_mode: PointerMode,
    pub share_control_names: bool,
    pub tts_enabled: bool,
    pub record_enabled: bool,
    pub onboarding_done: bool,
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    pub logs_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model_profile: "linux_fast".into(),
            language: LanguageSetting::Auto,
            appearance: Appearance::System,
            reduced_motion: false,
            pointer_mode: PointerMode::Sensitive,
            share_control_names: false,
            tts_enabled: true,
            record_enabled: false,
            onboarding_done: false,
            window_x: None,
            window_y: None,
            logs_enabled: true,
        }
    }
}

impl Settings {
    pub fn config_dir() -> std::path::PathBuf {
        if let Ok(dir) = std::env::var("SKY_CONFIG_DIR") {
            return dir.into();
        }
        let base = std::env::var("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
                    .join(".config")
            });
        base.join("sky")
    }

    pub fn path() -> std::path::PathBuf {
        Self::config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path()).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Result<Self, SkyError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| SkyError::Config(format!("settings: {e}")))?;
        let settings: Settings =
            serde_json::from_str(&text).map_err(|e| SkyError::Config(format!("settings: {e}")))?;
        Ok(settings)
    }

    pub fn save(&self) -> Result<(), SkyError> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), SkyError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_models_parse_and_validate() {
        let cfg = ModelsConfig::embedded().expect("embedded models.toml parses");
        assert_eq!(cfg.schema, 1);
        assert!(cfg.models.contains_key("lfm3_vl_2b"));
        assert!(cfg.models.contains_key("qwen3_5_4b"));
        assert!(cfg.profiles.contains_key("linux_fast"));
        let fast = &cfg.profiles["linux_fast"];
        assert_eq!(cfg.profile_model_ids(fast), vec!["lfm3_vl_2b"]);
        let bilingual = &cfg.profiles["linux_bilingual"];
        assert_eq!(cfg.profile_model_ids(bilingual), vec!["qwen3_5_4b"]);
        assert!(cfg.profiles.contains_key("mac_m4_16gb"));
        let lfm = &cfg.models["lfm3_vl_2b"];
        assert_eq!(lfm.role, ModelRole::Vision);
        assert!((lfm.total_size_mib() - (1048.7 + 193.6)).abs() < 0.01);
        assert!(lfm.mmproj_file().unwrap().name.starts_with("mmproj"));
        assert!(lfm.license.contains("LFM"));
    }

    #[test]
    fn unknown_field_is_rejected() {
        let err = parse_models_toml("[serving]\nruntime='x'\nbogus=1\n").unwrap_err();
        assert!(matches!(err, SkyError::Config(_)));
    }

    #[test]
    fn missing_file_or_bad_schema_rejected() {
        assert!(ModelsConfig::load("/definitely/missing/models.toml").is_err());
        let text = "schema = 2\n[serving]\nruntime='x'\n";
        assert!(parse_models_toml(text).is_err());
    }

    #[test]
    fn vision_without_mmproj_rejected() {
        let text = r#"
schema = 1
[serving]
runtime = "x"
[models.bad]
title = "Bad"
role = "vision"
license = "MIT"
files = [{ name = "a.gguf", size_mib = 10, size_bytes = 10485760, role = "model" }]
[profiles.p]
model = "bad"
"#;
        assert!(parse_models_toml(text).is_err());
    }

    #[test]
    fn manifest_file_requires_exact_size_bytes() {
        let text = r#"
schema = 1
[serving]
runtime = "x"
[models.nosize]
title = "No size bytes"
role = "text"
license = "MIT"
files = [{ name = "a.gguf", size_mib = 10, role = "model" }]
[profiles.p]
model = "nosize"
"#;
        assert!(parse_models_toml(text).is_err());
    }

    #[test]
    fn settings_round_trip_and_defaults() {
        let mut s = Settings::default();
        assert!(!s.share_control_names);
        assert_eq!(s.pointer_mode, PointerMode::Sensitive);
        s.language = LanguageSetting::Fa;
        s.share_control_names = true;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        s.save_to(&p).unwrap();
        let loaded = Settings::load_from(&p).unwrap();
        assert_eq!(s, loaded);
        let partial = r#"{"language":"en"}"#;
        let p2 = dir.path().join("partial.json");
        std::fs::write(&p2, partial).unwrap();
        let loaded = Settings::load_from(&p2).unwrap();
        assert_eq!(loaded.language, LanguageSetting::En);
        assert_eq!(loaded.model_profile, "linux_fast");
    }

    #[test]
    fn pointer_modes_match_opensky_limits() {
        assert_eq!(PointerMode::default(), PointerMode::Sensitive);
        assert_eq!(Settings::default().pointer_mode, PointerMode::Sensitive);
        assert_eq!(PointerMode::Sensitive.action_limit_px(), 5.0);
        assert_eq!(PointerMode::Sensitive.wait_limit_px(), 6.0);
        assert_eq!(PointerMode::Standard.action_limit_px(), 10.0);
        assert_eq!(PointerMode::Controller.action_limit_px(), 16.0);
        for (mode, serialized) in [
            (PointerMode::Sensitive, "\"sensitive\""),
            (PointerMode::Standard, "\"standard\""),
            (PointerMode::Controller, "\"controller\""),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), serialized);
            assert_eq!(
                serde_json::from_str::<PointerMode>(serialized).unwrap(),
                mode
            );
        }
    }
}
