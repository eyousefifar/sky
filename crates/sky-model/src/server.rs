//! Supervised local llama.cpp `llama-server` sidecar management.
//!
//! One active model process at a time. Loopback only, logs to file, health
//! checked before ready, killed and reaped on stop/swap/Drop (no orphans).

use crate::http::{free_loopback_port, http_get};
use sky_core::{ModelsConfig, SkyError};
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct LlamaServerConfig {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub port: u16,
    pub log_path: PathBuf,
    pub ready_timeout: Duration,
}

impl LlamaServerConfig {
    pub fn new(
        binary: impl Into<PathBuf>,
        model_path: impl Into<PathBuf>,
        port: u16,
        log_path: impl Into<PathBuf>,
    ) -> Self {
        let model = model_path.into();
        Self {
            binary: binary.into(),
            args: vec![
                "-m".into(),
                model.to_string_lossy().into_owned(),
                "--port".into(),
                port.to_string(),
            ],
            port,
            log_path: log_path.into(),
            ready_timeout: Duration::from_secs(120),
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    pub fn ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }
}

pub struct LlamaServer {
    port: u16,
    pid: u32,
    log_path: PathBuf,
    child: Option<Child>,
}

impl LlamaServer {
    pub fn start(config: LlamaServerConfig) -> Result<Self, SkyError> {
        if let Some(parent) = config.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&config.log_path)
            .map_err(|e| {
                SkyError::Backend(format!("open log {}: {e}", config.log_path.display()))
            })?;
        let stderr = log
            .try_clone()
            .map_err(|e| SkyError::Backend(format!("clone log handle: {e}")))?;
        let mut child = Command::new(&config.binary)
            .args(&config.args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr))
            .spawn()
            .map_err(|e| SkyError::Backend(format!("spawn {}: {e}", config.binary.display())))?;
        let pid = child.id();
        let deadline = Instant::now() + config.ready_timeout;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                let tail = log_tail(&config.log_path);
                return Err(SkyError::Backend(format!(
                    "llama-server exited early ({status}): {tail}"
                )));
            }
            if Self::health_port(config.port) {
                return Ok(Self {
                    port: config.port,
                    pid,
                    log_path: config.log_path,
                    child: Some(child),
                });
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let tail = log_tail(&config.log_path);
                return Err(SkyError::Backend(format!(
                    "llama-server not ready on port {} after {}s: {tail}",
                    config.port,
                    config.ready_timeout.as_secs()
                )));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn health_port(port: u16) -> bool {
        http_get("127.0.0.1", port, "/health", Duration::from_millis(400))
            .map(|r| r.status == 200)
            .unwrap_or(false)
    }

    pub fn health(&self) -> bool {
        Self::health_port(self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn log_tail(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let len = bytes.len();
    let start = len.saturating_sub(2000);
    let mut start = start;
    while start < len && !path.is_dir() && !is_char_boundary(&bytes, start) {
        start += 1;
    }
    String::from_utf8_lossy(&bytes[start..]).trim().to_string()
}

fn is_char_boundary(bytes: &[u8], idx: usize) -> bool {
    idx >= bytes.len() || (bytes[idx] & 0xC0) != 0x80
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelState {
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

pub struct LoadedModel {
    pub model_id: String,
    pub server: LlamaServer,
    pub pid: u32,
    pub loaded_at: Instant,
}

/// Build the full llama-server argv from `models.toml` + profile flags.
pub fn server_args(
    cfg: &ModelsConfig,
    model_id: &str,
    model_dir: &Path,
    port: u16,
) -> Result<Vec<String>, SkyError> {
    let spec = cfg
        .models
        .get(model_id)
        .ok_or_else(|| SkyError::Config(format!("unknown model '{model_id}'")))?;
    let model_file = spec
        .model_file()
        .ok_or_else(|| SkyError::Config(format!("model '{model_id}' lists no files")))?;
    let model_path = model_dir.join(model_id).join(&model_file.name);
    if !model_path.is_file() {
        return Err(SkyError::Backend(format!(
            "model file missing: {} (download it first: sky --download {model_id})",
            model_path.display()
        )));
    }
    let mut args = cfg.serving.default_flags.clone();
    let mut mmproj_path = None;
    if matches!(
        spec.role,
        sky_core::ModelRole::Vision | sky_core::ModelRole::Omni
    ) {
        let mm = spec.mmproj_file().ok_or_else(|| {
            SkyError::Config(format!("vision model '{model_id}' has no mmproj file"))
        })?;
        let p = model_dir.join(model_id).join(&mm.name);
        if !p.is_file() {
            return Err(SkyError::Backend(format!(
                "mmproj file missing: {} (download it first: sky --download {model_id})",
                p.display()
            )));
        }
        mmproj_path = Some(p);
    }
    // Avoid duplicate --port/--host in default flags; append our loopback port.
    if !args.iter().any(|a| a == "--host") {
        args.push("--host".into());
        args.push("127.0.0.1".into());
    }
    args.push("-m".into());
    args.push(model_path.to_string_lossy().into_owned());
    if let Some(p) = mmproj_path {
        args.push("--mmproj".into());
        args.push(p.to_string_lossy().into_owned());
    }
    args.push("--port".into());
    args.push(port.to_string());
    Ok(args)
}

/// Is the model (and its mmproj, if any) present under `<model_dir>/<id>/`?
pub fn model_installed(cfg: &ModelsConfig, model_id: &str, model_dir: &Path) -> bool {
    let Some(spec) = cfg.models.get(model_id) else {
        return false;
    };
    let files_ok = spec
        .files
        .iter()
        .all(|f| model_dir.join(model_id).join(&f.name).is_file());
    files_ok && !spec.files.is_empty()
}

pub fn find_llama_server() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SKY_LLAMA_SERVER") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let p = Path::new(&home).join(".local/bin/llama-server");
        if p.is_file() {
            return Some(p);
        }
    }
    for p in ["/usr/local/bin/llama-server", "/usr/bin/llama-server"] {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("llama-server");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub struct ModelService {
    binary: PathBuf,
    model_dir: PathBuf,
    fixed_port: Option<u16>,
    ready_timeout: Duration,
    current: Option<LoadedModel>,
    state: ModelState,
}

impl ModelService {
    pub fn new(binary: impl Into<PathBuf>, model_dir: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            model_dir: model_dir.into(),
            fixed_port: None,
            ready_timeout: Duration::from_secs(120),
            current: None,
            state: ModelState::Unloaded,
        }
    }

    pub fn with_fixed_port(mut self, port: u16) -> Self {
        self.fixed_port = Some(port);
        self
    }

    pub fn with_ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }

    pub fn model_dir(&self) -> &Path {
        &self.model_dir
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    pub fn state(&self) -> &ModelState {
        &self.state
    }

    pub fn current_model(&self) -> Option<&str> {
        self.current.as_ref().map(|m| m.model_id.as_str())
    }

    pub fn current_pid(&self) -> Option<u32> {
        self.current.as_ref().map(|m| m.pid)
    }

    pub fn url(&self) -> Option<String> {
        self.current.as_ref().map(|m| m.server.url())
    }

    pub fn load(&mut self, cfg: &ModelsConfig, model_id: &str) -> Result<(), SkyError> {
        if let Some(current) = self.current.as_mut() {
            if current.model_id == model_id && current.server.is_running() {
                return Ok(());
            }
        }
        self.unload();
        self.state = ModelState::Loading(model_id.to_string());
        let result = self.load_inner(cfg, model_id);
        if let Err(e) = &result {
            self.state = ModelState::Error(e.to_string());
        }
        result
    }

    fn load_inner(&mut self, cfg: &ModelsConfig, model_id: &str) -> Result<(), SkyError> {
        let port = match self.fixed_port {
            Some(p) => p,
            None => free_loopback_port()?,
        };
        let args = server_args(cfg, model_id, &self.model_dir, port)?;
        let log_path = self.model_dir.join("logs").join(format!("{model_id}.log"));
        let config = LlamaServerConfig {
            binary: self.binary.clone(),
            args,
            port,
            log_path,
            ready_timeout: self.ready_timeout,
        };
        let server = LlamaServer::start(config)?;
        let pid = server.pid();
        let url = server.url();
        self.current = Some(LoadedModel {
            model_id: model_id.to_string(),
            server,
            pid,
            loaded_at: Instant::now(),
        });
        self.state = ModelState::Ready {
            model_id: model_id.to_string(),
            port,
            url,
            pid,
        };
        Ok(())
    }

    pub fn unload(&mut self) {
        if let Some(mut loaded) = self.current.take() {
            loaded.server.stop();
        }
        self.state = ModelState::Unloaded;
    }
}

impl Drop for ModelService {
    fn drop(&mut self) {
        self.unload();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct HealthServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl HealthServer {
        fn start(status: u16) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop2 = stop.clone();
            let handle = std::thread::spawn(move || {
                while !stop2.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut s, _)) => {
                            use std::io::{Read, Write};
                            let mut buf = [0u8; 512];
                            let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                            let _ = s.read(&mut buf);
                            let body = if status == 200 {
                                "{\"status\":\"ok\"}"
                            } else {
                                "loading"
                            };
                            let resp = format!(
                                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = s.write_all(resp.as_bytes());
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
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

    fn fake_binary(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-llama.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn create_model_files(cfg: &ModelsConfig, dir: &Path, model_id: &str) {
        let model_dir = dir.join(model_id);
        std::fs::create_dir_all(&model_dir).unwrap();
        for f in &cfg.models[model_id].files {
            std::fs::write(model_dir.join(&f.name), b"weights").unwrap();
        }
    }

    #[test]
    fn server_args_include_model_mmproj_port_and_flags() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        create_model_files(&cfg, dir.path(), "lfm3_vl_2b");
        let args = server_args(&cfg, "lfm3_vl_2b", dir.path(), 8123).unwrap();
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-m" && w[1].contains("LFM3-VL-2B-Q4_K_M.gguf")));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--mmproj" && w[1].contains("mmproj-LFM3-VL-2B-Q8_0.gguf")));
        assert!(args.windows(2).any(|w| w[0] == "--port" && w[1] == "8123"));
        assert!(args.iter().any(|a| a == "--jinja"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--host" && w[1] == "127.0.0.1"));
        assert!(model_installed(&cfg, "lfm3_vl_2b", dir.path()));
        assert!(server_args(&cfg, "missing", dir.path(), 1).is_err());
    }

    #[test]
    fn missing_model_file_is_clear_error() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let err = server_args(&cfg, "lfm3_vl_2b", dir.path(), 8123).unwrap_err();
        assert!(err.to_string().contains("missing"));
        assert!(!model_installed(&cfg, "lfm3_vl_2b", dir.path()));
        // Missing mmproj only.
        create_model_files(&cfg, dir.path(), "lfm3_vl_2b");
        let mm = cfg.models["lfm3_vl_2b"].mmproj_file().unwrap();
        std::fs::remove_file(dir.path().join("lfm3_vl_2b").join(&mm.name)).unwrap();
        let err = server_args(&cfg, "lfm3_vl_2b", dir.path(), 8123).unwrap_err();
        assert!(err.to_string().contains("mmproj"));
    }

    #[test]
    fn starts_waits_healthy_and_stops_without_orphan() {
        let dir = tempfile::tempdir().unwrap();
        let server = HealthServer::start(200);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let config = LlamaServerConfig::new(
            &binary,
            "/tmp/fake.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2));
        let mut srv = LlamaServer::start(config).unwrap();
        let pid = srv.pid();
        assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert!(srv.health());
        assert!(srv.is_running());
        assert_eq!(srv.url(), format!("http://127.0.0.1:{}/v1", server.port));
        srv.stop();
        assert!(!srv.is_running());
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }

    #[test]
    fn drop_kills_child() {
        let dir = tempfile::tempdir().unwrap();
        let server = HealthServer::start(200);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let config = LlamaServerConfig::new(
            &binary,
            "/tmp/fake.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2));
        let pid;
        {
            let srv = LlamaServer::start(config).unwrap();
            pid = srv.pid();
            assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
        }
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }

    #[test]
    fn early_exit_reports_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_binary(dir.path(), "echo boom >&2; exit 7");
        let config = LlamaServerConfig::new(&binary, "/tmp/x.gguf", 1, dir.path().join("log.txt"))
            .ready_timeout(Duration::from_secs(2));
        let err = LlamaServer::start(config).err().unwrap();
        let msg = err.to_string();
        assert!(msg.contains("exited early"), "{msg}");
        assert!(msg.contains("boom"), "{msg}");
    }

    #[test]
    fn never_ready_times_out_and_kills_child() {
        let dir = tempfile::tempdir().unwrap();
        let port = free_loopback_port().unwrap();
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let config =
            LlamaServerConfig::new(&binary, "/tmp/x.gguf", port, dir.path().join("log.txt"))
                .ready_timeout(Duration::from_millis(250));
        let started = Instant::now();
        let err = LlamaServer::start(config).err().unwrap();
        assert!(err.to_string().contains("not ready"));
        assert!(started.elapsed() < Duration::from_secs(3));
        // No lingering sleep from this test: config's child was killed/wait'd.
        assert!(!LlamaServer::health_port(port));
    }

    #[test]
    fn missing_binary_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let config = LlamaServerConfig::new(
            "/definitely/no/llama-server",
            "/tmp/x.gguf",
            1,
            dir.path().join("log"),
        );
        assert!(LlamaServer::start(config).is_err());
    }

    #[test]
    fn model_service_load_swap_unload_no_orphans() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        create_model_files(&cfg, dir.path(), "lfm3_vl_2b");
        create_model_files(&cfg, dir.path(), "qwen3_5_4b");
        let health = HealthServer::start(200);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let mut svc = ModelService::new(&binary, dir.path())
            .with_fixed_port(health.port)
            .with_ready_timeout(Duration::from_secs(2));
        assert_eq!(svc.state(), &ModelState::Unloaded);
        svc.load(&cfg, "lfm3_vl_2b").unwrap();
        let pid1 = svc.current_pid().unwrap();
        assert!(matches!(svc.state(), ModelState::Ready { .. }));
        assert_eq!(
            svc.url().unwrap(),
            format!("http://127.0.0.1:{}/v1", health.port)
        );
        assert!(Path::new(&format!("/proc/{pid1}")).exists());
        // Loading same model again keeps the process.
        svc.load(&cfg, "lfm3_vl_2b").unwrap();
        assert_eq!(svc.current_pid().unwrap(), pid1);
        // Swap: old process must be gone before/after new one starts.
        svc.load(&cfg, "qwen3_5_4b").unwrap();
        let pid2 = svc.current_pid().unwrap();
        assert_ne!(pid1, pid2);
        assert!(
            !Path::new(&format!("/proc/{pid1}")).exists(),
            "old server orphaned"
        );
        assert!(Path::new(&format!("/proc/{pid2}")).exists());
        assert_eq!(svc.current_model(), Some("qwen3_5_4b"));
        svc.unload();
        assert!(!Path::new(&format!("/proc/{pid2}")).exists());
        assert_eq!(svc.state(), &ModelState::Unloaded);
        // Load with missing files -> Error state, no process left.
        assert!(svc.load(&cfg, "qwen3_vl_2b").is_err());
        assert!(matches!(svc.state(), ModelState::Error(_)));
        assert!(svc.current_pid().is_none());
    }

    #[test]
    fn model_state_and_install_check() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(!model_installed(&cfg, "lfm3_vl_2b", dir.path()));
        assert!(!model_installed(&cfg, "nonexistent", dir.path()));
        create_model_files(&cfg, dir.path(), "qwen3_5_4b");
        assert!(model_installed(&cfg, "qwen3_5_4b", dir.path()));
        let _ = find_llama_server();
    }
}
