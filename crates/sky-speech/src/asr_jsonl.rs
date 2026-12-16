//! Supervised JSON-lines ASR sidecar (Hinata/faster-whisper protocol).
//!
//! Protocol (one JSON object per line):
//! request:  {"id":1,"wav":"/tmp/a.wav","langs":"en,fa","beam":1}
//! response: {"id":1,"ok":true,"text":"...","lang":"fa","ms":283}
//! error:    {"id":1,"ok":false,"error":"..."}
//!
//! One persistent child process is supervised: the temp WAV is removed after
//! every call (including timeouts/errors), timeouts kill+wait the child, and
//! Drop joins the stdout reader after reaping the process (no orphans).

use crate::asr::{AsrEngine, AsrOptions, AsrResult, TempWav};
use crate::error::SpeechError;
use crate::pcm::PcmAudio;
use serde_json::{Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct JsonLinesAsrConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub model_path: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub timeout: Duration,
    pub name: String,
}

impl JsonLinesAsrConfig {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            model_path: None,
            cwd: None,
            timeout: Duration::from_secs(30),
            name: "json-lines-asr".into(),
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

pub struct JsonLinesAsr {
    config: JsonLinesAsrConfig,
    pid: u32,
    session: Mutex<Option<Session>>,
    name: String,
}

impl std::fmt::Debug for JsonLinesAsr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonLinesAsr")
            .field("config", &self.config)
            .field("name", &self.name)
            .finish()
    }
}

fn request_line(id: u64, wav: &Path, options: &AsrOptions) -> String {
    let mut map = Map::new();
    map.insert("id".into(), Value::Number(id.into()));
    map.insert(
        "wav".into(),
        Value::String(wav.to_string_lossy().into_owned()),
    );
    let langs = options.effective_language().unwrap_or("auto");
    map.insert("langs".into(), Value::String(langs.to_string()));
    map.insert(
        "beam".into(),
        Value::Number(options.beam_size.max(1).into()),
    );
    serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".into())
}

fn parse_response(
    line: &str,
    request_id: u64,
    options: &AsrOptions,
) -> Result<Option<(String, Option<String>)>, SpeechError> {
    let value: Value = serde_json::from_str(line)
        .map_err(|e| SpeechError::Asr(format!("invalid JSON from ASR sidecar: {e}")))?;
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        if id != request_id {
            return Ok(None);
        }
    }
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let msg = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("sidecar reported ok=false");
        return Err(SpeechError::Asr(format!("ASR sidecar error: {msg}")));
    }
    if let Some(err) = value.get("error") {
        let msg = err
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(SpeechError::Asr(format!("ASR sidecar error: {msg}")));
    }
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| SpeechError::Asr("ASR response missing string 'text'".into()))?
        .trim()
        .to_string();
    let language = value
        .get("lang")
        .or_else(|| value.get("language"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| options.effective_language().map(str::to_string));
    Ok(Some((text, language)))
}

enum ReadOutcome {
    Line {
        text: String,
        language: Option<String>,
    },
    Timeout,
    Closed,
    WriteError(String),
    ReadError(String),
    ReplyError(SpeechError),
}

impl JsonLinesAsr {
    pub fn spawn(config: JsonLinesAsrConfig) -> Result<Self, SpeechError> {
        if let Some(model) = &config.model_path {
            if !model.exists() {
                return Err(SpeechError::Unavailable(format!(
                    "ASR model not found: {}",
                    model.display()
                )));
            }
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
                    "ASR binary not found: {}",
                    config.program.display()
                ))
            } else {
                SpeechError::Process(format!(
                    "failed to spawn ASR sidecar {}: {e}",
                    config.program.display()
                ))
            }
        })?;
        let pid = child.id();
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SpeechError::Process("ASR sidecar has no stdin pipe".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SpeechError::Process(
                "ASR sidecar has no stdout pipe".into(),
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

    pub fn config(&self) -> &JsonLinesAsrConfig {
        &self.config
    }

    fn terminate(&self) {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut session) = guard.take() {
            session.shutdown();
        }
    }
}

impl AsrEngine for JsonLinesAsr {
    fn transcribe(&self, audio: &PcmAudio, options: &AsrOptions) -> Result<AsrResult, SpeechError> {
        let started = Instant::now();
        let wav = TempWav::create(audio)?;
        let seq = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let request_id = seq + 1;
        let line = request_line(request_id, wav.path(), options);
        let deadline = started + self.config.timeout;
        let outcome = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.as_mut() else {
                return Err(SpeechError::Process("ASR sidecar is not running".into()));
            };
            let Some(stdin) = session.stdin.as_mut() else {
                return Err(SpeechError::Process("ASR sidecar stdin is closed".into()));
            };
            match stdin
                .write_all(line.as_bytes())
                .and_then(|_| stdin.write_all(b"\n"))
                .and_then(|_| stdin.flush())
            {
                Err(e) => ReadOutcome::WriteError(format!("failed to write to ASR sidecar: {e}")),
                Ok(()) => loop {
                    let now = Instant::now();
                    if now >= deadline {
                        break ReadOutcome::Timeout;
                    }
                    match session.lines.recv_timeout(deadline - now) {
                        Ok(Ok(resp)) => match parse_response(&resp, request_id, options) {
                            Ok(Some((text, language))) => {
                                break ReadOutcome::Line { text, language }
                            }
                            Ok(None) => continue,
                            Err(error) => break ReadOutcome::ReplyError(error),
                        },
                        Ok(Err(e)) => {
                            break ReadOutcome::ReadError(format!("ASR sidecar read error: {e}"))
                        }
                        Err(RecvTimeoutError::Timeout) => break ReadOutcome::Timeout,
                        Err(RecvTimeoutError::Disconnected) => break ReadOutcome::Closed,
                    }
                },
            }
        };
        let result = match outcome {
            ReadOutcome::Line { text, language } => Ok(AsrResult {
                text,
                language,
                latency_ms: started.elapsed().as_millis() as u64,
            }),
            ReadOutcome::Timeout => {
                self.terminate();
                Err(SpeechError::Timeout(format!(
                    "ASR sidecar timed out after {} ms",
                    self.config.timeout.as_millis()
                )))
            }
            ReadOutcome::Closed => {
                self.terminate();
                Err(SpeechError::Process(
                    "ASR sidecar exited before responding".into(),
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
            ReadOutcome::ReplyError(error) => Err(error),
        };
        // Remove the temp WAV after the sidecar has responded/timed out.
        drop(wav);
        result
    }

    fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for JsonLinesAsr {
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
    use std::path::PathBuf;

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

    fn audio() -> PcmAudio {
        PcmAudio::tone(440.0, 40, 16_000, 0.3)
    }

    #[cfg(unix)]
    #[test]
    fn protocol_preserves_zwnj_cleans_temp_wav_and_drops_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("requests.jsonl");
        let saved = dir.path().join("received.wav");
        let script = format!(
            r#"#!/bin/sh
[ "$1" = "--serve" ] || exit 2
[ "$2" = "--model" ] || exit 3
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{}"
  wav=$(printf '%s\n' "$line" | sed -n 's/.*"wav":"\([^"]*\)".*/\1/p')
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  [ -s "$wav" ] || exit 4
  cp "$wav" "{}"
  printf '{{"id":%s,"ok":true,"text":"اسکرول down","lang":"fa","ms":12}}\n' "$id"
done
"#,
            capture.display(),
            saved.display()
        );
        let program = write_executable(dir.path(), "whisper_sidecar.sh", &script);
        let model = dir.path().join("model_dir");
        std::fs::create_dir_all(&model).unwrap();
        let config = JsonLinesAsrConfig::new(&program)
            .with_args(vec![
                "--serve".into(),
                "--model".into(),
                "large-v3-turbo".into(),
            ])
            .with_model_path(&model)
            .with_timeout(Duration::from_secs(3))
            .with_name("whisper-jsonl");
        let asr = JsonLinesAsr::spawn(config).unwrap();
        assert_eq!(asr.name(), "whisper-jsonl");
        assert!(asr.is_running());
        let pid = asr.pid().unwrap();
        assert!(process_alive(pid));

        let opts = AsrOptions {
            language: Some("fa".into()),
            hotwords: vec!["sky".into()],
            beam_size: 1,
        };
        let input = audio();
        let result = asr.transcribe(&input, &opts).unwrap();
        assert_eq!(result.text, "اسکرول down");
        assert_eq!(result.language.as_deref(), Some("fa"));
        let saved_audio = PcmAudio::read_wav_file(&saved).unwrap();
        assert_eq!(saved_audio, input);

        let result2 = asr.transcribe(&input, &AsrOptions::default()).unwrap();
        assert_eq!(result2.text, "اسکرول down");
        assert_eq!(result2.language.as_deref(), Some("fa"));

        let lines: Vec<String> = std::fs::read_to_string(&capture)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len(), 2);
        let req1: Value = serde_json::from_str(&lines[0]).unwrap();
        assert!(req1["id"].is_u64());
        assert_eq!(req1["langs"], "fa");
        assert_eq!(req1["beam"], 1);
        assert!(req1["wav"].as_str().unwrap().ends_with(".wav"));
        let req2: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(req2["langs"], "auto");
        assert_eq!(req2["beam"], 1);

        // Temp WAVs are removed after each call.
        for line in &lines {
            let req: Value = serde_json::from_str(line).unwrap();
            let wav = req["wav"].as_str().unwrap();
            assert!(!Path::new(wav).exists(), "temp WAV {wav} not cleaned");
        }

        drop(asr);
        assert!(
            !process_alive(pid),
            "ASR sidecar {pid} still alive after drop"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stale_id_lines_are_skipped_until_matching_response() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":999,"ok":true,"text":"stale","lang":"en","ms":1}\n'
  printf '{"id":%s,"ok":true,"text":"fresh","lang":"en","ms":1}\n' "$id"
done
"#;
        let program = write_executable(dir.path(), "stale.sh", script);
        let asr = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&program)).unwrap();
        let result = asr
            .transcribe(
                &audio(),
                &AsrOptions {
                    language: Some("en".into()),
                    beam_size: 3,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(result.text, "fresh");
        assert_eq!(result.language.as_deref(), Some("en"));
        drop(asr);
    }

    #[cfg(unix)]
    #[test]
    fn beam_size_is_sent_to_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("req.jsonl");
        let script = format!(
            "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' \"$line\" >> \"{}\"\nid=$(printf '%s\\n' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\nprintf '{{\"id\":%s,\"ok\":true,\"text\":\"ok\",\"lang\":\"en\",\"ms\":1}}\\n' \"$id\"\n",
            capture.display()
        );
        let program = write_executable(dir.path(), "beam.sh", &script);
        let asr = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&program)).unwrap();
        let result = asr
            .transcribe(
                &audio(),
                &AsrOptions {
                    beam_size: 5,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(result.text, "ok");
        let req: Value = serde_json::from_str(
            std::fs::read_to_string(&capture)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(req["beam"], 5);
        drop(asr);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_sidecar_reaps_and_cleans_temp_wav() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("child.pid");
        let capture = dir.path().join("request.jsonl");
        let script = format!(
            "#!/bin/sh\necho $$ > \"{}\"\nIFS= read -r line\nprintf '%s\\n' \"$line\" >> \"{}\"\nexec sleep 30\n",
            pidfile.display(),
            capture.display()
        );
        let program = write_executable(dir.path(), "hang.sh", &script);
        let config = JsonLinesAsrConfig::new(&program).with_timeout(Duration::from_millis(120));
        let asr = JsonLinesAsr::spawn(config).unwrap();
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
        assert!(
            !process_alive(pid),
            "timed-out ASR sidecar {pid} still alive"
        );
        assert!(!asr.is_running());
        let line = std::fs::read_to_string(&capture).unwrap();
        let req: Value = serde_json::from_str(line.trim()).unwrap();
        let wav = req["wav"].as_str().unwrap();
        assert!(
            !Path::new(wav).exists(),
            "temp WAV {wav} not cleaned on timeout"
        );
        // Later calls fail cleanly instead of hanging.
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Process(_)), "{err:?}");
    }

    #[cfg(unix)]
    #[test]
    fn missing_binary_and_missing_model_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-asr-sidecar");
        let err = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&missing)).unwrap_err();
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("binary not found"));

        let script = write_executable(dir.path(), "ok.sh", "#!/bin/sh\nexec cat\n");
        let config =
            JsonLinesAsrConfig::new(&script).with_model_path(dir.path().join("missing-model.bin"));
        let err = JsonLinesAsr::spawn(config).unwrap_err();
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("model not found"));
    }

    #[cfg(unix)]
    #[test]
    fn error_responses_malformed_json_and_early_exit() {
        let dir = tempfile::tempdir().unwrap();
        let error_script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"ok":false,"error":"model not loaded"}\n' "$id"
done
"#;
        let program = write_executable(dir.path(), "error.sh", error_script);
        let asr = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&program)).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Asr(_)), "{err:?}");
        assert!(err.to_string().contains("model not loaded"));
        // Sidecar stays usable after an error response.
        assert!(asr.is_running());
        drop(asr);

        let bad_script = "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' 'not json'\n";
        let program = write_executable(dir.path(), "bad.sh", bad_script);
        let asr = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&program)).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Asr(_)), "{err:?}");
        assert!(err.to_string().contains("invalid JSON"));
        drop(asr);

        let exit_script = "#!/bin/sh\nIFS= read -r line\nexit 2\n";
        let program = write_executable(dir.path(), "exit.sh", exit_script);
        let asr = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&program)).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Process(_)), "{err:?}");
        assert!(!asr.is_running());
        drop(asr);

        let missing_text = r#"#!/bin/sh
IFS= read -r line
id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
printf '{"id":%s,"ok":true,"lang":"en"}\n' "$id"
"#;
        let program = write_executable(dir.path(), "notext.sh", missing_text);
        let asr = JsonLinesAsr::spawn(JsonLinesAsrConfig::new(&program)).unwrap();
        let err = asr
            .transcribe(&audio(), &AsrOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Asr(_)), "{err:?}");
        assert!(err.to_string().contains("missing string 'text'"));
        drop(asr);
    }
}
