//! Speech engine configuration and factory.
//!
//! Builds `AsrEngine`, `TtsRouter`, `SpeechPipeline`, and `SpeechQueue` from
//! explicit config structs or `SKY_SPEECH_*` environment variables. No
//! machine-specific program, model, or cache paths are hardcoded: missing
//! required configuration fails with an explicit `SpeechError::Config` naming
//! the variable, and missing programs/models fail at build time with
//! `SpeechError::Unavailable`.
//!
//! Environment variables:
//! - ASR: `SKY_SPEECH_ASR_ENGINE` (`whisper-cli` default | `http`),
//!   `SKY_SPEECH_WHISPER_PROGRAM`, `SKY_SPEECH_WHISPER_MODEL`,
//!   `SKY_SPEECH_WHISPER_ARGS`, `SKY_SPEECH_WHISPER_TIMEOUT_MS`,
//!   `SKY_SPEECH_ASR_URL`, `SKY_SPEECH_ASR_MODEL`,
//!   `SKY_SPEECH_ASR_TIMEOUT_MS`.
//! - TTS: `{SKY_SPEECH_TTS_EN,SKY_SPEECH_TTS_FA}_ENGINE` (`http` default for
//!   EN, `jsonl` default for FA) plus `_URL`, `_VOICE`, `_MODEL`, `_PROGRAM`,
//!   `_ARGS`, `_CWD`, `_TIMEOUT_MS`, `_RAW_SAMPLE_RATE`, `_OUT_DIR`.

use crate::asr::{AsrEngine, AsrOptions, HttpAsr, WhisperCliAsr};
use crate::audio::Playback;
use crate::endpointer::EndpointerConfig;
use crate::error::SpeechError;
use crate::pcm::TTS_SAMPLE_RATE;
use crate::pipeline::SpeechPipeline;
use crate::queue::SpeechQueue;
use crate::tts::{TtsEngine, TtsOptions, TtsRouter};
use crate::tts_http::HttpTts;
use crate::tts_jsonl::{JsonLinesTts, JsonLinesTtsConfig};
use sky_core::Session;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const ENV_ASR_ENGINE: &str = "SKY_SPEECH_ASR_ENGINE";
pub const ENV_WHISPER_PROGRAM: &str = "SKY_SPEECH_WHISPER_PROGRAM";
pub const ENV_WHISPER_MODEL: &str = "SKY_SPEECH_WHISPER_MODEL";
pub const ENV_WHISPER_ARGS: &str = "SKY_SPEECH_WHISPER_ARGS";
pub const ENV_WHISPER_TIMEOUT_MS: &str = "SKY_SPEECH_WHISPER_TIMEOUT_MS";
pub const ENV_ASR_URL: &str = "SKY_SPEECH_ASR_URL";
pub const ENV_ASR_MODEL: &str = "SKY_SPEECH_ASR_MODEL";
pub const ENV_ASR_TIMEOUT_MS: &str = "SKY_SPEECH_ASR_TIMEOUT_MS";
pub const ENV_TTS_EN_PREFIX: &str = "SKY_SPEECH_TTS_EN";
pub const ENV_TTS_FA_PREFIX: &str = "SKY_SPEECH_TTS_FA";

pub const DEFAULT_HTTP_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_WHISPER_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsrEngineConfig {
    WhisperCli {
        program: PathBuf,
        model: PathBuf,
        args: Vec<String>,
        timeout: Duration,
    },
    Http {
        url: String,
        model: Option<String>,
        timeout: Duration,
    },
}

impl AsrEngineConfig {
    pub fn whisper_cli(program: impl Into<PathBuf>, model: impl Into<PathBuf>) -> Self {
        Self::WhisperCli {
            program: program.into(),
            model: model.into(),
            args: Vec::new(),
            timeout: Duration::from_millis(DEFAULT_WHISPER_TIMEOUT_MS),
        }
    }

    pub fn http(url: impl Into<String>) -> Self {
        Self::Http {
            url: url.into(),
            model: None,
            timeout: Duration::from_millis(DEFAULT_HTTP_TIMEOUT_MS),
        }
    }

    pub fn build(&self) -> Result<Arc<dyn AsrEngine>, SpeechError> {
        match self {
            AsrEngineConfig::WhisperCli {
                program,
                model,
                args,
                timeout,
            } => {
                let program = resolve_program(program)?;
                if !model.is_file() {
                    return Err(SpeechError::Unavailable(format!(
                        "whisper model not found: {}",
                        model.display()
                    )));
                }
                Ok(Arc::new(
                    WhisperCliAsr::new(program, model.clone())
                        .with_extra_args(args.clone())
                        .with_timeout(*timeout),
                ))
            }
            AsrEngineConfig::Http {
                url,
                model,
                timeout,
            } => {
                let mut asr = HttpAsr::new(url.clone())?.with_timeout(*timeout);
                if let Some(model) = model {
                    asr = asr.with_model(model.clone());
                }
                Ok(Arc::new(asr))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsEngineConfig {
    Http {
        url: String,
        voice: Option<String>,
        model: Option<String>,
        timeout: Duration,
    },
    JsonLines {
        program: PathBuf,
        args: Vec<String>,
        model_path: Option<PathBuf>,
        cwd: Option<PathBuf>,
        timeout: Duration,
        raw_sample_rate: u32,
        out_dir: Option<PathBuf>,
    },
}

impl TtsEngineConfig {
    pub fn http(url: impl Into<String>) -> Self {
        Self::Http {
            url: url.into(),
            voice: None,
            model: None,
            timeout: Duration::from_millis(DEFAULT_HTTP_TIMEOUT_MS),
        }
    }

    pub fn jsonl(program: impl Into<PathBuf>) -> Self {
        Self::JsonLines {
            program: program.into(),
            args: Vec::new(),
            model_path: None,
            cwd: None,
            timeout: Duration::from_millis(DEFAULT_HTTP_TIMEOUT_MS),
            raw_sample_rate: TTS_SAMPLE_RATE,
            out_dir: None,
        }
    }

    /// Spawn the JSON-lines sidecar if this is a sidecar configuration.
    /// Callers that need the child PID/lifecycle handle can keep it directly.
    pub fn spawn_jsonl(&self) -> Result<Option<JsonLinesTts>, SpeechError> {
        let TtsEngineConfig::JsonLines {
            program,
            args,
            model_path,
            cwd,
            timeout,
            raw_sample_rate,
            out_dir,
        } = self
        else {
            return Ok(None);
        };
        let program = resolve_program(program)?;
        let mut config = JsonLinesTtsConfig::new(program)
            .with_args(args.clone())
            .with_timeout(*timeout)
            .with_raw_sample_rate(*raw_sample_rate);
        if let Some(model_path) = model_path {
            config = config.with_model_path(model_path.clone());
        }
        if let Some(cwd) = cwd {
            config = config.with_cwd(cwd.clone());
        }
        if let Some(out_dir) = out_dir {
            config = config.with_out_dir(out_dir.clone());
        }
        Ok(Some(JsonLinesTts::spawn(config)?))
    }

    pub fn build(&self) -> Result<Arc<dyn TtsEngine>, SpeechError> {
        match self {
            TtsEngineConfig::Http {
                url,
                voice,
                model,
                timeout,
            } => {
                let mut tts = HttpTts::new(url.clone())?.with_timeout(*timeout);
                if let Some(voice) = voice {
                    tts = tts.with_voice(voice.clone());
                }
                if let Some(model) = model {
                    tts = tts.with_model(model.clone());
                }
                Ok(Arc::new(tts))
            }
            TtsEngineConfig::JsonLines { .. } => {
                let tts = self.spawn_jsonl()?.ok_or_else(|| {
                    SpeechError::Config("expected a JSON-lines TTS configuration".into())
                })?;
                Ok(Arc::new(tts))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechEnginesConfig {
    pub asr: AsrEngineConfig,
    pub tts_en: TtsEngineConfig,
    pub tts_fa: TtsEngineConfig,
}

impl SpeechEnginesConfig {
    /// Read the `SKY_SPEECH_*` environment variables.
    pub fn from_env() -> Result<Self, SpeechError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Testable environment reader (no process-global env mutation).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SpeechError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| {
            lookup(key)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };

        let asr_engine = get(ENV_ASR_ENGINE).unwrap_or_else(|| "whisper-cli".into());
        let asr = match asr_engine.to_ascii_lowercase().as_str() {
            "whisper-cli" | "whisper" => AsrEngineConfig::WhisperCli {
                program: PathBuf::from(required(&get, ENV_WHISPER_PROGRAM)?),
                model: PathBuf::from(required(&get, ENV_WHISPER_MODEL)?),
                args: parse_args(&get, ENV_WHISPER_ARGS)?,
                timeout: parse_timeout(&get, ENV_WHISPER_TIMEOUT_MS, DEFAULT_WHISPER_TIMEOUT_MS)?,
            },
            "http" => AsrEngineConfig::Http {
                url: required(&get, ENV_ASR_URL)?,
                model: get(ENV_ASR_MODEL),
                timeout: parse_timeout(&get, ENV_ASR_TIMEOUT_MS, DEFAULT_HTTP_TIMEOUT_MS)?,
            },
            _ => {
                return Err(SpeechError::Config(format!(
                    "{ENV_ASR_ENGINE} must be \"whisper-cli\" or \"http\", got {asr_engine:?}"
                )))
            }
        };

        let tts_en = parse_tts(&get, ENV_TTS_EN_PREFIX, "http")?;
        let tts_fa = parse_tts(&get, ENV_TTS_FA_PREFIX, "jsonl")?;

        Ok(Self {
            asr,
            tts_en,
            tts_fa,
        })
    }

    pub fn build(&self) -> Result<SpeechEngines, SpeechError> {
        let asr = self.asr.build()?;
        let en = self.tts_en.build()?;
        let fa = self.tts_fa.build()?;
        Ok(SpeechEngines {
            asr,
            tts: Arc::new(TtsRouter::new(en, fa)),
        })
    }

    pub fn build_from_env() -> Result<SpeechEngines, SpeechError> {
        Self::from_env()?.build()
    }
}

pub struct SpeechEngines {
    pub asr: Arc<dyn AsrEngine>,
    pub tts: Arc<TtsRouter>,
}

impl std::fmt::Debug for SpeechEngines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechEngines")
            .field("asr", &self.asr.name())
            .field("tts_en", &self.tts.en_engine().name())
            .field("tts_fa", &self.tts.fa_engine().name())
            .finish()
    }
}

impl SpeechEngines {
    pub fn asr_name(&self) -> &str {
        self.asr.name()
    }

    pub fn en_tts_name(&self) -> &str {
        self.tts.en_engine().name()
    }

    pub fn fa_tts_name(&self) -> &str {
        self.tts.fa_engine().name()
    }

    /// Build a `SpeechQueue` routed through the EN/FA TTS router.
    pub fn queue(
        &self,
        playback: Arc<dyn Playback>,
        options: TtsOptions,
        session: Session,
    ) -> SpeechQueue {
        let engine: Arc<dyn TtsEngine> = self.tts.clone();
        SpeechQueue::new(engine, playback, options, session)
    }

    /// Build an ASR pipeline sharing the configured engine's session.
    pub fn pipeline(
        &self,
        options: AsrOptions,
        config: EndpointerConfig,
        session: Session,
    ) -> SpeechPipeline {
        SpeechPipeline::new(Arc::clone(&self.asr), options, config, session)
    }
}

fn tts_key(prefix: &str, suffix: &str) -> String {
    format!("{prefix}_{suffix}")
}

fn required<F>(get: &F, key: &str) -> Result<String, SpeechError>
where
    F: Fn(&str) -> Option<String>,
{
    get(key).ok_or_else(|| SpeechError::Config(format!("{key} is required")))
}

fn parse_timeout<F>(get: &F, key: &str, default_ms: u64) -> Result<Duration, SpeechError>
where
    F: Fn(&str) -> Option<String>,
{
    let Some(raw) = get(key) else {
        return Ok(Duration::from_millis(default_ms));
    };
    let ms: u64 = raw.parse().map_err(|_| {
        SpeechError::Config(format!(
            "{key} must be a positive integer in milliseconds, got {raw:?}"
        ))
    })?;
    if ms == 0 {
        return Err(SpeechError::Config(format!(
            "{key} must be > 0, got {raw:?}"
        )));
    }
    Ok(Duration::from_millis(ms))
}

fn parse_args<F>(get: &F, key: &str) -> Result<Vec<String>, SpeechError>
where
    F: Fn(&str) -> Option<String>,
{
    match get(key) {
        None => Ok(Vec::new()),
        Some(raw) => {
            split_shell_words(&raw).map_err(|error| SpeechError::Config(format!("{key}: {error}")))
        }
    }
}

fn parse_sample_rate<F>(get: &F, key: &str) -> Result<u32, SpeechError>
where
    F: Fn(&str) -> Option<String>,
{
    let Some(raw) = get(key) else {
        return Ok(TTS_SAMPLE_RATE);
    };
    let rate: u32 = raw.parse().map_err(|_| {
        SpeechError::Config(format!("{key} must be an integer sample rate, got {raw:?}"))
    })?;
    if rate == 0 || rate > 192_000 {
        return Err(SpeechError::Config(format!(
            "{key} must be in 1..=192000, got {rate}"
        )));
    }
    Ok(rate)
}

fn parse_tts<F>(get: &F, prefix: &str, default_engine: &str) -> Result<TtsEngineConfig, SpeechError>
where
    F: Fn(&str) -> Option<String>,
{
    let engine_key = tts_key(prefix, "ENGINE");
    let engine = get(&engine_key).unwrap_or_else(|| default_engine.into());
    match engine.to_ascii_lowercase().as_str() {
        "http" => {
            let url_key = tts_key(prefix, "URL");
            let voice_key = tts_key(prefix, "VOICE");
            let model_key = tts_key(prefix, "MODEL");
            let timeout_key = tts_key(prefix, "TIMEOUT_MS");
            Ok(TtsEngineConfig::Http {
                url: required(get, &url_key)?,
                voice: get(&voice_key),
                model: get(&model_key),
                timeout: parse_timeout(get, &timeout_key, DEFAULT_HTTP_TIMEOUT_MS)?,
            })
        }
        "jsonl" | "json-lines" | "json_lines" => {
            let program_key = tts_key(prefix, "PROGRAM");
            let args_key = tts_key(prefix, "ARGS");
            let model_key = tts_key(prefix, "MODEL");
            let cwd_key = tts_key(prefix, "CWD");
            let timeout_key = tts_key(prefix, "TIMEOUT_MS");
            let rate_key = tts_key(prefix, "RAW_SAMPLE_RATE");
            let out_key = tts_key(prefix, "OUT_DIR");
            Ok(TtsEngineConfig::JsonLines {
                program: PathBuf::from(required(get, &program_key)?),
                args: parse_args(get, &args_key)?,
                model_path: get(&model_key).map(PathBuf::from),
                cwd: get(&cwd_key).map(PathBuf::from),
                timeout: parse_timeout(get, &timeout_key, DEFAULT_HTTP_TIMEOUT_MS)?,
                raw_sample_rate: parse_sample_rate(get, &rate_key)?,
                out_dir: get(&out_key).map(PathBuf::from),
            })
        }
        _ => Err(SpeechError::Config(format!(
            "{engine_key} must be \"http\" or \"jsonl\", got {engine:?}"
        ))),
    }
}

fn split_shell_words(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q == '"' {
                    match chars.next() {
                        Some(next) => current.push(next),
                        None => return Err("trailing backslash".into()),
                    }
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                c if c.is_whitespace() => {
                    if in_word {
                        out.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                }
                '\'' | '"' => {
                    quote = Some(ch);
                    in_word = true;
                }
                '\\' => match chars.next() {
                    Some(next) => {
                        current.push(next);
                        in_word = true;
                    }
                    None => return Err("trailing backslash".into()),
                },
                c => {
                    current.push(c);
                    in_word = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err("unterminated quote".into());
    }
    if in_word {
        out.push(current);
    }
    Ok(out)
}

fn resolve_program(program: &Path) -> Result<PathBuf, SpeechError> {
    if program.as_os_str().is_empty() {
        return Err(SpeechError::Config("speech program path is empty".into()));
    }
    let direct = program.components().count() > 1 || program.is_absolute();
    if direct {
        if program.is_file() {
            return Ok(program.to_path_buf());
        }
        return Err(SpeechError::Unavailable(format!(
            "speech program not found: {}",
            program.display()
        )));
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(program);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(SpeechError::Unavailable(format!(
        "speech program not found on PATH: {}",
        program.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::FakeAsr;
    use crate::audio::FakePlayback;
    use crate::test_support::{ResponseSpec, TestServer};
    use crate::tts::FakeTts;
    use std::collections::HashMap;
    use std::time::Instant;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |key| map.get(key).cloned()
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

    #[test]
    fn missing_required_env_errors_name_the_variable() {
        let err = SpeechEnginesConfig::from_lookup(lookup(&[])).unwrap_err();
        assert!(matches!(err, SpeechError::Config(_)), "{err:?}");
        assert!(err.to_string().contains(ENV_WHISPER_PROGRAM), "{err}");

        let err = SpeechEnginesConfig::from_lookup(lookup(&[
            (ENV_WHISPER_PROGRAM, "/bin/echo"),
            (ENV_WHISPER_MODEL, "/tmp/model.bin"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("SKY_SPEECH_TTS_EN_URL"), "{err}");

        let err = SpeechEnginesConfig::from_lookup(lookup(&[
            (ENV_ASR_ENGINE, "http"),
            (ENV_TTS_EN_PREFIX, "http"),
            (
                "SKY_SPEECH_TTS_EN_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains(ENV_ASR_URL), "{err}");

        let err = SpeechEnginesConfig::from_lookup(lookup(&[
            (ENV_ASR_ENGINE, "http"),
            (ENV_ASR_URL, "http://127.0.0.1:9/inference"),
            (
                "SKY_SPEECH_TTS_EN_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
        ]))
        .unwrap_err();
        assert!(
            err.to_string().contains("SKY_SPEECH_TTS_FA_PROGRAM"),
            "{err}"
        );
    }

    #[test]
    fn invalid_env_values_are_explicit_config_errors() {
        let err =
            SpeechEnginesConfig::from_lookup(lookup(&[(ENV_ASR_ENGINE, "bogus")])).unwrap_err();
        assert!(matches!(err, SpeechError::Config(_)), "{err:?}");
        assert!(err.to_string().contains(ENV_ASR_ENGINE), "{err}");

        let base = [
            (ENV_ASR_ENGINE, "http"),
            (ENV_ASR_URL, "http://127.0.0.1:9/inference"),
            (
                "SKY_SPEECH_TTS_EN_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
            ("SKY_SPEECH_TTS_FA_ENGINE", "http"),
            (
                "SKY_SPEECH_TTS_FA_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
        ];
        let mut pairs = base.to_vec();
        pairs.push((ENV_ASR_TIMEOUT_MS, "0"));
        let err = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap_err();
        assert!(err.to_string().contains(ENV_ASR_TIMEOUT_MS), "{err}");

        let mut pairs = base.to_vec();
        pairs.push(("SKY_SPEECH_TTS_EN_ENGINE", "bogus"));
        let err = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap_err();
        assert!(
            err.to_string().contains("SKY_SPEECH_TTS_EN_ENGINE"),
            "{err}"
        );

        let mut quoted = base.to_vec();
        quoted.retain(|(k, _)| *k != "SKY_SPEECH_TTS_EN_ENGINE");
        quoted.push(("SKY_SPEECH_TTS_EN_ENGINE", "jsonl"));
        quoted.push(("SKY_SPEECH_TTS_EN_PROGRAM", "/bin/echo"));
        quoted.push(("SKY_SPEECH_TTS_EN_ARGS", "--x \"unterminated"));
        let err = SpeechEnginesConfig::from_lookup(lookup(&quoted)).unwrap_err();
        assert!(err.to_string().contains("SKY_SPEECH_TTS_EN_ARGS"), "{err}");

        // Non-loopback HTTP endpoints are rejected at build time.
        let mut pairs = base.to_vec();
        pairs.retain(|(k, _)| *k != ENV_ASR_URL);
        pairs.push((ENV_ASR_URL, "http://example.com/inference"));
        let config = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap();
        let err = config.build().unwrap_err();
        assert!(matches!(err, SpeechError::Http(_)), "{err:?}");
    }

    #[test]
    fn shell_word_parser_handles_quotes_and_escapes() {
        assert_eq!(
            split_shell_words("  -ng  -t 4 --prompt \"hello world\" 'a b' c\\ d ").unwrap(),
            vec!["-ng", "-t", "4", "--prompt", "hello world", "a b", "c d"]
        );
        assert!(split_shell_words("\"unterminated").is_err());
        assert!(split_shell_words("trailing\\").is_err());
        assert!(split_shell_words("   ").unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn builds_whisper_cli_from_env_and_runs_script() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model.bin");
        std::fs::write(&model, b"fake model").unwrap();
        let script = write_executable(
            dir.path(),
            "fake-whisper.sh",
            "#!/bin/sh\n[ \"$1\" = \"-m\" ] || exit 2\necho 'whisper_init: ok'\necho '[00:00:00.000 --> 00:00:01.000] factory hello'\n",
        );
        let mut pairs = vec![
            (ENV_ASR_ENGINE, "whisper-cli"),
            (ENV_WHISPER_PROGRAM, script.to_str().unwrap()),
            (ENV_WHISPER_MODEL, model.to_str().unwrap()),
            (ENV_WHISPER_ARGS, "-ng -t 2"),
            (
                "SKY_SPEECH_TTS_EN_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
            ("SKY_SPEECH_TTS_FA_ENGINE", "http"),
            (
                "SKY_SPEECH_TTS_FA_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
        ];
        let config = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap();
        match &config.asr {
            AsrEngineConfig::WhisperCli { args, .. } => {
                assert_eq!(
                    args,
                    &vec!["-ng".to_string(), "-t".to_string(), "2".to_string()]
                );
            }
            other => panic!("unexpected config: {other:?}"),
        }
        let engines = config.build().unwrap();
        assert_eq!(engines.asr_name(), "whisper-cli");
        let audio = crate::pcm::PcmAudio::tone(440.0, 40, 16_000, 0.3);
        let result = engines
            .asr
            .transcribe(&audio, &AsrOptions::default())
            .unwrap();
        assert_eq!(result.text, "factory hello");

        // Missing binary/model are reported at build time without spawning.
        pairs[1] = (ENV_WHISPER_PROGRAM, "/no/such/whisper-cli");
        let config = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap();
        let err = config
            .asr
            .build()
            .err()
            .expect("missing whisper program must fail");
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("program not found"), "{err}");

        pairs[1] = (ENV_WHISPER_PROGRAM, script.to_str().unwrap());
        pairs[2] = (ENV_WHISPER_MODEL, "/no/such/model.bin");
        let config = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap();
        let err = config
            .asr
            .build()
            .err()
            .expect("missing whisper model must fail");
        assert!(matches!(err, SpeechError::Unavailable(_)), "{err:?}");
        assert!(err.to_string().contains("model not found"), "{err}");
    }

    #[test]
    fn builds_http_asr_and_tts_router_by_script() {
        let expected = crate::pcm::PcmAudio::tone(440.0, 30, 24_000, 0.2);
        let wav = expected.to_wav().unwrap();
        let en_server = TestServer::start(vec![ResponseSpec::ok_bytes("audio/wav", &wav)]);
        let fa_server = TestServer::start(vec![ResponseSpec::ok_bytes("audio/wav", &wav)]);
        let asr_server =
            TestServer::start(vec![ResponseSpec::ok_json(r#"{"text":"scroll down"}"#)]);
        let asr_url = asr_server.url("/v1/audio/transcriptions");
        let en_url = en_server.url("/v1/audio/speech");
        let fa_url = fa_server.url("/fa/speech");
        let pairs = vec![
            (ENV_ASR_ENGINE, "http"),
            (ENV_ASR_URL, asr_url.as_str()),
            (ENV_ASR_MODEL, "parakeet"),
            ("SKY_SPEECH_TTS_EN_ENGINE", "http"),
            ("SKY_SPEECH_TTS_EN_URL", en_url.as_str()),
            ("SKY_SPEECH_TTS_EN_MODEL", "kokoro"),
            ("SKY_SPEECH_TTS_EN_VOICE", "af_heart"),
            ("SKY_SPEECH_TTS_FA_ENGINE", "http"),
            ("SKY_SPEECH_TTS_FA_URL", fa_url.as_str()),
        ];
        let config = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap();
        let engines = config.build().unwrap();
        assert_eq!(engines.asr_name(), "http-asr");
        assert_eq!(engines.en_tts_name(), "http-tts");
        assert_eq!(engines.fa_tts_name(), "http-tts");

        let audio = crate::pcm::PcmAudio::tone(440.0, 40, 16_000, 0.3);
        let result = engines
            .asr
            .transcribe(
                &audio,
                &AsrOptions {
                    language: Some("en".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(result.text, "scroll down");
        let asr_reqs = asr_server.finish();
        assert_eq!(asr_reqs[0].path, "/v1/audio/transcriptions");
        let asr_body = String::from_utf8_lossy(&asr_reqs[0].body);
        assert!(asr_body.contains("parakeet"));

        let (lang, en_audio) = engines
            .tts
            .synthesize_routed("Hello there.", &TtsOptions::default())
            .unwrap();
        assert_eq!(lang, crate::tts::TtsLanguage::En);
        assert_eq!(en_audio, expected);
        let (lang, fa_audio) = engines
            .tts
            .synthesize_routed("سلام دنیا.", &TtsOptions::default())
            .unwrap();
        assert_eq!(lang, crate::tts::TtsLanguage::Fa);
        assert_eq!(fa_audio, expected);

        let en_reqs = en_server.finish();
        assert_eq!(en_reqs.len(), 1);
        assert_eq!(en_reqs[0].path, "/v1/audio/speech");
        let en_body = en_reqs[0].json();
        assert_eq!(en_body["input"], "Hello there.");
        assert_eq!(en_body["model"], "kokoro");
        assert_eq!(en_body["voice"], "af_heart");
        let fa_reqs = fa_server.finish();
        assert_eq!(fa_reqs.len(), 1);
        assert_eq!(fa_reqs[0].path, "/fa/speech");
    }

    #[cfg(unix)]
    #[test]
    fn builds_jsonl_tts_sidecar_from_env_with_args_model_and_out_dir() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model.pt");
        std::fs::write(&model, b"model").unwrap();
        let expected = crate::pcm::PcmAudio::tone(440.0, 25, 24_000, 0.15);
        let wav_path = dir.path().join("voice.wav");
        expected.write_wav_file(&wav_path).unwrap();
        let out_dir = dir.path().join("tts-out");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = \"--serve\" ] || exit 3\nwhile IFS= read -r line; do\n  out=$(printf '%s\\n' \"$line\" | sed -n 's/.*\"out\":\"\\([^\"]*\\)\".*/\\1/p')\n  [ -n \"$out\" ] || exit 4\n  cp \"{}\" \"$out\"\n  printf '%s\\n' '{{\"ok\":true}}'\ndone\n",
            wav_path.display()
        );
        let program = write_executable(dir.path(), "fake-cilla.sh", &script);
        let pairs = vec![
            (ENV_ASR_ENGINE, "http"),
            (ENV_ASR_URL, "http://127.0.0.1:9/inference"),
            ("SKY_SPEECH_TTS_EN_ENGINE", "http"),
            (
                "SKY_SPEECH_TTS_EN_URL",
                "http://127.0.0.1:9/v1/audio/speech",
            ),
            ("SKY_SPEECH_TTS_FA_ENGINE", "jsonl"),
            ("SKY_SPEECH_TTS_FA_PROGRAM", program.to_str().unwrap()),
            (
                "SKY_SPEECH_TTS_FA_ARGS",
                "--serve --voice prompts/voice1.wav",
            ),
            ("SKY_SPEECH_TTS_FA_MODEL", model.to_str().unwrap()),
            ("SKY_SPEECH_TTS_FA_OUT_DIR", out_dir.to_str().unwrap()),
            ("SKY_SPEECH_TTS_FA_TIMEOUT_MS", "4000"),
        ];
        let config = SpeechEnginesConfig::from_lookup(lookup(&pairs)).unwrap();
        let engines = config.build().unwrap();
        let (lang, audio) = engines
            .tts
            .synthesize_routed("سلام", &TtsOptions::default())
            .unwrap();
        assert_eq!(lang, crate::tts::TtsLanguage::Fa);
        assert_eq!(audio, expected);
        assert_eq!(std::fs::read_dir(&out_dir).unwrap().count(), 0);
        drop(engines);
    }

    #[test]
    fn speech_engines_wire_pipeline_and_queue() {
        let asr = Arc::new(FakeAsr::scripted(&["ignore"]));
        let en = Arc::new(FakeTts::new().with_name("en"));
        let fa = Arc::new(FakeTts::new().with_name("fa"));
        let engines = SpeechEngines {
            asr,
            tts: Arc::new(TtsRouter::new(en, fa)),
        };
        assert_eq!(engines.asr_name(), "fake-asr");
        assert_eq!(engines.en_tts_name(), "en");
        assert_eq!(engines.fa_tts_name(), "fa");

        let playback = Arc::new(FakePlayback::new());
        let queue = engines.queue(
            Arc::clone(&playback) as Arc<dyn Playback>,
            TtsOptions::default(),
            Session::new(),
        );
        queue.speak("Hello. سلام.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(playback.played_count(), 2);

        let mut pipeline = engines.pipeline(
            AsrOptions::default(),
            EndpointerConfig::default(),
            Session::new(),
        );
        let events = pipeline.push_blocks(&vec![crate::pcm::AudioBlock::loud(); 4]);
        assert!(events
            .iter()
            .any(|e| matches!(e, crate::pipeline::PipelineEvent::SpeechStarted)));
    }

    fn normalize_text(text: &str) -> String {
        text.chars()
            .map(|ch| {
                if ch.is_alphanumeric() {
                    ch.to_lowercase().next().unwrap_or(ch)
                } else {
                    ' '
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    #[ignore = "live ASR bake-off; set SKY_LIVE=1 and SKY_SPEECH_ASR_* env"]
    fn live_asr_manifest_bakeoff() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        let config = SpeechEnginesConfig::from_env().expect("valid SKY_SPEECH_* env");
        let asr = config.asr.build().expect("build live ASR engine");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let manifest = root.join("eval/speech_manifest.jsonl");
        let text = std::fs::read_to_string(&manifest)
            .unwrap_or_else(|e| panic!("read {}: {e}", manifest.display()));
        let mut total = 0usize;
        let mut exact = 0usize;
        let mut errors = 0usize;
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let value: serde_json::Value =
                serde_json::from_str(line).expect("valid manifest JSON line");
            let clip = value["clip"].as_str().expect("clip");
            let expected = value["transcript"].as_str().expect("transcript");
            let language = value["language"].as_str().unwrap_or("auto");
            let audio = crate::pcm::PcmAudio::read_wav_file(&root.join(clip))
                .unwrap_or_else(|e| panic!("read clip {clip}: {e}"));
            let options = AsrOptions {
                language: Some(language.to_string()),
                ..Default::default()
            };
            let started = Instant::now();
            match asr.transcribe(&audio, &options) {
                Ok(result) => {
                    let ok = normalize_text(&result.text) == normalize_text(expected);
                    if ok {
                        exact += 1;
                    }
                    println!(
                        "[{index}] lang={language} ok={ok} engine_ms={} wall_ms={} expected={expected:?} got={:?}",
                        result.latency_ms,
                        started.elapsed().as_millis(),
                        result.text
                    );
                }
                Err(error) => {
                    errors += 1;
                    println!("[{index}] lang={language} ERROR: {error}");
                }
            }
            total += 1;
        }
        println!(
            "asr bakeoff: exact={exact}/{total} errors={errors} engine={}",
            asr.name()
        );
        assert!(total > 0, "empty speech manifest");
        assert_eq!(errors, 0, "ASR engine errors during live bake-off");
    }

    #[test]
    #[ignore = "live TTS smoke; set SKY_LIVE=1 and SKY_SPEECH_TTS_* env"]
    fn live_tts_router_smoke_and_sidecar_cleanup() {
        if std::env::var("SKY_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        let config = SpeechEnginesConfig::from_env().expect("valid SKY_SPEECH_* env");

        let en_sidecar = config.tts_en.spawn_jsonl().expect("spawn EN sidecar");
        let en_pid = en_sidecar.as_ref().and_then(JsonLinesTts::pid);
        let en: Arc<dyn TtsEngine> = match en_sidecar {
            Some(sidecar) => Arc::new(sidecar),
            None => config.tts_en.build().expect("build EN TTS"),
        };
        let fa_sidecar = config.tts_fa.spawn_jsonl().expect("spawn FA sidecar");
        let fa_pid = fa_sidecar.as_ref().and_then(JsonLinesTts::pid);
        let fa: Arc<dyn TtsEngine> = match fa_sidecar {
            Some(sidecar) => Arc::new(sidecar),
            None => config.tts_fa.build().expect("build FA TTS"),
        };

        let router = TtsRouter::new(en, fa);
        for (text, expected_lang) in [
            ("Hello, this is Sky.", crate::tts::TtsLanguage::En),
            ("سلام، این اسکای است.", crate::tts::TtsLanguage::Fa),
        ] {
            let started = Instant::now();
            let (lang, audio) = router
                .synthesize_routed(text, &TtsOptions::default())
                .unwrap_or_else(|e| panic!("TTS synth {text:?}: {e}"));
            assert_eq!(lang, expected_lang);
            assert!(!audio.is_empty(), "empty audio for {text:?}");
            println!(
                "tts {lang:?}: wall_ms={} duration_ms={} samples={} rate={}",
                started.elapsed().as_millis(),
                audio.duration_ms(),
                audio.len(),
                audio.sample_rate()
            );
        }
        drop(router);
        for (label, pid) in [("en", en_pid), ("fa", fa_pid)] {
            if let Some(pid) = pid {
                assert!(
                    !Path::new(&format!("/proc/{pid}")).exists(),
                    "TTS {label} sidecar {pid} still alive after drop"
                );
            }
        }
    }
}
