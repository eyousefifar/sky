//! ASR trait and engines: fake, whisper.cpp CLI, and loopback HTTP.

use crate::error::SpeechError;
use crate::http::{post_loopback, LoopbackEndpoint};
use crate::pcm::PcmAudio;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrOptions {
    /// `None` or `Some("auto")` leaves language detection to the engine.
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub hotwords: Vec<String>,
    /// Greedy decoding is beam_size = 1 (ADR-007).
    #[serde(default = "default_beam_size")]
    pub beam_size: u32,
}

fn default_beam_size() -> u32 {
    1
}

impl Default for AsrOptions {
    fn default() -> Self {
        Self {
            language: None,
            hotwords: Vec::new(),
            beam_size: 1,
        }
    }
}

impl AsrOptions {
    pub fn effective_language(&self) -> Option<&str> {
        self.language
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("auto"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrResult {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub latency_ms: u64,
}

impl AsrResult {
    pub fn new(text: impl Into<String>, language: Option<&str>, latency_ms: u64) -> Self {
        Self {
            text: text.into(),
            language: language.map(str::to_string),
            latency_ms,
        }
    }
}

pub trait AsrEngine: Send + Sync {
    fn transcribe(&self, audio: &PcmAudio, options: &AsrOptions) -> Result<AsrResult, SpeechError>;
    fn name(&self) -> &str;
}

// ---------------------------------------------------------------------------
// FakeAsr
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrCall {
    pub audio: PcmAudio,
    pub options: AsrOptions,
}

#[derive(Debug, Clone)]
struct FakeReply {
    result: Result<AsrResult, String>,
    delay: Duration,
    gate: Option<FakeGate>,
}

#[derive(Debug, Default)]
struct FakeAsrState {
    replies: VecDeque<FakeReply>,
    calls: Vec<AsrCall>,
    completed: usize,
    in_flight: usize,
}

/// Deterministic scripted ASR. Records every call and supports per-reply
/// delays or gates so pipeline cancellation tests are race-free.
#[derive(Debug, Default)]
pub struct FakeAsr {
    state: Mutex<FakeAsrState>,
    cv: Condvar,
}

#[derive(Debug, Clone, Default)]
pub struct FakeGate {
    inner: Arc<(Mutex<GateState>, Condvar)>,
}

#[derive(Debug, Default)]
struct GateState {
    open: bool,
    entered: usize,
}

impl FakeGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called by the fake engine; blocks until [`release`](Self::release).
    pub fn wait(&self) {
        let (lock, cv) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.entered += 1;
        cv.notify_all();
        while !state.open {
            state = cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn release(&self) {
        let (lock, cv) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.open = true;
        cv.notify_all();
    }

    pub fn wait_entered(&self, timeout: Duration) -> bool {
        let (lock, cv) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.entered == 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }
}

impl FakeAsr {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scripted(replies: &[&str]) -> Self {
        let fake = Self::new();
        for reply in replies {
            fake.push_text(*reply);
        }
        fake
    }

    pub fn push_result(&self, result: AsrResult) {
        self.push_reply(FakeReply {
            result: Ok(result),
            delay: Duration::ZERO,
            gate: None,
        });
    }

    pub fn push_text(&self, text: impl Into<String>) {
        self.push_result(AsrResult::new(text, Some("en"), 0));
    }

    pub fn push_error(&self, message: impl Into<String>) {
        self.push_reply(FakeReply {
            result: Err(message.into()),
            delay: Duration::ZERO,
            gate: None,
        });
    }

    pub fn push_delayed(&self, result: AsrResult, delay: Duration) {
        self.push_reply(FakeReply {
            result: Ok(result),
            delay,
            gate: None,
        });
    }

    pub fn push_text_delayed(&self, text: impl Into<String>, delay: Duration) {
        self.push_delayed(AsrResult::new(text, Some("en"), 0), delay);
    }

    pub fn push_gated(&self, result: AsrResult, gate: FakeGate) {
        self.push_reply(FakeReply {
            result: Ok(result),
            delay: Duration::ZERO,
            gate: Some(gate),
        });
    }

    pub fn push_error_gated(&self, message: impl Into<String>, gate: FakeGate) {
        self.push_reply(FakeReply {
            result: Err(message.into()),
            delay: Duration::ZERO,
            gate: Some(gate),
        });
    }

    fn push_reply(&self, reply: FakeReply) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.replies.push_back(reply);
        self.cv.notify_all();
    }

    pub fn calls(&self) -> Vec<AsrCall> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.calls.clone()
    }

    pub fn call_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .len()
    }

    pub fn completed_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .completed
    }

    pub fn in_flight(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
    }

    pub fn wait_for_calls(&self, count: usize, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.calls.len() < count {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }

    pub fn wait_for_completed(&self, count: usize, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.completed < count {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }

    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.in_flight > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }
}

impl AsrEngine for FakeAsr {
    fn transcribe(&self, audio: &PcmAudio, options: &AsrOptions) -> Result<AsrResult, SpeechError> {
        let reply = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.calls.push(AsrCall {
                audio: audio.clone(),
                options: options.clone(),
            });
            let reply = state.replies.pop_front();
            if reply.is_some() {
                state.in_flight += 1;
            } else {
                state.completed += 1;
            }
            self.cv.notify_all();
            reply
        };
        let Some(reply) = reply else {
            return Err(SpeechError::Asr("FakeAsr: no scripted reply".into()));
        };
        if let Some(gate) = &reply.gate {
            gate.wait();
        }
        if !reply.delay.is_zero() {
            thread::sleep(reply.delay);
        }
        let result = reply.result.map_err(SpeechError::Asr);
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.in_flight = state.in_flight.saturating_sub(1);
            state.completed += 1;
            self.cv.notify_all();
        }
        result
    }

    fn name(&self) -> &str {
        "fake-asr"
    }
}

// ---------------------------------------------------------------------------
// WhisperCliAsr
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempWav {
    path: PathBuf,
}

impl TempWav {
    pub(crate) fn create(audio: &PcmAudio) -> Result<Self, SpeechError> {
        let bytes = audio.to_wav()?;
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("sky-speech-{}-{counter}.wav", std::process::id()));
        std::fs::write(&path, bytes)?;
        Ok(Self { path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct ChildOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_child_with_timeout(
    mut child: Child,
    timeout: Duration,
    label: &str,
) -> Result<ChildOutput, SpeechError> {
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_reader = thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut out);
        }
        out
    });
    let stderr_reader = thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut out);
        }
        out
    });

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    match child.wait() {
                        Ok(status) => break status,
                        Err(e) => {
                            let _ = stdout_reader.join();
                            let _ = stderr_reader.join();
                            return Err(SpeechError::Process(format!("{label}: wait failed: {e}")));
                        }
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(SpeechError::Process(format!("{label}: wait failed: {e}")));
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if timed_out {
        return Err(SpeechError::Timeout(format!(
            "{label} timed out after {} ms",
            timeout.as_millis()
        )));
    }
    Ok(ChildOutput {
        status,
        stdout,
        stderr,
    })
}

fn strip_timestamp_prefix(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            if rest[..end].contains("-->") {
                return rest[end + 1..].trim_start();
            }
        }
    }
    line
}

/// Extract transcript text from whisper.cpp stdout (plain or timestamped).
pub fn parse_whisper_stdout(stdout: &str) -> String {
    let mut parts = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("whisper_")
            || line.starts_with("ggml_")
            || line.starts_with("system_info")
            || line.starts_with("main:")
        {
            continue;
        }
        let text = strip_timestamp_prefix(line).trim();
        if !text.is_empty() {
            parts.push(text.to_string());
        }
    }
    parts.join(" ").trim().to_string()
}

#[derive(Debug, Clone)]
pub struct WhisperCliAsr {
    program: PathBuf,
    model: Option<PathBuf>,
    extra_args: Vec<String>,
    timeout: Duration,
    name: String,
}

impl WhisperCliAsr {
    pub fn new(program: impl Into<PathBuf>, model: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            model: Some(model.into()),
            extra_args: Vec::new(),
            timeout: Duration::from_secs(15),
            name: "whisper-cli".into(),
        }
    }

    pub fn without_model(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            model: None,
            extra_args: Vec::new(),
            timeout: Duration::from_secs(15),
            name: "whisper-cli".into(),
        }
    }

    pub fn with_extra_args(mut self, args: Vec<String>) -> Self {
        self.extra_args = args;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn model(&self) -> Option<&Path> {
        self.model.as_deref()
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn build_args(&self, wav: &Path, options: &AsrOptions) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(model) = &self.model {
            args.push("-m".into());
            args.push(model.to_string_lossy().to_string());
        }
        args.push("-f".into());
        args.push(wav.to_string_lossy().to_string());
        args.push("-nt".into());
        if let Some(lang) = options.effective_language() {
            args.push("-l".into());
            args.push(lang.to_string());
        }
        if !options.hotwords.is_empty() {
            args.push("--prompt".into());
            args.push(options.hotwords.join(" "));
        }
        if options.beam_size > 0 {
            args.push("-bs".into());
            args.push(options.beam_size.to_string());
        }
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

impl AsrEngine for WhisperCliAsr {
    fn transcribe(&self, audio: &PcmAudio, options: &AsrOptions) -> Result<AsrResult, SpeechError> {
        let started = Instant::now();
        if let Some(model) = &self.model {
            if !model.exists() {
                return Err(SpeechError::Unavailable(format!(
                    "whisper model not found: {}",
                    model.display()
                )));
            }
        }
        let wav = TempWav::create(audio)?;
        let args = self.build_args(wav.path(), options);
        let mut command = Command::new(&self.program);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = crate::process::spawn_retry(&mut command).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SpeechError::Unavailable(format!(
                    "whisper binary not found: {}",
                    self.program.display()
                ))
            } else {
                SpeechError::Process(format!("failed to spawn {}: {e}", self.program.display()))
            }
        })?;
        let output = run_child_with_timeout(child, self.timeout, "whisper-cli")?;
        drop(wav);
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if stderr.trim().is_empty() {
                stdout
            } else {
                stderr
            };
            return Err(SpeechError::Process(format!(
                "whisper-cli exited with {}: {}",
                output.status,
                detail.trim()
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let text = parse_whisper_stdout(&stdout);
        Ok(AsrResult {
            text,
            language: options.effective_language().map(str::to_string),
            latency_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn name(&self) -> &str {
        &self.name
    }
}

// ---------------------------------------------------------------------------
// HttpAsr
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct HttpAsr {
    endpoint: LoopbackEndpoint,
    model: Option<String>,
    timeout: Duration,
    name: String,
}

impl HttpAsr {
    pub fn new(endpoint_url: impl Into<String>) -> Result<Self, SpeechError> {
        let endpoint = LoopbackEndpoint::parse(&endpoint_url.into())?;
        Ok(Self {
            endpoint,
            model: None,
            timeout: Duration::from_secs(30),
            name: "http-asr".into(),
        })
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn endpoint(&self) -> &LoopbackEndpoint {
        &self.endpoint
    }
}

fn push_multipart_field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn build_asr_multipart(
    boundary: &str,
    wav: &[u8],
    options: &AsrOptions,
    model: Option<&str>,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 512);
    if let Some(model) = model {
        push_multipart_field(&mut body, boundary, "model", model);
    }
    if let Some(lang) = options.effective_language() {
        push_multipart_field(&mut body, boundary, "language", lang);
    }
    if !options.hotwords.is_empty() {
        push_multipart_field(&mut body, boundary, "prompt", &options.hotwords.join(" "));
    }
    push_multipart_field(&mut body, boundary, "response_format", "json");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

impl AsrEngine for HttpAsr {
    fn transcribe(&self, audio: &PcmAudio, options: &AsrOptions) -> Result<AsrResult, SpeechError> {
        let started = Instant::now();
        let wav = audio.to_wav()?;
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let boundary = format!("----sky-asr-{}-{counter}", std::process::id());
        let body = build_asr_multipart(&boundary, &wav, options, self.model.as_deref());
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let response = post_loopback(&self.endpoint, &content_type, &body, self.timeout)?;
        let value: Value = serde_json::from_slice(&response)
            .map_err(|e| SpeechError::Asr(format!("invalid ASR JSON response: {e}")))?;
        if let Some(err) = value.get("error") {
            let msg = err
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            return Err(SpeechError::Asr(format!("ASR endpoint error: {msg}")));
        }
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| SpeechError::Asr("ASR response missing string 'text'".into()))?
            .trim()
            .to_string();
        let language = value
            .get("language")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| options.effective_language().map(str::to_string));
        Ok(AsrResult {
            text,
            language,
            latency_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ResponseSpec, TestServer};
    use std::time::Duration;

    fn audio() -> PcmAudio {
        PcmAudio::tone(440.0, 40, 16_000, 0.3)
    }

    #[test]
    fn fake_asr_scripts_replies_and_records_calls() {
        let fake = FakeAsr::scripted(&["scroll down", "new tab"]);
        let opts = AsrOptions {
            language: Some("en".into()),
            hotwords: vec!["sky".into()],
            beam_size: 1,
        };
        let r1 = fake.transcribe(&audio(), &opts).unwrap();
        assert_eq!(r1.text, "scroll down");
        assert_eq!(r1.language.as_deref(), Some("en"));
        let r2 = fake.transcribe(&audio(), &AsrOptions::default()).unwrap();
        assert_eq!(r2.text, "new tab");
        assert_eq!(fake.name(), "fake-asr");
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].options, opts);
        assert_eq!(calls[0].audio.len(), audio().len());
        // Exhausted script errors rather than inventing a transcript.
        assert!(matches!(
            fake.transcribe(&audio(), &AsrOptions::default()),
            Err(SpeechError::Asr(_))
        ));
        assert_eq!(fake.call_count(), 3);
    }

    #[test]
    fn fake_asr_errors_and_delays() {
        let fake = FakeAsr::new();
        fake.push_error("engine down");
        fake.push_text_delayed("late", Duration::from_millis(20));
        let err = fake
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(err.to_string().contains("engine down"));
        let res = fake.transcribe(&audio(), &AsrOptions::default()).unwrap();
        assert_eq!(res.text, "late");
        assert!(fake.wait_idle(Duration::from_secs(1)));
    }

    #[test]
    fn fake_asr_gate_blocks_and_releases_deterministically() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("gated", None, 0), gate.clone());
        let fake_clone = Arc::clone(&fake);
        let handle = thread::spawn(move || {
            fake_clone.transcribe(&PcmAudio::silence(20, 16_000), &AsrOptions::default())
        });
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert_eq!(fake.in_flight(), 1);
        assert!(!fake.wait_idle(Duration::from_millis(30)));
        gate.release();
        let res = handle.join().unwrap().unwrap();
        assert_eq!(res.text, "gated");
        assert!(fake.wait_idle(Duration::from_secs(2)));
        assert_eq!(fake.completed_calls(), 1);
    }

    #[test]
    fn parse_whisper_stdout_handles_plain_and_timestamps() {
        assert_eq!(parse_whisper_stdout("  scroll down \n"), "scroll down");
        assert_eq!(
            parse_whisper_stdout(
                "[00:00:00.000 --> 00:00:01.000]   scroll down\n[00:00:01.000 --> 00:00:02.000] please\n"
            ),
            "scroll down please"
        );
        assert_eq!(
            parse_whisper_stdout("whisper_init: loading model\nmain: hi\nhello\n"),
            "hello"
        );
        assert_eq!(parse_whisper_stdout("\n\n"), "");
        // Persian/ZWNJ text is preserved.
        assert_eq!(parse_whisper_stdout("می\u{200c}روم\n"), "می\u{200c}روم");
    }

    #[cfg(unix)]
    fn write_executable(dir: &Path, name: &str, content: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn whisper_cli_invokes_binary_with_wav_and_parses_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model.bin");
        std::fs::write(&model, b"fake model").unwrap();
        let captured = dir.path().join("captured.wav");
        let script = format!(
            r#"#!/bin/sh
wav=""; lang=""; prompt=""; bs=""; extra=""
while [ $# -gt 0 ]; do
  case "$1" in
    -f) wav="$2"; shift 2;;
    -l) lang="$2"; shift 2;;
    --prompt) prompt="$2"; shift 2;;
    -bs) bs="$2"; shift 2;;
    --marker) extra="$2"; shift 2;;
    *) shift;;
  esac
done
[ -s "$wav" ] || exit 3
[ "$(head -c 4 "$wav")" = "RIFF" ] || exit 4
[ "$lang" = "fa" ] || exit 5
[ "$prompt" = "sky تهران" ] || exit 6
[ "$bs" = "1" ] || exit 7
[ "$extra" = "yes" ] || exit 8
cp "$wav" "{}"
printf '[00:00:00.000 --> 00:00:01.000]   اسکرول\n[00:00:01.000 --> 00:00:02.000]   down\n'
"#,
            captured.display()
        );
        let program = write_executable(dir.path(), "fake-whisper.sh", &script);
        let asr = WhisperCliAsr::new(&program, &model)
            .with_extra_args(vec!["--marker".into(), "yes".into()])
            .with_timeout(Duration::from_secs(5));
        let opts = AsrOptions {
            language: Some("fa".into()),
            hotwords: vec!["sky".into(), "تهران".into()],
            beam_size: 1,
        };
        let input = audio();
        let result = asr.transcribe(&input, &opts).unwrap();
        assert_eq!(result.text, "اسکرول down");
        assert_eq!(result.language.as_deref(), Some("fa"));
        assert_eq!(asr.name(), "whisper-cli");
        // The temp WAV handed to the binary was valid and contained our audio.
        let captured_audio = PcmAudio::read_wav_file(&captured).unwrap();
        assert_eq!(captured_audio, input);
        // Temp WAV is cleaned up after the call.
        let args = WhisperCliAsr::without_model(&program)
            .build_args(Path::new("/tmp/x.wav"), &AsrOptions::default());
        assert!(args.contains(&"-f".to_string()));
        assert!(!args.contains(&"--prompt".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn whisper_cli_missing_binary_and_model_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-whisper");
        let asr = WhisperCliAsr::without_model(&missing);
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("binary not found"));

        let script = write_executable(dir.path(), "ok.sh", "#!/bin/sh\necho hi\n");
        let asr = WhisperCliAsr::new(&script, dir.path().join("missing-model.bin"));
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("model not found"));
    }

    #[cfg(unix)]
    #[test]
    fn whisper_cli_nonzero_exit_reports_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_executable(
            dir.path(),
            "fail.sh",
            "#!/bin/sh\necho 'model exploded' >&2\nexit 9\n",
        );
        let asr = WhisperCliAsr::without_model(&script).with_timeout(Duration::from_secs(2));
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Process(_)), "{err:?}");
        assert!(err.to_string().contains("model exploded"));
        assert!(err.to_string().contains("9"));
    }

    #[cfg(unix)]
    #[test]
    fn whisper_cli_timeout_kills_and_reaps_child() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("child.pid");
        let script = format!(
            "#!/bin/sh\necho $$ > \"{}\"\nexec sleep 30\n",
            pidfile.display()
        );
        let program = write_executable(dir.path(), "hang.sh", &script);
        let asr = WhisperCliAsr::without_model(&program).with_timeout(Duration::from_millis(120));
        let started = Instant::now();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Timeout(_)), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // The direct child was killed and waited; /proc entry should be gone.
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "child {pid} still alive"
        );
        // Temp WAV is cleaned even on timeout (script never read it).
        let temp_leftovers = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("sky-speech-{}-", std::process::id()))
            })
            .count();
        assert_eq!(temp_leftovers, 0);
    }

    #[test]
    fn http_asr_rejects_non_loopback() {
        for url in [
            "http://example.com/v1/audio/transcriptions",
            "http://192.168.1.5:8080/inference",
            "https://127.0.0.1:8080/v1/audio/transcriptions",
        ] {
            assert!(HttpAsr::new(url).is_err(), "url={url}");
        }
    }

    #[test]
    fn http_asr_posts_multipart_and_parses_json() {
        let server = TestServer::start(vec![ResponseSpec::ok_json(
            r#"{"text":"  scroll down  ","language":"en"}"#,
        )]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions"))
            .unwrap()
            .with_model("whisper-large-v3-turbo");
        let opts = AsrOptions {
            language: Some("en".into()),
            hotwords: vec!["sky".into(), "scroll".into()],
            beam_size: 1,
        };
        let input = audio();
        let res = asr.transcribe(&input, &opts).unwrap();
        assert_eq!(res.text, "scroll down");
        assert_eq!(res.language.as_deref(), Some("en"));
        assert_eq!(asr.name(), "http-asr");

        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/audio/transcriptions");
        let ct = req.header("content-type").unwrap();
        assert!(ct.starts_with("multipart/form-data; boundary="), "ct={ct}");
        let boundary = ct.split("boundary=").nth(1).unwrap();
        let body = &req.body;
        let body_text = String::from_utf8_lossy(body);
        assert!(body_text.contains(&format!("--{boundary}")));
        assert!(body_text.contains("name=\"model\""));
        assert!(body_text.contains("whisper-large-v3-turbo"));
        assert!(body_text.contains("name=\"language\""));
        assert!(body_text.contains("name=\"prompt\""));
        assert!(body_text.contains("sky scroll"));
        assert!(body_text.contains("name=\"response_format\""));
        assert!(body_text.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(body_text.contains("Content-Type: audio/wav"));
        // WAV payload embedded verbatim.
        let wav = input.to_wav().unwrap();
        assert!(body.windows(wav.len()).any(|w| w == wav.as_slice()));
        assert!(body_text.trim_end().ends_with(&format!("--{boundary}--")));
    }

    #[test]
    fn http_asr_inference_path_and_language_fallback() {
        let server = TestServer::start(vec![ResponseSpec::ok_json(r#"{"text":"hello"}"#)]);
        let asr = HttpAsr::new(server.url("/inference")).unwrap();
        let opts = AsrOptions {
            language: Some("fa".into()),
            ..Default::default()
        };
        let res = asr.transcribe(&audio(), &opts).unwrap();
        assert_eq!(res.text, "hello");
        assert_eq!(res.language.as_deref(), Some("fa"));
        let reqs = server.finish();
        assert_eq!(reqs[0].path, "/inference");
        let body = String::from_utf8_lossy(&reqs[0].body);
        assert!(body.contains("name=\"language\""));
        assert!(!body.contains("name=\"model\""));
    }

    #[test]
    fn http_asr_auto_omits_language_field() {
        let server = TestServer::start(vec![ResponseSpec::ok_json(
            r#"{"text":"hi","language":null}"#,
        )]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions")).unwrap();
        let opts = AsrOptions {
            language: Some("auto".into()),
            ..Default::default()
        };
        let res = asr.transcribe(&audio(), &opts).unwrap();
        assert_eq!(res.text, "hi");
        assert_eq!(res.language, None);
        let reqs = server.finish();
        let body = String::from_utf8_lossy(&reqs[0].body);
        assert!(!body.contains("name=\"language\""));
    }

    #[test]
    fn http_asr_handles_errors_bad_json_timeout() {
        let server = TestServer::start(vec![ResponseSpec::status(
            500,
            "text/plain",
            b"engine down",
        )]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions")).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Http(_)), "{err:?}");
        assert!(err.to_string().contains("500"));
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::ok_json("not json")]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions")).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Asr(_)), "{err:?}");
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::ok_json(r#"{"language":"en"}"#)]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions")).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(err.to_string().contains("missing string 'text'"));
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::ok_json(r#"{"error":"bad audio"}"#)]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions")).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Asr(_)), "{err:?}");
        assert!(err.to_string().contains("bad audio"));
        server.finish();

        let server = TestServer::start(vec![
            ResponseSpec::ok_json(r#"{"text":"late"}"#).with_delay(Duration::from_millis(300))
        ]);
        let asr = HttpAsr::new(server.url("/v1/audio/transcriptions"))
            .unwrap()
            .with_timeout(Duration::from_millis(80));
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Timeout(_)), "{err:?}");
        server.finish();
    }
}
