//! Standardized eval metadata: date, machine, session, crate version, commit,
//! prompt fingerprint, and optional model/engine details resolved from
//! `models.toml` plus explicit CLI overrides.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SKY_EVAL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Standard metadata block emitted by every `sky-eval` subcommand under `meta`.
/// Optional fields serialize as `null` so every result has the same shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalMeta {
    pub command: String,
    pub acceptance_id: String,
    pub date: String,
    pub machine: String,
    pub session: String,
    pub sky_eval_version: String,
    pub commit: String,
    pub prompt_version: String,
    pub engine_version: Option<String>,
    pub model: Option<String>,
    pub model_file: Option<String>,
    pub mmproj_file: Option<String>,
    pub quant: Option<String>,
    pub flags: Option<Vec<String>>,
    /// Backwards-compatible engine description (e.g. voice `FakeAsr(...)`).
    pub engine: Option<String>,
    /// Backwards-compatible free-form note.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MetaOptions {
    pub engine_version: Option<String>,
    pub model: Option<String>,
    pub model_file: Option<String>,
    pub mmproj_file: Option<String>,
    pub quant: Option<String>,
    pub flags: Option<Vec<String>>,
    pub engine: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestModelMeta {
    pub id: String,
    pub model_file: Option<String>,
    pub mmproj_file: Option<String>,
    pub quant: Option<String>,
    pub flags: Vec<String>,
    pub engine_version: String,
}

fn nonempty_trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Pick the first non-empty machine candidate, never returning an empty string.
pub fn resolve_machine(candidates: &[Option<String>], etc_hostname: Option<&str>) -> String {
    for candidate in candidates {
        if let Some(v) = nonempty_trimmed(candidate.clone()) {
            return v;
        }
    }
    if let Some(v) = etc_hostname.map(str::trim).filter(|v| !v.is_empty()) {
        return v.to_string();
    }
    "unknown".to_string()
}

pub fn machine_name() -> String {
    let candidates = [
        std::env::var("SKY_EVAL_MACHINE").ok(),
        std::env::var("HOSTNAME").ok(),
        std::env::var("HOST").ok(),
        std::env::var("COMPUTERNAME").ok(),
        Command::new("hostname")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()),
    ];
    let etc = std::fs::read_to_string("/etc/hostname").ok();
    resolve_machine(&candidates, etc.as_deref())
}

/// Pick the first non-empty session candidate (desktop/session/display), never
/// returning an empty string.
pub fn resolve_session(candidates: &[Option<String>]) -> String {
    for candidate in candidates {
        if let Some(v) = nonempty_trimmed(candidate.clone()) {
            return v;
        }
    }
    "unknown".to_string()
}

pub fn session_name() -> String {
    resolve_session(&[
        std::env::var("XDG_CURRENT_DESKTOP").ok(),
        std::env::var("XDG_SESSION_DESKTOP").ok(),
        std::env::var("XDG_SESSION_TYPE").ok(),
        std::env::var("WAYLAND_DISPLAY").ok(),
        std::env::var("DISPLAY").ok(),
    ])
}

fn now_date() -> String {
    let from_cmd = Command::new("date")
        .args(["+%Y-%m-%dT%H:%M:%S%z"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(date) = from_cmd {
        return date;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

/// Short commit hash from `SKY_GIT_COMMIT` or `git rev-parse --short HEAD`,
/// falling back to `"unknown"` when git metadata is unavailable.
pub fn commit_for(root: &Path) -> String {
    if let Some(v) = nonempty_trimmed(std::env::var("SKY_GIT_COMMIT").ok()) {
        return v;
    }
    let from_git = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    from_git.unwrap_or_else(|| "unknown".to_string())
}

/// Stable FNV-1a 64-bit fingerprint (length-prefixed strings) for prompt text.
pub(crate) struct Fingerprint(u64);

impl Fingerprint {
    pub(crate) fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn update_str(&mut self, s: &str) {
        self.update(&(s.len() as u64).to_le_bytes());
        self.update(s.as_bytes());
    }
}

/// Fingerprint the model-facing prompt templates (all turn kinds/languages)
/// plus the pointing eval prompt so prompt edits change eval metadata.
pub fn prompt_version() -> String {
    use sky_agent::{build_prompt_bundle, TurnKind};
    use sky_core::Language;

    let mut fp = Fingerprint::new();
    for kind in [TurnKind::AskAct, TurnKind::Point, TurnKind::Chat] {
        for lang in [Language::Auto, Language::En, Language::Fa] {
            let bundle = build_prompt_bundle(
                kind,
                lang,
                "probe",
                Some("[\"button\",\"probe\",0,0]"),
                Some("probe observation"),
                Some(true),
            );
            fp.update_str(kind.as_str());
            fp.update_str(&bundle.system);
            fp.update_str(&bundle.user);
            fp.update_str(&bundle.max_tokens.to_string());
            if let Some(schema) = &bundle.schema {
                fp.update_str(&schema.to_string());
            }
        }
    }
    crate::pointing::fingerprint_prompts(&mut fp);
    format!("fnv1a64:{:016x}", fp.0)
}

/// Extract a quantization tag such as `Q4_K_M`/`F16` from a GGUF file name.
pub fn extract_quant(file_name: &str) -> Option<String> {
    let base = file_name.rsplit('/').next().unwrap_or(file_name);
    let stem = base.strip_suffix(".gguf").unwrap_or(base);
    let token = stem.rsplit('-').next().unwrap_or(stem);
    let upper = token.to_uppercase();
    let starts_q = upper.starts_with('Q')
        && upper
            .chars()
            .nth(1)
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false);
    let known = ["F16", "F32", "BF16"]
        .iter()
        .any(|p| upper == *p || upper.starts_with(&format!("{p}_")));
    if starts_q || known || upper.starts_with("IQ") || upper.starts_with("BF") {
        Some(token.to_string())
    } else {
        None
    }
}

fn normalize_id(s: &str) -> String {
    s.trim().to_lowercase().replace(['-', ' '], "_")
}

/// Resolve a `models.toml` model id or profile name into manifest metadata.
/// `model` in CLI output uses hyphenated ids like `lfm3-vl-2b`; this accepts
/// both hyphen/underscore and profile names.
pub fn resolve_model(root: &Path, model_arg: &str) -> Option<ManifestModelMeta> {
    let cfg = sky_core::ModelsConfig::load(root.join("models.toml")).ok()?;
    let wanted = normalize_id(model_arg);
    let mut model_id: Option<String> = None;
    for id in cfg.models.keys() {
        if normalize_id(id) == wanted {
            model_id = Some(id.clone());
            break;
        }
    }
    if model_id.is_none() {
        for (pid, profile) in &cfg.profiles {
            if normalize_id(pid) == wanted {
                if let Some(m) = &profile.model {
                    if cfg.models.contains_key(m) {
                        model_id = Some(m.clone());
                    }
                }
                break;
            }
        }
    }
    let model_id = model_id?;
    let spec = cfg.models.get(&model_id)?;
    let model_file = spec.model_file().map(|f| f.name.clone());
    let mmproj_file = spec.mmproj_file().map(|f| f.name.clone());
    let quant = model_file.as_deref().and_then(extract_quant);
    Some(ManifestModelMeta {
        id: model_id,
        model_file,
        mmproj_file,
        quant,
        flags: cfg.serving.default_flags.clone(),
        engine_version: cfg.serving.runtime.clone(),
    })
}

pub fn eval_meta(root: &Path, command: &str, acceptance_id: &str, opts: MetaOptions) -> EvalMeta {
    let resolved = opts.model.as_deref().and_then(|m| resolve_model(root, m));
    let mut engine_version = nonempty_trimmed(opts.engine_version);
    let mut model_file = nonempty_trimmed(opts.model_file);
    let mut mmproj_file = nonempty_trimmed(opts.mmproj_file);
    let mut quant = nonempty_trimmed(opts.quant);
    let mut flags = opts.flags.filter(|f| !f.is_empty()).map(|f| {
        f.into_iter()
            .filter(|v| !v.trim().is_empty())
            .collect::<Vec<_>>()
    });
    if let Some(resolved) = resolved {
        if engine_version.is_none() && !resolved.engine_version.trim().is_empty() {
            engine_version = Some(resolved.engine_version);
        }
        if model_file.is_none() {
            model_file = resolved.model_file;
        }
        if mmproj_file.is_none() {
            mmproj_file = resolved.mmproj_file;
        }
        if quant.is_none() {
            quant = resolved.quant;
        }
        if flags.is_none() && !resolved.flags.is_empty() {
            flags = Some(resolved.flags);
        }
    }
    EvalMeta {
        command: command.to_string(),
        acceptance_id: acceptance_id.to_string(),
        date: now_date(),
        machine: machine_name(),
        session: session_name(),
        sky_eval_version: SKY_EVAL_VERSION.to_string(),
        commit: commit_for(root),
        prompt_version: prompt_version(),
        engine_version,
        model: nonempty_trimmed(opts.model),
        model_file,
        mmproj_file,
        quant,
        flags,
        engine: nonempty_trimmed(opts.engine),
        note: nonempty_trimmed(opts.note),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn machine_and_session_never_empty() {
        assert_eq!(
            resolve_machine(
                &[None, Some("  ".into()), Some(" box-1 ".into())],
                Some("etc-box")
            ),
            "box-1"
        );
        assert_eq!(
            resolve_machine(&[None, Some(String::new())], Some("etc-box\n")),
            "etc-box"
        );
        assert_eq!(resolve_machine(&[None, Some("".into())], None), "unknown");
        assert_eq!(
            resolve_session(&[None, Some("".into()), Some("COSMIC".into())]),
            "COSMIC"
        );
        assert_eq!(resolve_session(&[None, Some(" ".into())]), "unknown");
        assert!(!machine_name().trim().is_empty());
        assert!(!session_name().trim().is_empty());
    }

    #[test]
    fn quant_extraction_from_gguf_names() {
        assert_eq!(
            extract_quant("LFM3-VL-2B-Q4_K_M.gguf").as_deref(),
            Some("Q4_K_M")
        );
        assert_eq!(
            extract_quant("mmproj-LFM3-VL-2B-Q8_0.gguf").as_deref(),
            Some("Q8_0")
        );
        assert_eq!(extract_quant("mmproj-F16.gguf").as_deref(), Some("F16"));
        assert_eq!(extract_quant("model.gguf"), None);
    }

    #[test]
    fn manifest_model_resolution_fills_model_metadata() {
        let lfm = resolve_model(&root(), "lfm3-vl-2b").expect("lfm model in models.toml");
        assert_eq!(lfm.id, "lfm3_vl_2b");
        assert_eq!(lfm.model_file.as_deref(), Some("LFM3-VL-2B-Q4_K_M.gguf"));
        assert_eq!(
            lfm.mmproj_file.as_deref(),
            Some("mmproj-LFM3-VL-2B-Q8_0.gguf")
        );
        assert_eq!(lfm.quant.as_deref(), Some("Q4_K_M"));
        assert!(!lfm.flags.is_empty());
        assert!(lfm.engine_version.contains("llama.cpp"));

        let by_profile = resolve_model(&root(), "linux_fast").unwrap();
        assert_eq!(by_profile.id, "lfm3_vl_2b");
        assert!(resolve_model(&root(), "not-a-model").is_none());
    }

    #[test]
    fn eval_meta_is_complete_and_prompt_version_stable() {
        let meta = eval_meta(
            &root(),
            "pointing",
            "A-VISION-POINTING",
            MetaOptions {
                model: Some("lfm3-vl-2b".into()),
                quant: Some("Q8_0".into()),
                ..MetaOptions::default()
            },
        );
        assert_eq!(meta.command, "pointing");
        assert_eq!(meta.acceptance_id, "A-VISION-POINTING");
        assert!(!meta.date.is_empty());
        assert!(!meta.machine.is_empty());
        assert!(!meta.session.is_empty());
        assert_eq!(meta.sky_eval_version, SKY_EVAL_VERSION);
        assert!(!meta.commit.is_empty());
        assert!(meta.prompt_version.starts_with("fnv1a64:"));
        assert_eq!(meta.prompt_version, prompt_version());
        assert_eq!(meta.model.as_deref(), Some("lfm3-vl-2b"));
        assert_eq!(meta.model_file.as_deref(), Some("LFM3-VL-2B-Q4_K_M.gguf"));
        // Explicit override wins over manifest-derived quant.
        assert_eq!(meta.quant.as_deref(), Some("Q8_0"));
        assert!(meta.flags.as_ref().is_some_and(|f| !f.is_empty()));
        assert!(meta.engine_version.is_some());

        let plain = eval_meta(&root(), "commands", "A-FAST-CMD", MetaOptions::default());
        assert_eq!(plain.model, None);
        assert_eq!(plain.flags, None);
        assert!(!plain.prompt_version.is_empty());
    }
}
