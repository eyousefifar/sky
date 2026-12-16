//! Supervised JSON-lines TTS sidecar (Cilla/hinata pattern).
//!
//! Spawns a persistent child process, writes one JSON request per line and
//! reads one JSON response line containing audio as base64 or a file path.
//! Timeouts and Drop kill + wait the child; the stdout reader thread is joined.

use crate::base64::decode_base64;
use crate::error::SpeechError;
use crate::pcm::{PcmAudio, TTS_SAMPLE_RATE};
use crate::tts::{TtsEngine, TtsOptions};
use serde_json::{Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;

static OUT_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct JsonLinesTtsConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub model_path: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub timeout: Duration,
    pub name: String,
    /// Sample rate assumed for raw s16le responses and responses without an
    /// explicit `sample_rate` field.
    pub raw_sample_rate: u32,
    /// Optional directory for sidecars that require an `"out"` WAV path in the
    /// request and reply `{"ok":true}` without an inline audio payload
    /// (Cilla/Hinata protocol). Each request gets a unique file which is
    /// removed after it is read.
    pub out_dir: Option<PathBuf>,
}

impl JsonLinesTtsConfig {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            model_path: None,
            cwd: None,
            timeout: Duration::from_secs(30),
            name: "json-lines-tts".into(),
            raw_sample_rate: TTS_SAMPLE_RATE,
            out_dir: None,
        }
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    pub fn with_model_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.model_path = Some(path.into());
        self
    }

    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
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

    pub fn with_raw_sample_rate(mut self, rate: u32) -> Self {
        self.raw_sample_rate = rate;
        self
    }

    pub fn with_out_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.out_dir = Some(dir.into());
        self
    }
}

type LineMsg = Result<String, String>;

struct Session {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    lines: Receiver<LineMsg>,
    reader: Option<JoinHandle<()>>,
}

impl Session {
    fn shutdown(&mut self) {
        // Close stdin first so a well-behaved sidecar can exit, then kill and
        // reap so no child process is left behind.
        self.stdin.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub struct JsonLinesTts {
    config: JsonLinesTtsConfig,
    pid: u32,
    session: Mutex<Option<Session>>,
    name: String,
}

impl std::fmt::Debug for JsonLinesTts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonLinesTts")
            .field("config", &self.config)
            .field("name", &self.name)
            .finish()
    }
}

impl JsonLinesTts {
    pub fn spawn(mut config: JsonLinesTtsConfig) -> Result<Self, SpeechError> {
        if let Some(model) = &config.model_path {
            if !model.exists() {
                return Err(SpeechError::Unavailable(format!(
                    "TTS model not found: {}",
                    model.display()
                )));
            }
        }
        if let Some(dir) = config.out_dir.clone() {
            let abs = if dir.is_absolute() {
                dir
            } else {
                std::env::current_dir()?.join(dir)
            };
            std::fs::create_dir_all(&abs)?;
            config.out_dir = Some(abs);
        }
        let mut command = Command::new(&config.program);
        command.args(&config.args);
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = crate::process::spawn_retry(&mut command).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SpeechError::Unavailable(format!(
                    "TTS binary not found: {}",
                    config.program.display()
                ))
            } else {
                SpeechError::Process(format!(
                    "failed to spawn TTS sidecar {}: {e}",
                    config.program.display()
                ))
            }
        })?;
        let pid = child.id();
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SpeechError::Process("TTS sidecar has no stdin pipe".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SpeechError::Process(
                "TTS sidecar has no stdout pipe".into(),
            ));
        };
        let (tx, rx) = mpsc::channel::<LineMsg>();
        let reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim_end_matches(['\r', '\n']);
                        if trimmed.is_empty() {
                            continue;
                        }
                        if tx.send(Ok(trimmed.to_string())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        break;
                    }
                }
            }
        });
        let name = config.name.clone();
        Ok(Self {
            config,
            pid,
            session: Mutex::new(Some(Session {
                child: Some(child),
                stdin: Some(stdin),
                lines: rx,
                reader: Some(reader),
            })),
            name,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|_| self.pid)
    }

    pub fn is_running(&self) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn config(&self) -> &JsonLinesTtsConfig {
        &self.config
    }

    fn terminate(&self) {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut session) = guard.take() {
            session.shutdown();
        }
    }

    fn read_audio_bytes(&self, value: &Value, key: &str) -> Result<Vec<u8>, SpeechError> {
        if let Some(s) = value.get(key).and_then(Value::as_str) {
            let path = PathBuf::from(s);
            let resolved = if path.is_absolute() {
                path
            } else if let Some(cwd) = &self.config.cwd {
                cwd.join(path)
            } else {
                path
            };
            return std::fs::read(&resolved).map_err(|e| {
                SpeechError::Tts(format!(
                    "cannot read TTS audio path {}: {e}",
                    resolved.display()
                ))
            });
        }
        Err(SpeechError::Tts(format!(
            "TTS sidecar response missing audio field '{key}'"
        )))
    }
}

fn decode_audio_bytes(bytes: &[u8], default_rate: u32) -> Result<PcmAudio, SpeechError> {
    if bytes.is_empty() {
        return Err(SpeechError::Audio("empty TTS audio payload".into()));
    }
    if bytes.len() >= 4 && &bytes[..4] == b"RIFF" {
        return PcmAudio::from_wav(bytes);
    }
    if !bytes.len().is_multiple_of(2) {
        return Err(SpeechError::Audio(format!(
            "raw TTS audio has odd byte length ({})",
            bytes.len()
        )));
    }
    let (chunks, _) = bytes.as_chunks::<2>();
    let samples: Vec<i16> = chunks.iter().map(|b| i16::from_le_bytes(*b)).collect();
    Ok(PcmAudio::new(default_rate, samples))
}

fn request_line(text: &str, options: &TtsOptions, id: Option<u64>, out: Option<&Path>) -> String {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), Value::Number(id.into()));
    }
    map.insert("text".into(), Value::String(text.to_string()));
    if let Some(out) = out {
        map.insert(
            "out".into(),
            Value::String(out.to_string_lossy().into_owned()),
        );
    }
    if let Some(voice) = &options.voice {
        map.insert("voice".into(), Value::String(voice.clone()));
    }
    if let Some(speed) = options.speed {
        if let Some(n) = serde_json::Number::from_f64(speed as f64) {
            map.insert("speed".into(), Value::Number(n));
        }
    }
    if let Some(lang) = options
        .language
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("auto"))
    {
        map.insert("language".into(), Value::String(lang.to_string()));
    }
    serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".into())
}

enum ReadOutcome {
    Line(String),
    Timeout,
    Closed,
    WriteError(String),
    ReadError(String),
}

impl JsonLinesTts {
    fn parse_response(&self, line: &str, out_path: Option<&Path>) -> Result<PcmAudio, SpeechError> {
        let value: Value = serde_json::from_str(line)
            .map_err(|e| SpeechError::Tts(format!("invalid JSON from TTS sidecar: {e}")))?;
        if value.get("ok").and_then(Value::as_bool) == Some(false) {
            let msg = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("sidecar reported ok=false");
            return Err(SpeechError::Tts(format!("TTS sidecar error: {msg}")));
        }
        if let Some(err) = value.get("error") {
            let msg = err
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            return Err(SpeechError::Tts(format!("TTS sidecar error: {msg}")));
        }
        let raw_rate = value
            .get("sample_rate")
            .and_then(Value::as_u64)
            .filter(|r| *r > 0 && *r <= 192_000)
            .map(|r| r as u32)
            .unwrap_or(self.config.raw_sample_rate);

        let mut bytes: Option<Vec<u8>> = None;
        for key in ["audio_base64", "wav_base64", "pcm_base64", "base64"] {
            if let Some(encoded) = value.get(key).and_then(Value::as_str) {
                let decoded = decode_base64(encoded)
                    .map_err(|e| SpeechError::Tts(format!("TTS sidecar base64 ({key}): {e}")))?;
                bytes = Some(decoded);
                break;
            }
        }
        if bytes.is_none() {
            for key in ["path", "audio_path", "wav_path", "file"] {
                if value.get(key).and_then(Value::as_str).is_some() {
                    bytes = Some(self.read_audio_bytes(&value, key)?);
                    break;
                }
            }
        }
        if bytes.is_none() {
            if let Some(s) = value.get("audio").and_then(Value::as_str) {
                let looks_like_path =
                    s.starts_with('/') || s.contains(".wav") || s.starts_with("~/");
                if looks_like_path {
                    bytes = Some(self.read_audio_bytes(&value, "audio")?);
                } else {
                    let decoded = decode_base64(s)
                        .map_err(|e| SpeechError::Tts(format!("TTS sidecar base64: {e}")))?;
                    bytes = Some(decoded);
                }
            }
        }
        if bytes.is_none() {
            if let Some(path) = out_path {
                let bytes_read = std::fs::read(path).map_err(|e| {
                    SpeechError::Tts(format!(
                        "cannot read TTS sidecar out file {}: {e}",
                        path.display()
                    ))
                })?;
                bytes = Some(bytes_read);
            }
        }
        let bytes = bytes
            .ok_or_else(|| SpeechError::Tts("TTS sidecar response has no audio payload".into()))?;
        decode_audio_bytes(&bytes, raw_rate)
    }
}

impl TtsEngine for JsonLinesTts {
    fn synthesize(&self, text: &str, options: &TtsOptions) -> Result<PcmAudio, SpeechError> {
        let (id, out_path) = match &self.config.out_dir {
            Some(dir) => {
                let seq = OUT_COUNTER.fetch_add(1, Ordering::Relaxed);
                let id = ((std::process::id() as u64) << 32) | (seq & 0xFFFF_FFFF);
                let path = dir.join(format!("sky-tts-{}-{seq}.wav", std::process::id()));
                (Some(id), Some(path))
            }
            None => (None, None),
        };
        let line = request_line(text, options, id, out_path.as_deref());
        let outcome = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.as_mut() else {
                return Err(SpeechError::Process("TTS sidecar is not running".into()));
            };
            let Some(stdin) = session.stdin.as_mut() else {
                return Err(SpeechError::Process("TTS sidecar stdin is closed".into()));
            };
            match stdin
                .write_all(line.as_bytes())
                .and_then(|_| stdin.write_all(b"\n"))
                .and_then(|_| stdin.flush())
            {
                Err(e) => ReadOutcome::WriteError(format!("failed to write to TTS sidecar: {e}")),
                Ok(()) => match session.lines.recv_timeout(self.config.timeout) {
                    Ok(Ok(resp)) => ReadOutcome::Line(resp),
                    Ok(Err(e)) => ReadOutcome::ReadError(format!("TTS sidecar read error: {e}")),
                    Err(RecvTimeoutError::Timeout) => ReadOutcome::Timeout,
                    Err(RecvTimeoutError::Disconnected) => ReadOutcome::Closed,
                },
            }
        };
        let result = match outcome {
            ReadOutcome::Line(resp) => self.parse_response(&resp, out_path.as_deref()),
            ReadOutcome::Timeout => {
                self.terminate();
                Err(SpeechError::Timeout(format!(
                    "TTS sidecar timed out after {} ms",
                    self.config.timeout.as_millis()
                )))
            }
            ReadOutcome::Closed => {
                self.terminate();
                Err(SpeechError::Process(
                    "TTS sidecar exited before responding".into(),
                ))
            }
            ReadOutcome::WriteError(msg) => {
                self.terminate();
                Err(SpeechError::Process(msg))
            }
            ReadOutcome::ReadError(msg) => {
                self.terminate();
                Err(SpeechError::Process(msg))
            }
        };
        if let Some(path) = &out_path {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for JsonLinesTts {
    fn drop(&mut self) {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut session) = guard.take() {
            session.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::encode_base64;
    use std::path::Path;
    use std::time::Instant;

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
    fn process_alive(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    #[cfg(unix)]
    #[test]
    fn base64_sidecar_handles_multiple_requests_preserves_zwnj_and_drops_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("requests.jsonl");
        let model = dir.path().join("model.bin");
        std::fs::write(&model, b"fake").unwrap();
        let expected = PcmAudio::tone(440.0, 40, 24_000, 0.4);
        let wav = expected.to_wav().unwrap();
        let b64 = encode_base64(&wav);
        let script = format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> \"{}\"\n  printf '%s\\n' '{{\"audio_base64\":\"{}\"}}'\ndone\n",
            capture.display(),
            b64
        );
        let program = write_executable(dir.path(), "sidecar.sh", &script);
        let config = JsonLinesTtsConfig::new(&program)
            .with_model_path(&model)
            .with_timeout(Duration::from_secs(3))
            .with_name("cilla-fake");
        let tts = JsonLinesTts::spawn(config).unwrap();
        assert_eq!(tts.name(), "cilla-fake");
        assert!(tts.is_running());
        let pid = tts.pid().unwrap();
        assert!(process_alive(pid));

        let first = "می\u{200c}روم";
        let opts = TtsOptions::default()
            .with_voice("cilla")
            .with_language("fa");
        let audio1 = tts.synthesize(first, &opts).unwrap();
        assert_eq!(audio1, expected);
        let audio2 = tts.synthesize("دوباره", &TtsOptions::default()).unwrap();
        assert_eq!(audio2, expected);

        let lines: Vec<String> = std::fs::read_to_string(&capture)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len(), 2);
        let req1: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(req1["text"], first);
        assert_eq!(req1["voice"], "cilla");
        assert_eq!(req1["language"], "fa");
        let req2: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(req2["text"], "دوباره");
        assert!(req2.get("voice").is_none());

        drop(tts);
        assert!(
            !process_alive(pid),
            "sidecar child {pid} still alive after drop"
        );
    }

    #[cfg(unix)]
    #[test]
    fn path_audio_and_raw_pcm_and_relative_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let expected = PcmAudio::tone(660.0, 30, 24_000, 0.2);
        let wav_path = dir.path().join("reply.wav");
        expected.write_wav_file(&wav_path).unwrap();
        let script = "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' '{\"path\":\"reply.wav\"}'\ndone\n";
        let program = write_executable(dir.path(), "path_sidecar.sh", script);
        let config = JsonLinesTtsConfig::new(&program)
            .with_cwd(dir.path())
            .with_timeout(Duration::from_secs(3));
        let tts = JsonLinesTts::spawn(config).unwrap();
        let audio = tts.synthesize("hello", &TtsOptions::default()).unwrap();
        assert_eq!(audio, expected);
        drop(tts);

        // Raw 24 kHz s16le base64 response.
        let raw: Vec<u8> = [1i16, -1, 300, -300]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let b64 = encode_base64(&raw);
        let script = format!(
            "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{{\"audio\":\"{}\"}}'\n",
            b64
        );
        let program = write_executable(dir.path(), "raw_sidecar.sh", &script);
        let tts = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&program)).unwrap();
        let audio = tts.synthesize("hi", &TtsOptions::default()).unwrap();
        assert_eq!(audio.sample_rate(), 24_000);
        assert_eq!(audio.samples(), &[1, -1, 300, -300]);
    }

    #[cfg(unix)]
    #[test]
    fn out_dir_protocol_writes_out_field_cleans_temp_file_and_handles_ok_false() {
        let dir = tempfile::tempdir().unwrap();
        let expected = PcmAudio::tone(440.0, 30, 24_000, 0.2);
        let wav_path = dir.path().join("voice.wav");
        expected.write_wav_file(&wav_path).unwrap();
        let capture = dir.path().join("requests.jsonl");
        let out_dir = dir.path().join("nested/out");
        let script = format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> \"{}\"\n  out=$(printf '%s\\n' \"$line\" | sed -n 's/.*\"out\":\"\\([^\"]*\\)\".*/\\1/p')\n  if [ -z \"$out\" ]; then printf '%s\\n' '{{\"ok\":false,\"error\":\"missing out\"}}'; continue; fi\n  cp \"{}\" \"$out\"\n  printf '%s\\n' '{{\"ok\":true}}'\ndone\n",
            capture.display(),
            wav_path.display()
        );
        let program = write_executable(dir.path(), "cilla_like.sh", &script);
        let config = JsonLinesTtsConfig::new(&program)
            .with_out_dir(&out_dir)
            .with_timeout(Duration::from_secs(3));
        let tts = JsonLinesTts::spawn(config).unwrap();
        assert!(out_dir.is_dir());
        let audio = tts.synthesize("سلام", &TtsOptions::default()).unwrap();
        assert_eq!(audio, expected);
        assert!(tts.is_running());
        let lines: Vec<String> = std::fs::read_to_string(&capture)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len(), 1);
        let req: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(req["text"], "سلام");
        assert!(req["id"].is_u64());
        let out = req["out"].as_str().unwrap();
        assert!(Path::new(out).is_absolute());
        assert!(out.starts_with(&out_dir.to_string_lossy().to_string()));
        // Temporary out WAV is removed after it is read.
        let leftovers = std::fs::read_dir(&out_dir).unwrap().count();
        assert_eq!(leftovers, 0);
        drop(tts);
    }

    #[cfg(unix)]
    #[test]
    fn ok_false_response_is_reported_and_keeps_sidecar_alive() {
        let dir = tempfile::tempdir().unwrap();
        let script = "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' '{\"ok\":false,\"error\":\"boom\"}'\ndone\n";
        let program = write_executable(dir.path(), "fail_ok.sh", script);
        let tts = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&program)).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Tts(_)), "{err:?}");
        assert!(err.to_string().contains("boom"));
        assert!(tts.is_running());
        drop(tts);
    }

    #[cfg(unix)]
    #[test]
    fn missing_binary_and_missing_model_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-sidecar");
        let err = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&missing)).unwrap_err();
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("binary not found"));

        let script = write_executable(dir.path(), "ok.sh", "#!/bin/sh\nexec cat\n");
        let config =
            JsonLinesTtsConfig::new(&script).with_model_path(dir.path().join("missing-model.pt"));
        let err = JsonLinesTts::spawn(config).unwrap_err();
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("model not found"));
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_sidecar_and_leaves_no_orphan() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("child.pid");
        let script = format!(
            "#!/bin/sh\necho $$ > \"{}\"\nIFS= read -r line\nexec sleep 30\n",
            pidfile.display()
        );
        let program = write_executable(dir.path(), "hang.sh", &script);
        let config = JsonLinesTtsConfig::new(&program).with_timeout(Duration::from_millis(120));
        let tts = JsonLinesTts::spawn(config).unwrap();
        let started = Instant::now();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Timeout(_)), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(!process_alive(pid), "timed-out sidecar {pid} still alive");
        assert!(!tts.is_running());
        // Later calls fail cleanly instead of hanging.
        let err = tts.synthesize("again", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Process(_)), "{err:?}");
    }

    #[cfg(unix)]
    #[test]
    fn drop_kills_idle_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("idle.pid");
        let script = format!(
            "#!/bin/sh\necho $$ > \"{}\"\nexec sleep 30\n",
            pidfile.display()
        );
        let program = write_executable(dir.path(), "idle.sh", &script);
        let tts = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&program)).unwrap();
        // Wait for the script to write its pid.
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid: u32 = loop {
            if let Ok(text) = std::fs::read_to_string(&pidfile) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    break pid;
                }
            }
            assert!(Instant::now() < deadline, "pidfile not written");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(tts.pid(), Some(pid));
        drop(tts);
        assert!(
            !process_alive(pid),
            "idle sidecar {pid} still alive after drop"
        );
    }

    #[cfg(unix)]
    #[test]
    fn error_responses_malformed_json_and_early_exit() {
        let dir = tempfile::tempdir().unwrap();
        let error_script = "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' '{\"error\":\"missing cilla model\"}'\ndone\n";
        let program = write_executable(dir.path(), "error.sh", error_script);
        let tts = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&program)).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Tts(_)), "{err:?}");
        assert!(err.to_string().contains("missing cilla model"));
        // Sidecar stays usable after an error response.
        assert!(tts.is_running());
        drop(tts);

        let bad_script = "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' 'not json'\n";
        let program = write_executable(dir.path(), "bad.sh", bad_script);
        let tts = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&program)).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Tts(_)), "{err:?}");
        assert!(err.to_string().contains("invalid JSON"));
        drop(tts);

        let exit_script = "#!/bin/sh\nIFS= read -r line\nexit 2\n";
        let program = write_executable(dir.path(), "exit.sh", exit_script);
        let tts = JsonLinesTts::spawn(JsonLinesTtsConfig::new(&program)).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Process(_)), "{err:?}");
        assert!(!tts.is_running());
        drop(tts);

        let missing_audio = "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{\"audio_path\":\"/no/such/file.wav\"}'\n";
        let program = write_executable(dir.path(), "noaudio.sh", missing_audio);
        let tts = JsonLinesTts::spawn(
            JsonLinesTtsConfig::new(&program).with_timeout(Duration::from_secs(2)),
        )
        .unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Tts(_)), "{err:?}");
        assert!(err.to_string().contains("cannot read TTS audio path"));
        drop(tts);

        let empty_script =
            "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{\"text\":\"no audio\"}'\n";
        let program = write_executable(dir.path(), "empty.sh", empty_script);
        let tts = JsonLinesTts::spawn(
            JsonLinesTtsConfig::new(&program).with_timeout(Duration::from_secs(2)),
        )
        .unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(err.to_string().contains("no audio payload"));
    }

    #[test]
    fn decode_audio_handles_empty_and_odd_payloads() {
        assert!(decode_audio_bytes(&[], 24_000).is_err());
        assert!(decode_audio_bytes(&[1, 2, 3], 24_000).is_err());
        let audio = decode_audio_bytes(&[0, 0, 1, 2], 16_000).unwrap();
        assert_eq!(audio.sample_rate(), 16_000);
        assert_eq!(audio.samples(), &[0, 0x0201]);
    }
}
