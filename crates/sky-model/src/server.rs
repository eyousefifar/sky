//! Supervised local llama.cpp `llama-server` sidecar management.
//!
//! One active model process at a time. Loopback only, logs to file, health
//! and optional model metadata checked before ready, SIGTERM then SIGKILL on
//! stop/swap/Drop, and old process/VRAM verified gone before a swap.

use crate::http::{free_loopback_port, http_get};
use sky_core::{ModelsConfig, SkyError};
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_VRAM_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_VRAM_POLL_INTERVAL: Duration = Duration::from_millis(50);
const DEFAULT_VRAM_TOLERANCE_MIB: u64 = 256;
const METADATA_TIMEOUT: Duration = Duration::from_millis(800);
const NVIDIA_SMI_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct LlamaServerConfig {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub port: u16,
    pub log_path: PathBuf,
    pub ready_timeout: Duration,
    pub stop_timeout: Duration,
    pub expected_model: Option<String>,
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
            stop_timeout: DEFAULT_STOP_TIMEOUT,
            expected_model: None,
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

    pub fn stop_timeout(mut self, timeout: Duration) -> Self {
        self.stop_timeout = timeout;
        self
    }

    pub fn expected_model(mut self, model: impl Into<String>) -> Self {
        self.expected_model = Some(model.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataVerification {
    Verified { model: String },
    Unavailable,
}

pub struct LlamaServer {
    port: u16,
    pid: u32,
    log_path: PathBuf,
    child: Option<Child>,
    stop_timeout: Duration,
    metadata: MetadataVerification,
}

impl LlamaServer {
    pub fn start(config: LlamaServerConfig) -> Result<Self, SkyError> {
        if let Some(parent) = config.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Retry transient ETXTBSY: another test/thread can briefly hold a
        // script open for writing across a concurrent fork/exec.
        let mut attempts = 0u32;
        let mut child = loop {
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
            match Command::new(&config.binary)
                .args(&config.args)
                .stdin(Stdio::null())
                .stdout(Stdio::from(log))
                .stderr(Stdio::from(stderr))
                .spawn()
            {
                Ok(child) => break child,
                Err(e) if e.raw_os_error() == Some(26) && attempts < 40 => {
                    attempts += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    return Err(SkyError::Backend(format!(
                        "spawn {}: {e}",
                        config.binary.display()
                    )))
                }
            }
        };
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
                let expected = expected_identifiers(&config);
                match verify_server_metadata(config.port, &expected) {
                    Ok(metadata) => {
                        return Ok(Self {
                            port: config.port,
                            pid,
                            log_path: config.log_path,
                            child: Some(child),
                            stop_timeout: config.stop_timeout,
                            metadata,
                        });
                    }
                    Err(message) => {
                        terminate_child(&mut child, config.stop_timeout);
                        let tail = log_tail(&config.log_path);
                        return Err(SkyError::Backend(format!("{message}; log tail: {tail}")));
                    }
                }
            }
            if Instant::now() >= deadline {
                terminate_child(&mut child, config.stop_timeout);
                let tail = log_tail(&config.log_path);
                return Err(SkyError::Backend(format!(
                    "llama-server not ready on port {} after {} ms: {tail}",
                    config.port,
                    config.ready_timeout.as_millis()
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

    pub fn metadata_status(&self) -> &MetadataVerification {
        &self.metadata
    }

    /// Graceful SIGTERM, then SIGKILL fallback if the process does not exit
    /// within the configured stop timeout. Always reaps the child.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            terminate_child(&mut child, self.stop_timeout);
        }
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn expected_identifiers(config: &LlamaServerConfig) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(expected) = &config.expected_model {
        push_identity_variants(&mut out, expected);
    }
    if let Some(model_path) = model_arg(&config.args) {
        push_identity_variants(&mut out, model_path);
    }
    out
}

fn model_arg(args: &[String]) -> Option<&str> {
    args.windows(2)
        .find(|pair| pair[0] == "-m" || pair[0] == "--model")
        .map(|pair| pair[1].as_str())
}

fn push_identity_variants(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    out.push(trimmed.to_string());
    let path = Path::new(trimmed);
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        if !name.is_empty() {
            out.push(name.to_string());
        }
    }
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        if !stem.is_empty() {
            out.push(stem.to_string());
        }
    }
    out.sort();
    out.dedup();
}

fn verify_server_metadata(port: u16, expected: &[String]) -> Result<MetadataVerification, String> {
    if expected.is_empty() {
        return Ok(MetadataVerification::Unavailable);
    }
    if let Ok(resp) = http_get("127.0.0.1", port, "/props", METADATA_TIMEOUT) {
        if resp.status == 200 {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&resp.body) {
                let reported = props_identities(&value);
                if !reported.is_empty() {
                    return match_metadata(expected, reported);
                }
            }
        }
    }
    if let Ok(resp) = http_get("127.0.0.1", port, "/v1/models", METADATA_TIMEOUT) {
        if resp.status == 200 {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&resp.body) {
                let reported = models_identities(&value);
                if !reported.is_empty() {
                    return match_metadata(expected, reported);
                }
            }
        }
    }
    Ok(MetadataVerification::Unavailable)
}

fn match_metadata(
    expected: &[String],
    reported: Vec<String>,
) -> Result<MetadataVerification, String> {
    for identity in &reported {
        if expected.iter().any(|want| identity_matches(identity, want)) {
            return Ok(MetadataVerification::Verified {
                model: identity.clone(),
            });
        }
    }
    Err(format!(
        "llama-server model metadata mismatch: expected one of {expected:?}, server reports {reported:?}"
    ))
}

fn props_identities(value: &serde_json::Value) -> Vec<String> {
    fn collect(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if matches!(
                        key.as_str(),
                        "model_path" | "model_alias" | "model" | "model_id"
                    ) {
                        if let Some(s) = child.as_str() {
                            if !s.trim().is_empty() {
                                out.push(s.trim().to_string());
                            }
                        }
                    }
                    collect(child, out);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    collect(value, &mut out);
    out
}

fn models_identities(value: &serde_json::Value) -> Vec<String> {
    value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn identity_matches(reported: &str, expected: &str) -> bool {
    let reported = reported.trim().to_ascii_lowercase();
    let expected = expected.trim().to_ascii_lowercase();
    if reported == expected {
        return true;
    }
    let reported_path = Path::new(&reported);
    let mut candidates = vec![reported.clone()];
    if let Some(name) = reported_path.file_name().and_then(|s| s.to_str()) {
        candidates.push(name.to_string());
    }
    if let Some(stem) = reported_path.file_stem().and_then(|s| s.to_str()) {
        candidates.push(stem.to_string());
    }
    candidates.iter().any(|candidate| candidate == &expected)
}

#[cfg(unix)]
fn send_sigterm(pid: u32) {
    for program in ["/bin/kill", "kill"] {
        let ok = Command::new(program)
            .arg("-TERM")
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return;
        }
    }
}

fn terminate_child(child: &mut Child, timeout: Duration) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(unix)]
    send_sigterm(child.id());
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(target_os = "linux"))]
fn process_alive(_pid: u32) -> bool {
    false
}

fn wait_process_gone(pid: u32, timeout: Duration) -> bool {
    if !process_alive(pid) {
        return true;
    }
    let deadline = Instant::now() + timeout;
    loop {
        if !process_alive(pid) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VramWaitOutcome {
    Skipped,
    Released {
        used_mib: u64,
        target_mib: u64,
    },
    TimedOut {
        last_mib: Option<u64>,
        target_mib: u64,
    },
}

type VramProbe = Box<dyn Fn() -> Option<u64> + Send>;

pub struct ModelService {
    binary: PathBuf,
    model_dir: PathBuf,
    fixed_port: Option<u16>,
    ready_timeout: Duration,
    stop_timeout: Duration,
    current: Option<LoadedModel>,
    state: ModelState,
    vram_probe: Option<VramProbe>,
    vram_wait_timeout: Duration,
    vram_poll_interval: Duration,
    vram_tolerance_mib: u64,
    vram_baseline_mib: Option<u64>,
    last_vram_wait: Option<VramWaitOutcome>,
    auto_restart_used: bool,
}

impl ModelService {
    pub fn new(binary: impl Into<PathBuf>, model_dir: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            model_dir: model_dir.into(),
            fixed_port: None,
            ready_timeout: Duration::from_secs(120),
            stop_timeout: DEFAULT_STOP_TIMEOUT,
            current: None,
            state: ModelState::Unloaded,
            vram_probe: None,
            vram_wait_timeout: DEFAULT_VRAM_WAIT_TIMEOUT,
            vram_poll_interval: DEFAULT_VRAM_POLL_INTERVAL,
            vram_tolerance_mib: DEFAULT_VRAM_TOLERANCE_MIB,
            vram_baseline_mib: None,
            last_vram_wait: None,
            auto_restart_used: false,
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

    pub fn with_stop_timeout(mut self, timeout: Duration) -> Self {
        self.stop_timeout = timeout;
        self
    }

    pub fn with_vram_wait_timeout(mut self, timeout: Duration) -> Self {
        self.vram_wait_timeout = timeout;
        self
    }

    pub fn with_vram_poll_interval(mut self, interval: Duration) -> Self {
        self.vram_poll_interval = interval;
        self
    }

    pub fn with_vram_tolerance_mib(mut self, tolerance_mib: u64) -> Self {
        self.vram_tolerance_mib = tolerance_mib;
        self
    }

    /// Override the Linux `nvidia-smi` VRAM probe (tests / platform adapters).
    pub fn with_vram_probe(mut self, probe: impl Fn() -> Option<u64> + Send + 'static) -> Self {
        self.vram_probe = Some(Box::new(probe));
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

    pub fn metadata_status(&self) -> Option<&MetadataVerification> {
        self.current.as_ref().map(|m| m.server.metadata_status())
    }

    pub fn last_vram_wait(&self) -> Option<&VramWaitOutcome> {
        self.last_vram_wait.as_ref()
    }

    pub fn current_log_path(&self) -> Option<&Path> {
        self.current.as_ref().map(|m| m.server.log_path())
    }

    pub fn load(&mut self, cfg: &ModelsConfig, model_id: &str) -> Result<(), SkyError> {
        if let Some(current) = self.current.as_mut() {
            if current.model_id == model_id && current.server.is_running() {
                self.auto_restart_used = false;
                return Ok(());
            }
        }
        let had_current = self.current.is_some();
        let baseline = if had_current {
            self.vram_baseline_mib.or_else(|| self.query_vram_used())
        } else {
            self.query_vram_used()
        };
        let old_pid = self.current_pid();
        if let Some(mut loaded) = self.current.take() {
            loaded.server.stop();
        }
        if had_current {
            if let Some(pid) = old_pid {
                if !wait_process_gone(pid, Duration::from_millis(200)) {
                    let msg = format!("old model process {pid} still alive after stop");
                    self.state = ModelState::Error(msg.clone());
                    return Err(SkyError::Backend(msg));
                }
            }
            if let Err(e) = self.wait_for_vram_free(baseline) {
                self.state = ModelState::Error(e.to_string());
                return Err(e);
            }
        }
        self.vram_baseline_mib = baseline;
        self.auto_restart_used = false;
        self.state = ModelState::Loading(model_id.to_string());
        let result = self.load_inner(cfg, model_id);
        if let Err(e) = &result {
            self.state = ModelState::Error(e.to_string());
        }
        result
    }

    /// Poll the process state once. Marks `Error` when the active server died.
    pub fn check_running(&mut self) -> bool {
        let (model_id, alive) = match self.current.as_mut() {
            Some(current) => (current.model_id.clone(), current.server.is_running()),
            None => return false,
        };
        if !alive {
            self.state =
                ModelState::Error(format!("model '{model_id}' server exited unexpectedly"));
        }
        alive
    }

    /// Ensure the current model is alive and healthy. A crashed/unhealthy
    /// server is restarted on demand at most once per explicit `load()`; a
    /// second failure moves to a clear `Error` state until `load()` is called.
    pub fn ensure_running(&mut self, cfg: &ModelsConfig) -> Result<(), SkyError> {
        if let Some(current) = self.current.as_mut() {
            if current.server.is_running() && current.server.health() {
                return Ok(());
            }
        }
        let Some(mut loaded) = self.current.take() else {
            let msg = match &self.state {
                ModelState::Error(e) => e.clone(),
                ModelState::Loading(model) => {
                    format!("model '{model}' is still loading")
                }
                ModelState::Unloaded | ModelState::Ready { .. } => "no model is loaded".to_string(),
            };
            return Err(SkyError::Backend(msg));
        };
        let model_id = loaded.model_id.clone();
        let old_pid = loaded.pid;
        let alive_before_stop = loaded.server.is_running();
        loaded.server.stop();
        if !wait_process_gone(old_pid, Duration::from_millis(200)) {
            let msg = format!("model '{model_id}' old process {old_pid} still alive after stop");
            self.state = ModelState::Error(msg.clone());
            return Err(SkyError::Backend(msg));
        }
        if self.auto_restart_used {
            let reason = if alive_before_stop {
                "is not healthy"
            } else {
                "exited unexpectedly"
            };
            let msg = format!(
                "model '{model_id}' server {reason} and auto-restart limit (1) reached; call load() to restart"
            );
            self.state = ModelState::Error(msg.clone());
            return Err(SkyError::Backend(msg));
        }
        if let Err(e) = self.wait_for_vram_free(self.vram_baseline_mib) {
            let msg = format!("model '{model_id}' restart blocked: {e}");
            self.state = ModelState::Error(msg.clone());
            return Err(SkyError::Backend(msg));
        }
        self.auto_restart_used = true;
        self.state = ModelState::Loading(model_id.clone());
        let result = self.load_inner(cfg, &model_id);
        if let Err(e) = &result {
            let msg = format!("model '{model_id}' auto-restart failed: {e}");
            self.state = ModelState::Error(msg.clone());
            return Err(SkyError::Backend(msg));
        }
        Ok(())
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
            stop_timeout: self.stop_timeout,
            expected_model: Some(model_id.to_string()),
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

    fn query_vram_used(&self) -> Option<u64> {
        match &self.vram_probe {
            Some(probe) => probe(),
            None => system_vram_used_mib(),
        }
    }

    fn wait_for_vram_free(
        &mut self,
        baseline_mib: Option<u64>,
    ) -> Result<VramWaitOutcome, SkyError> {
        let Some(baseline) = baseline_mib else {
            let outcome = VramWaitOutcome::Skipped;
            self.last_vram_wait = Some(outcome.clone());
            return Ok(outcome);
        };
        let target = baseline.saturating_add(self.vram_tolerance_mib);
        let deadline = Instant::now() + self.vram_wait_timeout;
        loop {
            match self.query_vram_used() {
                None => {
                    let outcome = VramWaitOutcome::Skipped;
                    self.last_vram_wait = Some(outcome.clone());
                    return Ok(outcome);
                }
                Some(used) => {
                    if used <= target {
                        let outcome = VramWaitOutcome::Released {
                            used_mib: used,
                            target_mib: target,
                        };
                        self.last_vram_wait = Some(outcome.clone());
                        return Ok(outcome);
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        let outcome = VramWaitOutcome::TimedOut {
                            last_mib: Some(used),
                            target_mib: target,
                        };
                        self.last_vram_wait = Some(outcome);
                        return Err(SkyError::Backend(format!(
                            "GPU VRAM did not free within {} ms (used {used} MiB, target <= {target} MiB)",
                            self.vram_wait_timeout.as_millis()
                        )));
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    let step = if self.vram_poll_interval.is_zero() {
                        Duration::from_millis(1)
                    } else {
                        self.vram_poll_interval
                    };
                    std::thread::sleep(step.min(remaining));
                }
            }
        }
    }

    pub fn unload(&mut self) {
        if let Some(mut loaded) = self.current.take() {
            loaded.server.stop();
        }
        self.state = ModelState::Unloaded;
        self.vram_baseline_mib = None;
        self.last_vram_wait = None;
        self.auto_restart_used = false;
    }
}

impl Drop for ModelService {
    fn drop(&mut self) {
        self.unload();
    }
}

#[cfg(target_os = "linux")]
fn system_vram_used_mib() -> Option<u64> {
    use std::io::Read;
    let mut child = Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader,nounits"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + NVIDIA_SMI_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    out.lines().find_map(|line| line.trim().parse::<u64>().ok())
}

#[cfg(not(target_os = "linux"))]
fn system_vram_used_mib() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    struct HealthServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl HealthServer {
        fn start(status: u16) -> Self {
            let body = if status == 200 {
                "{\"status\":\"ok\"}".to_string()
            } else {
                "loading".to_string()
            };
            Self::with_routes(vec![("/health", status, body)])
        }

        fn with_routes(routes: Vec<(&str, u16, String)>) -> Self {
            let map: HashMap<String, (u16, String)> = routes
                .into_iter()
                .map(|(path, status, body)| (path.to_string(), (status, body)))
                .collect();
            Self::with_handler(move |path| {
                map.get(path)
                    .cloned()
                    .unwrap_or_else(|| (404, "{\"error\":\"not found\"}".to_string()))
            })
        }

        fn with_handler(handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> Self {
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
                            let mut buf = [0u8; 1024];
                            let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                            let n = s.read(&mut buf).unwrap_or(0);
                            let request = String::from_utf8_lossy(&buf[..n]);
                            let path = request
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let (status, body) = handler(path);
                            let resp = format!(
                                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = s.write_all(resp.as_bytes());
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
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

    fn gated_health_server(gate: PathBuf) -> HealthServer {
        HealthServer::with_handler(move |path| {
            if path == "/health" {
                if gate.exists() {
                    (200, "{\"status\":\"ok\"}".to_string())
                } else {
                    (503, "loading".to_string())
                }
            } else {
                (404, "{}".to_string())
            }
        })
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

    fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if cond() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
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
        assert_eq!(srv.metadata_status(), &MetadataVerification::Unavailable);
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
            .with_ready_timeout(Duration::from_secs(2))
            .with_vram_probe(|| None);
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
        assert_eq!(svc.last_vram_wait(), Some(&VramWaitOutcome::Skipped));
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

    #[test]
    fn metadata_props_verified_when_model_matches() {
        let dir = tempfile::tempdir().unwrap();
        let server = HealthServer::with_routes(vec![
            ("/health", 200, "{\"status\":\"ok\"}".into()),
            (
                "/props",
                200,
                "{\"model_path\":\"/cache/LFM3-VL-2B-Q4_K_M.gguf\",\"model_alias\":\"lfm3_vl_2b\"}"
                    .into(),
            ),
        ]);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let config = LlamaServerConfig::new(
            &binary,
            "/cache/LFM3-VL-2B-Q4_K_M.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2))
        .expected_model("lfm3_vl_2b");
        let mut srv = LlamaServer::start(config).unwrap();
        match srv.metadata_status() {
            MetadataVerification::Verified { model } => {
                let lower = model.to_ascii_lowercase();
                assert!(
                    lower.contains("lfm3_vl_2b") || lower.contains("lfm3-vl-2b"),
                    "{model}"
                );
            }
            other => panic!("expected verified metadata, got {other:?}"),
        }
        srv.stop();
    }

    #[test]
    fn metadata_v1_models_used_when_props_missing() {
        let dir = tempfile::tempdir().unwrap();
        let server = HealthServer::with_routes(vec![
            ("/health", 200, "{\"status\":\"ok\"}".into()),
            ("/props", 404, "{}".into()),
            (
                "/v1/models",
                200,
                "{\"object\":\"list\",\"data\":[{\"id\":\"LFM3-VL-2B-Q4_K_M.gguf\"}]}".into(),
            ),
        ]);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let config = LlamaServerConfig::new(
            &binary,
            "/cache/models/LFM3-VL-2B-Q4_K_M.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2))
        .expected_model("lfm3_vl_2b");
        let mut srv = LlamaServer::start(config).unwrap();
        match srv.metadata_status() {
            MetadataVerification::Verified { model } => {
                assert!(model.contains("LFM3-VL-2B-Q4_K_M.gguf"), "{model}")
            }
            other => panic!("expected verified metadata, got {other:?}"),
        }
        srv.stop();
    }

    #[test]
    fn metadata_mismatch_rejects_start_and_reaps_child() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let binary = fake_binary(
            dir.path(),
            &format!("echo $$ > '{}'\nexec sleep 30", pidfile.display()),
        );
        let gate = pidfile.clone();
        let server = HealthServer::with_handler(move |path| {
            if path == "/health" {
                if gate.exists() {
                    (200, "{\"status\":\"ok\"}".to_string())
                } else {
                    (503, "loading".to_string())
                }
            } else if path == "/props" {
                (
                    200,
                    "{\"model_path\":\"/models/other-model.gguf\"}".to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        });
        let config = LlamaServerConfig::new(
            &binary,
            "/cache/models/LFM3-VL-2B-Q4_K_M.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2));
        let err = LlamaServer::start(config).err().unwrap();
        assert!(err.to_string().contains("mismatch"), "{err}");
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            !process_alive(pid),
            "mismatched server child leaked pid {pid}"
        );
    }

    #[test]
    fn stop_sends_sigterm_for_graceful_exit() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("term-marker");
        let ready = dir.path().join("ready");
        let binary = fake_binary(
            dir.path(),
            &format!(
                "trap 'echo term > \"{}\"; exit 0' TERM\necho ready > \"{}\"\nwhile true; do sleep 0.02; done",
                marker.display(),
                ready.display()
            ),
        );
        let server = gated_health_server(ready);
        let config = LlamaServerConfig::new(
            &binary,
            "/tmp/fake.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2))
        .stop_timeout(Duration::from_secs(2));
        let mut srv = LlamaServer::start(config).unwrap();
        let pid = srv.pid();
        assert!(srv.is_running());
        let started = Instant::now();
        srv.stop();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "term");
        assert!(!process_alive(pid));
    }

    #[test]
    fn stop_falls_back_to_sigkill_when_sigterm_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let binary = fake_binary(
            dir.path(),
            &format!(
                "trap '' TERM\necho ready > \"{}\"\nwhile true; do sleep 0.02; done",
                ready.display()
            ),
        );
        let server = gated_health_server(ready);
        let config = LlamaServerConfig::new(
            &binary,
            "/tmp/fake.gguf",
            server.port,
            dir.path().join("log.txt"),
        )
        .ready_timeout(Duration::from_secs(2))
        .stop_timeout(Duration::from_millis(80));
        let mut srv = LlamaServer::start(config).unwrap();
        let pid = srv.pid();
        assert!(srv.is_running());
        let started = Instant::now();
        srv.stop();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!process_alive(pid));
    }

    #[test]
    fn swap_waits_for_vram_to_free_before_starting_new_model() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        create_model_files(&cfg, dir.path(), "lfm3_vl_2b");
        create_model_files(&cfg, dir.path(), "qwen3_5_4b");
        let health = HealthServer::start(200);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let values = Arc::new(Mutex::new(VecDeque::from(vec![100u64, 2600, 900, 120])));
        let probe_values = values.clone();
        let mut svc = ModelService::new(&binary, dir.path())
            .with_fixed_port(health.port)
            .with_ready_timeout(Duration::from_secs(2))
            .with_stop_timeout(Duration::from_millis(500))
            .with_vram_wait_timeout(Duration::from_secs(2))
            .with_vram_poll_interval(Duration::from_millis(1))
            .with_vram_tolerance_mib(256)
            .with_vram_probe(move || probe_values.lock().unwrap().pop_front());
        svc.load(&cfg, "lfm3_vl_2b").unwrap();
        let pid1 = svc.current_pid().unwrap();
        svc.load(&cfg, "qwen3_5_4b").unwrap();
        let pid2 = svc.current_pid().unwrap();
        assert_ne!(pid1, pid2);
        assert!(!process_alive(pid1));
        assert_eq!(
            svc.last_vram_wait(),
            Some(&VramWaitOutcome::Released {
                used_mib: 120,
                target_mib: 356
            })
        );
        assert_eq!(values.lock().unwrap().len(), 0);
        svc.unload();
    }

    #[test]
    fn swap_vram_timeout_fails_without_spawning_new_model() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        create_model_files(&cfg, dir.path(), "lfm3_vl_2b");
        create_model_files(&cfg, dir.path(), "qwen3_5_4b");
        let spawnfile = dir.path().join("spawned");
        let binary = fake_binary(
            dir.path(),
            &format!("echo $$ >> \"{}\"\nexec sleep 30", spawnfile.display()),
        );
        let gate = spawnfile.clone();
        let health = HealthServer::with_handler(move |path| {
            if path == "/health" {
                if gate.exists() {
                    (200, "{\"status\":\"ok\"}".to_string())
                } else {
                    (503, "loading".to_string())
                }
            } else {
                (404, "{}".to_string())
            }
        });
        let first = Arc::new(Mutex::new(VecDeque::from(vec![100u64])));
        let probe_first = first.clone();
        let mut svc = ModelService::new(&binary, dir.path())
            .with_fixed_port(health.port)
            .with_ready_timeout(Duration::from_secs(2))
            .with_stop_timeout(Duration::from_millis(500))
            .with_vram_wait_timeout(Duration::from_millis(30))
            .with_vram_poll_interval(Duration::from_millis(2))
            .with_vram_tolerance_mib(256)
            .with_vram_probe(move || probe_first.lock().unwrap().pop_front().or(Some(2500)));
        svc.load(&cfg, "lfm3_vl_2b").unwrap();
        let pid1 = svc.current_pid().unwrap();
        assert_eq!(
            std::fs::read_to_string(&spawnfile).unwrap().lines().count(),
            1
        );
        let started = Instant::now();
        let err = svc.load(&cfg, "qwen3_5_4b").unwrap_err();
        assert!(err.to_string().contains("VRAM"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(svc.state(), ModelState::Error(_)));
        assert!(svc.current_pid().is_none());
        assert!(!process_alive(pid1));
        assert_eq!(
            std::fs::read_to_string(&spawnfile).unwrap().lines().count(),
            1
        );
        assert_eq!(
            svc.last_vram_wait(),
            Some(&VramWaitOutcome::TimedOut {
                last_mib: Some(2500),
                target_mib: 356
            })
        );
    }

    #[test]
    fn ensure_running_restarts_once_then_errors_until_explicit_load() {
        let cfg = ModelsConfig::embedded().unwrap();
        let dir = tempfile::tempdir().unwrap();
        create_model_files(&cfg, dir.path(), "lfm3_vl_2b");
        let health = HealthServer::start(200);
        let binary = fake_binary(dir.path(), "exec sleep 30");
        let mut svc = ModelService::new(&binary, dir.path())
            .with_fixed_port(health.port)
            .with_ready_timeout(Duration::from_secs(2))
            .with_stop_timeout(Duration::from_millis(500))
            .with_vram_probe(|| None);
        let err = svc.ensure_running(&cfg).unwrap_err().to_string();
        assert!(err.contains("no model"), "{err}");

        svc.load(&cfg, "lfm3_vl_2b").unwrap();
        let pid1 = svc.current_pid().unwrap();
        kill_pid(pid1);
        assert!(wait_until(Duration::from_secs(2), || !svc.check_running()));
        assert!(matches!(svc.state(), ModelState::Error(_)));

        svc.ensure_running(&cfg).unwrap();
        let pid2 = svc.current_pid().unwrap();
        assert_ne!(pid1, pid2);
        assert!(matches!(svc.state(), ModelState::Ready { .. }));
        assert!(!process_alive(pid1));
        assert_eq!(svc.current_model(), Some("lfm3_vl_2b"));

        kill_pid(pid2);
        assert!(wait_until(Duration::from_secs(2), || !svc.check_running()));
        let err = svc.ensure_running(&cfg).unwrap_err().to_string();
        assert!(err.contains("auto-restart limit"), "{err}");
        assert!(matches!(svc.state(), ModelState::Error(_)));
        assert!(svc.current_pid().is_none());
        assert!(!process_alive(pid2));

        // Explicit load resets the auto-restart budget.
        svc.load(&cfg, "lfm3_vl_2b").unwrap();
        let pid3 = svc.current_pid().unwrap();
        assert!(matches!(svc.state(), ModelState::Ready { .. }));
        assert!(process_alive(pid3));
        svc.unload();
        assert!(!process_alive(pid3));
    }

    fn kill_pid(pid: u32) {
        let status = Command::new("/bin/kill")
            .arg("-KILL")
            .arg(pid.to_string())
            .status()
            .or_else(|_| {
                Command::new("kill")
                    .arg("-KILL")
                    .arg(pid.to_string())
                    .status()
            })
            .unwrap();
        assert!(status.success());
    }
}
