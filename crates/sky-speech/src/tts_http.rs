//! Loopback HTTP TTS engine (Kokoro HTTP / compatible `/v1/audio/speech`).

use crate::error::SpeechError;
use crate::http::{post_loopback, LoopbackEndpoint};
use crate::pcm::{PcmAudio, TTS_SAMPLE_RATE};
use crate::tts::{TtsEngine, TtsOptions};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct HttpTts {
    endpoint: LoopbackEndpoint,
    default_voice: Option<String>,
    model: Option<String>,
    timeout: Duration,
    name: String,
}

impl HttpTts {
    pub fn new(endpoint_url: impl Into<String>) -> Result<Self, SpeechError> {
        let endpoint = LoopbackEndpoint::parse(&endpoint_url.into())?;
        Ok(Self {
            endpoint,
            default_voice: None,
            model: None,
            timeout: Duration::from_secs(30),
            name: "http-tts".into(),
        })
    }

    pub fn with_voice(mut self, voice: impl Into<String>) -> Self {
        self.default_voice = Some(voice.into());
        self
    }

    /// OpenAI-compatible servers (e.g. Kokoros) require a `model` field even
    /// when they only serve one model.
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

/// Decode a TTS HTTP response: RIFF WAVE, otherwise raw 24 kHz s16le PCM.
pub fn decode_tts_audio(body: &[u8]) -> Result<PcmAudio, SpeechError> {
    if body.is_empty() {
        return Err(SpeechError::Audio("empty TTS audio response".into()));
    }
    if body.len() >= 4 && &body[..4] == b"RIFF" {
        return PcmAudio::from_wav(body);
    }
    if !body.len().is_multiple_of(2) {
        return Err(SpeechError::Audio(format!(
            "raw s16le TTS audio has odd byte length ({})",
            body.len()
        )));
    }
    let (chunks, _) = body.as_chunks::<2>();
    let samples: Vec<i16> = chunks.iter().map(|b| i16::from_le_bytes(*b)).collect();
    Ok(PcmAudio::new(TTS_SAMPLE_RATE, samples))
}

fn build_request_body(
    text: &str,
    voice: &str,
    model: Option<&str>,
    options: &TtsOptions,
) -> Vec<u8> {
    let mut map = Map::new();
    // `input` is the OpenAI `/v1/audio/speech` field; keep `text` for simple
    // loopback adapters that predate the OpenAI shape.
    map.insert("input".into(), Value::String(text.to_string()));
    map.insert("text".into(), Value::String(text.to_string()));
    if !voice.is_empty() {
        map.insert("voice".into(), Value::String(voice.to_string()));
    }
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        map.insert("model".into(), Value::String(model.to_string()));
    }
    map.insert("response_format".into(), Value::String("wav".into()));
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
    serde_json::to_vec(&Value::Object(map)).unwrap_or_else(|_| json!({}).to_string().into_bytes())
}

impl TtsEngine for HttpTts {
    fn synthesize(&self, text: &str, options: &TtsOptions) -> Result<PcmAudio, SpeechError> {
        let started = Instant::now();
        let voice = options
            .voice
            .clone()
            .or_else(|| self.default_voice.clone())
            .unwrap_or_default();
        let body = build_request_body(text, &voice, self.model.as_deref(), options);
        let response = post_loopback(&self.endpoint, "application/json", &body, self.timeout)?;
        let _latency_ms = started.elapsed().as_millis() as u64;
        decode_tts_audio(&response)
    }

    fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ResponseSpec, TestServer};

    #[test]
    fn http_tts_posts_json_and_decodes_wav() {
        let expected = PcmAudio::tone(440.0, 60, 24_000, 0.3);
        let wav = expected.to_wav().unwrap();
        let server = TestServer::start(vec![ResponseSpec::ok_bytes("audio/wav", &wav)]);
        let tts = HttpTts::new(server.url("/v1/audio/speech"))
            .unwrap()
            .with_voice("default-voice")
            .with_name("kokoro-http");
        let opts = TtsOptions::default().with_voice("custom-voice");
        let audio = tts.synthesize("سلام می\u{200c}روم", &opts).unwrap();
        assert_eq!(audio, expected);
        assert_eq!(TtsEngine::name(&tts), "kokoro-http");

        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/audio/speech");
        assert_eq!(req.header("content-type"), Some("application/json"));
        let body = req.json();
        assert_eq!(body["text"], "سلام می\u{200c}روم");
        assert_eq!(body["input"], "سلام می\u{200c}روم");
        assert_eq!(body["voice"], "custom-voice");
        assert_eq!(body["response_format"], "wav");
        assert!(body.get("speed").is_none());
    }

    #[test]
    fn http_tts_openai_fields_model_and_omits_empty_voice() {
        let server =
            TestServer::start(vec![ResponseSpec::ok_bytes("audio/pcm", &[1, 0, 255, 255])]);
        let tts = HttpTts::new(server.url("/v1/audio/speech"))
            .unwrap()
            .with_model("kokoro");
        let audio = tts.synthesize("hello", &TtsOptions::default()).unwrap();
        assert_eq!(audio.samples(), &[1, -1]);
        let reqs = server.finish();
        let body = reqs[0].json();
        assert_eq!(body["input"], "hello");
        assert_eq!(body["text"], "hello");
        assert_eq!(body["model"], "kokoro");
        assert_eq!(body["response_format"], "wav");
        assert!(body.get("voice").is_none());
    }

    #[test]
    fn http_tts_default_voice_and_optional_fields() {
        let server =
            TestServer::start(vec![ResponseSpec::ok_bytes("audio/pcm", &[1, 0, 255, 255])]);
        let tts = HttpTts::new(server.url("/tts"))
            .unwrap()
            .with_voice("cfg-voice");
        let opts = TtsOptions {
            speed: Some(1.25),
            language: Some("fa".into()),
            ..Default::default()
        };
        let audio = tts.synthesize("hello", &opts).unwrap();
        assert_eq!(audio.sample_rate(), 24_000);
        assert_eq!(audio.samples(), &[1, -1]);
        let reqs = server.finish();
        let body = reqs[0].json();
        assert_eq!(body["voice"], "cfg-voice");
        assert_eq!(body["text"], "hello");
        assert_eq!(body["response_format"], "wav");
        assert_eq!(body["speed"], 1.25);
        assert_eq!(body["language"], "fa");
    }

    #[test]
    fn http_tts_rejects_non_loopback() {
        assert!(HttpTts::new("http://example.com/v1/audio/speech").is_err());
        assert!(HttpTts::new("http://192.168.0.4:8080/tts").is_err());
        assert!(HttpTts::new("https://127.0.0.1:8080/tts").is_err());
    }

    #[test]
    fn http_tts_handles_errors_bad_audio_and_timeout() {
        let server = TestServer::start(vec![ResponseSpec::status(
            500,
            "text/plain",
            b"voice missing",
        )]);
        let tts = HttpTts::new(server.url("/v1/audio/speech")).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Http(_)), "{err:?}");
        assert!(err.to_string().contains("500"));
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::ok_bytes("audio/wav", b"RIFFxxxxWAVE")]);
        let tts = HttpTts::new(server.url("/v1/audio/speech")).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Audio(_)), "{err:?}");
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::ok_bytes("audio/pcm", &[1, 2, 3])]);
        let tts = HttpTts::new(server.url("/v1/audio/speech")).unwrap();
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(err.to_string().contains("odd byte length"));
        server.finish();

        let server = TestServer::start(vec![
            ResponseSpec::ok_bytes("audio/wav", &[]).with_delay(Duration::from_millis(250))
        ]);
        let tts = HttpTts::new(server.url("/v1/audio/speech"))
            .unwrap()
            .with_timeout(Duration::from_millis(60));
        let err = tts.synthesize("hi", &TtsOptions::default()).unwrap_err();
        assert!(matches!(err, SpeechError::Timeout(_)), "{err:?}");
        server.finish();
    }
}
