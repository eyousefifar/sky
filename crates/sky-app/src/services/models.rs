//! Model status, download, and supervised local llama-server lifecycle.
//!
//! Real `sky-model` wiring: downloads go through the strict manifest with exact
//! byte size + sha256 verification; load resolves one concrete model id from
//! the selected profile and starts a single `ModelService`/`LlamaServer` using
//! `find_llama_server()` (`SKY_LLAMA_SERVER` override supported); stop unloads
//! and reaps the child. The loaded loopback endpoint is published through a
//! shared `ModelSlot` so the production turn pipeline uses the current URL
//! dynamically instead of relying only on a startup `SKY_MODEL_PORT`.
//!
//! Tests use temp dirs, tiny synthetic configs, and a fake `llama-server`
//! script backed by a mock `/health` endpoint; no real GPU model is started.

use sky_core::{ModelFile, ModelSpec, ModelsConfig, Profile};
use sky_model::{find_llama_server, manifest_for, ModelService, ModelState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// Loopback endpoint of a running model server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEndpoint {
    pub model_id: String,
    pub url: String,
    pub port: u16,
}

/// Observable server lifecycle for UI status and tests.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModelServerStatus {
    #[default]
    Unloaded,
    Loading(String),
    Ready {
        model_id: String,
        port: u16,
        url: String,
        pid: u32,
    },
    Error(String),
}

impl ModelServerStatus {
    pub fn label(&self) -> String {
        match self {
            ModelServerStatus::Unloaded => "Not loaded".into(),
            ModelServerStatus::Loading(model) => format!("Starting {model}…"),
            ModelServerStatus::Ready { model_id, port, .. } => {
                format!("Running {model_id} (port {port})")
            }
            ModelServerStatus::Error(err) => format!("Model error: {err}"),
        }
    }

    pub fn loaded_endpoint(&self) -> Option<ModelEndpoint> {
        match self {
            ModelServerStatus::Ready {
                model_id,
                port,
                url,
                ..
            } => Some(ModelEndpoint {
                model_id: model_id.clone(),
                url: url.clone(),
                port: *port,
            }),
            _ => None,
        }
    }
}

#[derive(Default)]
struct SlotState {
    loaded: Option<ModelEndpoint>,
    fallback: Option<ModelEndpoint>,
    status: ModelServerStatus,
}

/// Shared runtime slot read by the agent model adapter on every turn and
/// updated by the model backend on load/stop/profile selection.
#[derive(Clone, Default)]
pub struct ModelSlot {
    inner: Arc<Mutex<SlotState>>,
}

impl ModelSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_loaded(&self, endpoint: ModelEndpoint) {
        if let Ok(mut st) = self.inner.lock() {
            st.loaded = Some(endpoint);
        }
    }

    pub fn clear_loaded(&self) {
        if let Ok(mut st) = self.inner.lock() {
            st.loaded = None;
        }
    }

    pub fn set_fallback(&self, endpoint: Option<ModelEndpoint>) {
        if let Ok(mut st) = self.inner.lock() {
            st.fallback = endpoint;
        }
    }

    pub fn loaded_endpoint(&self) -> Option<ModelEndpoint> {
        self.inner.lock().ok().and_then(|st| st.loaded.clone())
    }

    /// Currently usable endpoint: a loaded model takes precedence over the
    /// explicit `SKY_MODEL_PORT` fallback.
    pub fn endpoint(&self) -> Option<ModelEndpoint> {
        self.inner
            .lock()
            .ok()
            .and_then(|st| st.loaded.clone().or_else(|| st.fallback.clone()))
    }

    pub fn set_status(&self, status: ModelServerStatus) {
        if let Ok(mut st) = self.inner.lock() {
            st.status = status;
        }
    }

    pub fn status(&self) -> ModelServerStatus {
        self.inner
            .lock()
            .map(|st| st.status.clone())
            .unwrap_or_default()
    }
}

pub trait ModelBackend: Send + Sync {
    /// True when download/load/stop are wired for this backend.
    fn operations_available(&self) -> bool {
        true
    }
    fn model_status(&self, model_id: &str, spec: &ModelSpec) -> ModelUiStatus;
    fn download(
        &self,
        model_id: &str,
        cfg: &ModelsConfig,
        progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> Result<String, String>;
    fn load_profile(&self, profile_id: &str, cfg: &ModelsConfig) -> Result<String, String>;
    fn stop(&self) -> Result<String, String>;
    /// Update profile selection (fallback endpoint/model id). Default no-op.
    fn select_profile(&self, _profile_id: &str, _cfg: &ModelsConfig) {}
    /// Currently usable endpoint (loaded model or explicit fallback).
    fn endpoint(&self) -> Option<ModelEndpoint> {
        None
    }
    /// Loaded server lifecycle status.
    fn server_status(&self) -> ModelServerStatus {
        ModelServerStatus::Unloaded
    }
}

pub struct LocalModelBackend {
    cache_root: PathBuf,
    env_port: Option<u16>,
    llama_server: Option<PathBuf>,
    fixed_port: Option<u16>,
    ready_timeout: Duration,
    stop_timeout: Duration,
    vram_probe_none: bool,
    service: Mutex<Option<ModelService>>,
    slot: ModelSlot,
}

impl Default for LocalModelBackend {
    fn default() -> Self {
        Self::from_env()
    }
}

impl LocalModelBackend {
    pub fn from_env() -> Self {
        let env_port = std::env::var("SKY_MODEL_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|p| *p != 0);
        Self {
            cache_root: sky_model::cache_dir(),
            env_port,
            llama_server: None,
            fixed_port: None,
            ready_timeout: Duration::from_secs(120),
            stop_timeout: Duration::from_secs(5),
            vram_probe_none: false,
            service: Mutex::new(None),
            slot: ModelSlot::new(),
        }
    }

    /// Deterministic constructor for tests: explicit cache root, no env
    /// port fallback or machine-specific binary discovery unless configured.
    #[allow(dead_code)]
    pub fn with_cache_root(root: impl Into<PathBuf>) -> Self {
        Self {
            cache_root: root.into(),
            env_port: None,
            llama_server: None,
            fixed_port: None,
            ready_timeout: Duration::from_secs(120),
            stop_timeout: Duration::from_secs(5),
            vram_probe_none: false,
            service: Mutex::new(None),
            slot: ModelSlot::new(),
        }
    }

    #[doc(hidden)]
    pub fn with_llama_server(mut self, binary: impl Into<PathBuf>) -> Self {
        self.llama_server = Some(binary.into());
        self
    }

    #[doc(hidden)]
    pub fn with_fixed_port(mut self, port: u16) -> Self {
        self.fixed_port = Some(port);
        self
    }

    #[doc(hidden)]
    pub fn with_ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }

    #[doc(hidden)]
    pub fn with_stop_timeout(mut self, timeout: Duration) -> Self {
        self.stop_timeout = timeout;
        self
    }

    #[doc(hidden)]
    pub fn without_vram_probe(mut self) -> Self {
        self.vram_probe_none = true;
        self
    }

    pub fn slot(&self) -> ModelSlot {
        self.slot.clone()
    }

    pub fn cache_root(&self) -> &Path {
        &self.cache_root
    }

    fn model_file_ready(&self, model_id: &str, file: &ModelFile) -> bool {
        let path = self.cache_root.join(model_id).join(&file.name);
        let Ok(meta) = std::fs::metadata(&path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        if file.size_bytes == 0 {
            true
        } else {
            meta.len() == file.size_bytes
        }
    }

    fn all_present(&self, model_id: &str, spec: &ModelSpec) -> (usize, usize) {
        let total = spec.files.len();
        let present = spec
            .files
            .iter()
            .filter(|f| self.model_file_ready(model_id, f))
            .count();
        (present, total)
    }

    fn resolve_profile_model(
        &self,
        cfg: &ModelsConfig,
        profile_id: &str,
    ) -> Result<String, String> {
        let profile: &Profile = cfg
            .profiles
            .get(profile_id)
            .ok_or_else(|| format!("unknown profile '{profile_id}'"))?;
        let ids = cfg.profile_model_ids(profile);
        match ids.len() {
            0 => Err(format!("profile '{profile_id}' names no known model id")),
            1 => Ok(ids[0].clone()),
            n => Err(format!(
                "profile '{profile_id}' resolves to {n} model ids; v1 requires exactly one"
            )),
        }
    }
}

impl ModelBackend for LocalModelBackend {
    fn operations_available(&self) -> bool {
        true
    }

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

    fn download(
        &self,
        model_id: &str,
        cfg: &ModelsConfig,
        progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> Result<String, String> {
        let manifest = manifest_for(cfg, model_id)
            .map_err(|e| format!("cannot download '{model_id}': {e}"))?;
        let total_mib: f64 = manifest
            .files
            .iter()
            .map(|f| f.size_bytes as f64 / (1024.0 * 1024.0))
            .sum();
        let paths = sky_model::download_model(cfg, model_id, &self.cache_root, progress)
            .map_err(|e| format!("download '{model_id}' failed: {e}"))?;
        Ok(format!(
            "Downloaded {model_id}: {} verified file(s), {:.0} MiB in {}",
            paths.len(),
            total_mib,
            self.cache_root.display()
        ))
    }

    fn load_profile(&self, profile_id: &str, cfg: &ModelsConfig) -> Result<String, String> {
        let model_id = self.resolve_profile_model(cfg, profile_id)?;
        let spec = cfg
            .models
            .get(&model_id)
            .ok_or_else(|| format!("model '{model_id}' is not in the catalog"))?;
        let status = self.model_status(&model_id, spec);
        if !status.is_ready() {
            return Err(format!(
                "model '{model_id}' files are {}. Run `sky --download {model_id}` first",
                status.label().to_lowercase()
            ));
        }
        let binary = match self.llama_server.clone() {
            Some(path) => path,
            None => find_llama_server().ok_or_else(|| {
                "llama-server binary not found; install llama.cpp or set SKY_LLAMA_SERVER"
                    .to_string()
            })?,
        };
        if !binary.is_file() {
            return Err(format!(
                "llama-server binary not found: {}",
                binary.display()
            ));
        }
        let mut guard = self
            .service
            .lock()
            .map_err(|_| "model service lock poisoned".to_string())?;
        if guard.is_none() {
            let mut service = ModelService::new(&binary, &self.cache_root)
                .with_ready_timeout(self.ready_timeout)
                .with_stop_timeout(self.stop_timeout);
            if let Some(port) = self.fixed_port {
                service = service.with_fixed_port(port);
            }
            if self.vram_probe_none {
                service = service.with_vram_probe(|| None);
            }
            *guard = Some(service);
        }
        self.slot
            .set_status(ModelServerStatus::Loading(model_id.clone()));
        let result = guard
            .as_mut()
            .expect("service inserted above")
            .load(cfg, &model_id);
        match result {
            Ok(()) => {
                let state = guard
                    .as_ref()
                    .map(|s| s.state().clone())
                    .unwrap_or(ModelState::Unloaded);
                match state {
                    ModelState::Ready {
                        model_id,
                        port,
                        url,
                        pid,
                    } => {
                        let endpoint = ModelEndpoint {
                            model_id: model_id.clone(),
                            url: url.clone(),
                            port,
                        };
                        self.slot.set_loaded(endpoint);
                        self.slot.set_status(ModelServerStatus::Ready {
                            model_id: model_id.clone(),
                            port,
                            url: url.clone(),
                            pid,
                        });
                        Ok(format!("Model '{model_id}' ready at {url} (pid {pid})"))
                    }
                    other => {
                        let msg = format!("model service did not reach Ready ({other:?})");
                        self.slot.clear_loaded();
                        self.slot.set_status(ModelServerStatus::Error(msg.clone()));
                        Err(msg)
                    }
                }
            }
            Err(err) => {
                self.slot.clear_loaded();
                self.slot
                    .set_status(ModelServerStatus::Error(err.to_string()));
                Err(format!("failed to start model '{model_id}': {err}"))
            }
        }
    }

    fn stop(&self) -> Result<String, String> {
        let had_pid = match self.service.lock() {
            Ok(mut guard) => {
                let had = guard.as_mut().and_then(|svc| svc.current_pid()).is_some();
                if let Some(mut svc) = guard.take() {
                    svc.unload();
                }
                had
            }
            Err(_) => false,
        };
        self.slot.clear_loaded();
        self.slot.set_status(ModelServerStatus::Unloaded);
        if had_pid {
            Ok("Model server stopped".into())
        } else {
            Ok("No model server is running".into())
        }
    }

    fn select_profile(&self, profile_id: &str, cfg: &ModelsConfig) {
        let fallback = self.env_port.and_then(|port| {
            let model_id = self.resolve_profile_model(cfg, profile_id).ok()?;
            Some(ModelEndpoint {
                model_id,
                url: format!("http://127.0.0.1:{port}/v1"),
                port,
            })
        });
        self.slot.set_fallback(fallback);
    }

    fn endpoint(&self) -> Option<ModelEndpoint> {
        self.slot.endpoint()
    }

    fn server_status(&self) -> ModelServerStatus {
        self.slot.status()
    }
}

impl Drop for LocalModelBackend {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.service.lock() {
            if let Some(mut svc) = guard.take() {
                svc.unload();
            }
        }
        self.slot.clear_loaded();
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
    use sha2::{Digest, Sha256};
    use sky_core::parse_models_toml;

    fn tiny_cfg(size_bytes: u64, sha256: &str) -> ModelsConfig {
        parse_models_toml(&format!(
            r#"
schema = 1
[serving]
runtime = "test"
default_flags = ["--host", "127.0.0.1"]
[models.tiny]
title = "Tiny"
role = "text"
license = "MIT"
hf_repo = "example/tiny"
files = [{{ name = "tiny.gguf", size_mib = 1.0, size_bytes = {size_bytes}, role = "model", sha256 = "{sha256}" }}]
[profiles.linux_fast]
model = "tiny"
"#
        ))
        .unwrap()
    }

    fn sha_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn absent_or_wrong_size_files_report_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let data = b"tiny-model";
        let cfg = tiny_cfg(data.len() as u64, &sha_hex(data));
        let spec = &cfg.models["tiny"];
        let backend = LocalModelBackend::with_cache_root(dir.path());
        let status = backend.model_status("tiny", spec);
        assert!(matches!(
            status,
            ModelUiStatus::NotDownloaded {
                present: 0,
                total: 1
            }
        ));

        // Wrong byte size is not considered ready.
        let model_dir = dir.path().join("tiny");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(model_dir.join("tiny.gguf"), b"short").unwrap();
        let status = backend.model_status("tiny", spec);
        assert!(matches!(
            status,
            ModelUiStatus::NotDownloaded {
                present: 0,
                total: 1
            }
        ));

        std::fs::write(model_dir.join("tiny.gguf"), data).unwrap();
        let status = backend.model_status("tiny", spec);
        assert_eq!(status, ModelUiStatus::Ready);
        let map = initial_status_map(&cfg, &backend);
        assert!(profile_has_all_models(
            &cfg,
            &cfg.profiles["linux_fast"],
            &map
        ));
    }

    #[test]
    fn download_reuses_verified_existing_file_and_rejects_unknown_model() {
        let dir = tempfile::tempdir().unwrap();
        let data = b"tiny-model";
        let cfg = tiny_cfg(data.len() as u64, &sha_hex(data));
        let model_dir = dir.path().join("tiny");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(model_dir.join("tiny.gguf"), data).unwrap();
        let backend = LocalModelBackend::with_cache_root(dir.path());
        let mut progress_calls = 0usize;
        let msg = backend
            .download(
                "tiny",
                &cfg,
                Some(&mut |_, _| {
                    progress_calls += 1;
                }),
            )
            .unwrap();
        assert!(msg.contains("Downloaded tiny"));
        assert!(msg.contains("verified"));
        let _ = progress_calls; // reused file needs no network read
        let err = backend.download("missing", &cfg, None).unwrap_err();
        assert!(err.contains("unknown model"), "{err}");
    }

    #[test]
    fn load_profile_rejects_unknown_missing_files_and_missing_binary() {
        let dir = tempfile::tempdir().unwrap();
        let data = b"tiny-model";
        let cfg = tiny_cfg(data.len() as u64, &sha_hex(data));
        let backend = LocalModelBackend::with_cache_root(dir.path())
            .with_llama_server(dir.path().join("no-such-llama-server"));
        let err = backend.load_profile("missing", &cfg).unwrap_err();
        assert!(err.contains("unknown profile"), "{err}");
        let err = backend.load_profile("linux_fast", &cfg).unwrap_err();
        assert!(err.contains("download"), "{err}");
        assert!(err.contains("tiny"), "{err}");

        let model_dir = dir.path().join("tiny");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(model_dir.join("tiny.gguf"), data).unwrap();
        let err = backend.load_profile("linux_fast", &cfg).unwrap_err();
        assert!(err.contains("llama-server binary not found"), "{err}");
        assert!(matches!(
            backend.server_status(),
            ModelServerStatus::Unloaded
        ));
    }

    #[cfg(target_os = "linux")]
    mod fake_server {
        use super::*;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;
        use std::time::Instant;

        struct HealthServer {
            port: u16,
            stop: Arc<AtomicBool>,
            handle: Option<thread::JoinHandle<()>>,
        }

        impl HealthServer {
            fn start() -> Self {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                listener.set_nonblocking(true).unwrap();
                let stop = Arc::new(AtomicBool::new(false));
                let stop2 = stop.clone();
                let handle = thread::spawn(move || {
                    while !stop2.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                let mut buf = [0u8; 1024];
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                                let n = stream.read(&mut buf).unwrap_or(0);
                                let req = String::from_utf8_lossy(&buf[..n]);
                                let path = req
                                    .lines()
                                    .next()
                                    .and_then(|l| l.split_whitespace().nth(1))
                                    .unwrap_or("/");
                                let (status, body) = if path == "/health" {
                                    (200, "{\"status\":\"ok\"}")
                                } else {
                                    (404, "{}")
                                };
                                let resp = format!(
                                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                                let _ = stream.write_all(resp.as_bytes());
                            }
                            Err(_) => thread::sleep(Duration::from_millis(2)),
                        }
                    }
                });
                Self {
                    port,
                    stop,
                    handle: Some(handle),
                }
            }
        }

        impl Drop for HealthServer {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::SeqCst);
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
            }
        }

        fn fake_binary(dir: &Path) -> PathBuf {
            let path = dir.join("fake-llama.sh");
            std::fs::write(&path, "#!/bin/sh\nexec sleep 30\n").unwrap();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
            path
        }

        #[test]
        fn load_publishes_dynamic_endpoint_and_stop_reaps_child() {
            let dir = tempfile::tempdir().unwrap();
            let data = b"tiny-model";
            let cfg = tiny_cfg(data.len() as u64, &sha_hex(data));
            let model_dir = dir.path().join("tiny");
            std::fs::create_dir_all(&model_dir).unwrap();
            std::fs::write(model_dir.join("tiny.gguf"), data).unwrap();
            let health = HealthServer::start();
            let binary = fake_binary(dir.path());
            let backend = LocalModelBackend::with_cache_root(dir.path())
                .with_llama_server(&binary)
                .with_fixed_port(health.port)
                .with_ready_timeout(Duration::from_secs(2))
                .with_stop_timeout(Duration::from_millis(500))
                .without_vram_probe();
            assert!(backend.endpoint().is_none());
            backend.select_profile("linux_fast", &cfg);
            assert!(backend.endpoint().is_none());

            let msg = backend.load_profile("linux_fast", &cfg).unwrap();
            assert!(msg.contains("ready"), "{msg}");
            let endpoint = backend.endpoint().unwrap();
            assert_eq!(endpoint.model_id, "tiny");
            assert_eq!(endpoint.port, health.port);
            assert_eq!(endpoint.url, format!("http://127.0.0.1:{}/v1", health.port));
            let pid = match backend.server_status() {
                ModelServerStatus::Ready { pid, .. } => pid,
                other => panic!("expected ready, got {other:?}"),
            };
            assert!(Path::new(&format!("/proc/{pid}")).exists());
            assert!(backend.slot().endpoint().is_some());

            let stop_msg = backend.stop().unwrap();
            assert!(stop_msg.contains("stopped"), "{stop_msg}");
            let deadline = Instant::now() + Duration::from_secs(2);
            while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "fake llama-server child was not reaped"
            );
            assert!(backend.endpoint().is_none());
            assert_eq!(backend.server_status(), ModelServerStatus::Unloaded);
            let again = backend.stop().unwrap();
            assert!(again.contains("No model server"));
        }

        #[test]
        fn dropping_backend_reaps_loaded_child() {
            let dir = tempfile::tempdir().unwrap();
            let data = b"tiny-model";
            let cfg = tiny_cfg(data.len() as u64, &sha_hex(data));
            let model_dir = dir.path().join("tiny");
            std::fs::create_dir_all(&model_dir).unwrap();
            std::fs::write(model_dir.join("tiny.gguf"), data).unwrap();
            let health = HealthServer::start();
            let binary = fake_binary(dir.path());
            let pid;
            {
                let backend = LocalModelBackend::with_cache_root(dir.path())
                    .with_llama_server(&binary)
                    .with_fixed_port(health.port)
                    .with_ready_timeout(Duration::from_secs(2))
                    .with_stop_timeout(Duration::from_millis(500))
                    .without_vram_probe();
                backend.load_profile("linux_fast", &cfg).unwrap();
                pid = match backend.server_status() {
                    ModelServerStatus::Ready { pid, .. } => pid,
                    other => panic!("expected ready, got {other:?}"),
                };
                assert!(Path::new(&format!("/proc/{pid}")).exists());
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "drop did not reap fake llama-server child"
            );
        }

        #[test]
        fn env_port_profile_selection_sets_fallback_endpoint() {
            let cfg = tiny_cfg(10, &sha_hex(b"tiny-model"));
            let mut backend = LocalModelBackend::with_cache_root(std::env::temp_dir());
            backend.env_port = Some(8123);
            backend.select_profile("linux_fast", &cfg);
            let ep = backend.endpoint().unwrap();
            assert_eq!(ep.url, "http://127.0.0.1:8123/v1");
            assert_eq!(ep.model_id, "tiny");
            assert_eq!(ep.port, 8123);
        }
    }
}
