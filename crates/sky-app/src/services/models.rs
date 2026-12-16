//! Thin adapter for model file status and background download/load/stop.
//!
//! Expected sky-model integration: wire `download()` to
//! `sky_model::download_file` / manifest verification and `load_profile()` to
//! `sky_model::LlamaServer` / `ModelService`. Until then status is derived from
//! local cache files and operations fail honestly instead of faking success.

use sky_core::{ModelFile, ModelSpec, ModelsConfig, Profile};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelUiStatus {
    NotDownloaded { present: usize, total: usize },
    Downloading,
    Ready,
}

impl ModelUiStatus {
    pub fn label(&self) -> String {
        match self {
            ModelUiStatus::NotDownloaded { present, total } => {
                if *present == 0 {
                    "Not downloaded".into()
                } else {
                    format!("Incomplete ({present}/{total} files)")
                }
            }
            ModelUiStatus::Downloading => "Downloading…".into(),
            ModelUiStatus::Ready => "Ready on disk".into(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, ModelUiStatus::Ready)
    }
}

pub trait ModelBackend: Send + Sync {
    /// True only when download/load/stop are actually wired. Until S2 these
    /// operations are honestly unavailable rather than fake successes.
    fn operations_available(&self) -> bool {
        false
    }
    fn model_status(&self, model_id: &str, spec: &ModelSpec) -> ModelUiStatus;
    fn download(&self, model_id: &str, spec: &ModelSpec) -> Result<String, String>;
    fn load_profile(&self, profile_id: &str) -> Result<String, String>;
    fn stop(&self) -> Result<String, String>;
}

#[derive(Default)]
pub struct LocalModelBackend {
    cache_root: Option<PathBuf>,
}

impl LocalModelBackend {
    pub fn from_env() -> Self {
        let root = std::env::var_os("SKY_MODEL_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_CACHE_HOME")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
                    .map(|base| base.join("sky").join("models"))
            });
        Self { cache_root: root }
    }

    #[allow(dead_code)]
    pub fn with_cache_root(root: impl Into<PathBuf>) -> Self {
        Self {
            cache_root: Some(root.into()),
        }
    }

    fn model_file_present(&self, model_id: &str, file: &ModelFile) -> bool {
        let Some(root) = &self.cache_root else {
            return false;
        };
        let candidates = [
            root.join(model_id).join(&file.name),
            root.join(&file.name),
            root.join(model_id).join(&file.name).with_extension("part"),
        ];
        candidates.first().map(|p| p.is_file()).unwrap_or(false)
            || candidates.get(1).map(|p| p.is_file()).unwrap_or(false)
    }

    fn all_present(&self, model_id: &str, spec: &ModelSpec) -> (usize, usize) {
        let total = spec.files.len();
        let present = spec
            .files
            .iter()
            .filter(|f| self.model_file_present(model_id, f))
            .count();
        (present, total)
    }
}

impl ModelBackend for LocalModelBackend {
    fn model_status(&self, model_id: &str, spec: &ModelSpec) -> ModelUiStatus {
        if spec.files.is_empty() {
            return ModelUiStatus::NotDownloaded {
                present: 0,
                total: 0,
            };
        }
        let (present, total) = self.all_present(model_id, spec);
        if total > 0 && present == total {
            ModelUiStatus::Ready
        } else {
            ModelUiStatus::NotDownloaded { present, total }
        }
    }

    fn operations_available(&self) -> bool {
        false
    }

    fn download(&self, model_id: &str, spec: &ModelSpec) -> Result<String, String> {
        let repo = if spec.hf_repo.is_empty() {
            spec.files
                .first()
                .and_then(|f| f.repo.clone())
                .unwrap_or_default()
        } else {
            spec.hf_repo.clone()
        };
        let total_mib: f64 = spec.files.iter().map(|f| f.size_mib).sum();
        Err(format!(
            "Model download is not available in this build yet: {model_id} ({:.0} MiB from {}) is not wired",
            total_mib,
            if repo.is_empty() { "Hugging Face" } else { repo.as_str() }
        ))
    }

    fn load_profile(&self, profile_id: &str) -> Result<String, String> {
        Err(format!(
            "Starting the local model server is not available in this build yet: {profile_id} is not wired"
        ))
    }

    fn stop(&self) -> Result<String, String> {
        Err("Model server stop is not available in this build yet: no server is managed".into())
    }
}

/// Build initial status map for all models mentioned by any profile.
pub fn initial_status_map(
    config: &ModelsConfig,
    backend: &dyn ModelBackend,
) -> std::collections::BTreeMap<String, ModelUiStatus> {
    config
        .models
        .iter()
        .map(|(id, spec)| (id.clone(), backend.model_status(id, spec)))
        .collect()
}

pub fn profile_has_all_models(
    config: &ModelsConfig,
    profile: &Profile,
    status: &std::collections::BTreeMap<String, ModelUiStatus>,
) -> bool {
    let ids = config.profile_model_ids(profile);
    !ids.is_empty()
        && ids
            .iter()
            .all(|id| status.get(id).map(|s| s.is_ready()).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_files_report_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalModelBackend::with_cache_root(dir.path());
        let cfg = ModelsConfig::embedded().unwrap();
        let spec = &cfg.models["lfm3_vl_2b"];
        let status = backend.model_status("lfm3_vl_2b", spec);
        assert!(matches!(
            status,
            ModelUiStatus::NotDownloaded { present: 0, .. }
        ));
        assert!(!status.is_ready());
        assert!(!backend.operations_available());
        let err = backend.download("lfm3_vl_2b", spec).unwrap_err();
        assert!(err.contains("not wired"));
        assert!(err.contains("not available"));
        assert!(backend
            .load_profile("linux_fast")
            .unwrap_err()
            .contains("not available"));
        assert!(backend.stop().unwrap_err().contains("not available"));
    }

    #[test]
    fn present_files_report_ready() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ModelsConfig::embedded().unwrap();
        let spec = &cfg.models["lfm3_vl_2b"];
        let model_dir = dir.path().join("lfm3_vl_2b");
        std::fs::create_dir_all(&model_dir).unwrap();
        for file in &spec.files {
            std::fs::write(model_dir.join(&file.name), b"stub").unwrap();
        }
        let backend = LocalModelBackend::with_cache_root(dir.path());
        let status = backend.model_status("lfm3_vl_2b", spec);
        assert_eq!(status, ModelUiStatus::Ready);
        assert!(status.is_ready());
        let map = initial_status_map(&cfg, &backend);
        assert!(profile_has_all_models(
            &cfg,
            &cfg.profiles["linux_fast"],
            &map
        ));
        assert!(!profile_has_all_models(
            &cfg,
            &cfg.profiles["linux_bilingual"],
            &map
        ));
    }
}
