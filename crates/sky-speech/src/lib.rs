//! `sky-speech` — local speech capture, endpointing, ASR, TTS, and playback.
//!
//! Everything external sits behind a trait (`Vad`, `AsrEngine`, `TtsEngine`,
//! `AudioCapture`, `Playback`) with deterministic fakes for tests. Real
//! engines are loopback-only or supervised child processes; no network or
//! microphone access happens unless a caller explicitly starts it.

mod base64;
mod process;

pub mod asr;
pub mod asr_jsonl;
pub mod audio;
pub mod config;
pub mod endpointer;
pub mod error;
pub mod http;
pub mod pcm;
pub mod pipeline;
pub mod queue;
pub mod tts;
pub mod tts_http;
pub mod tts_jsonl;

#[cfg(test)]
mod test_support;

pub use asr::{
    parse_whisper_stdout, AsrCall, AsrEngine, AsrOptions, AsrResult, FakeAsr, FakeGate, HttpAsr,
    WhisperCliAsr,
};
pub use asr_jsonl::{JsonLinesAsr, JsonLinesAsrConfig};
pub use audio::{
    resample_linear, AudioCapture, CpalCapture, CpalPlayback, FakeCapture, FakePlayback, Playback,
};
pub use config::{
    AsrEngineConfig, SpeechEngines, SpeechEnginesConfig, TtsEngineConfig, DEFAULT_HTTP_TIMEOUT_MS,
    DEFAULT_WHISPER_TIMEOUT_MS, ENV_ASR_ARGS, ENV_ASR_CWD, ENV_ASR_ENGINE, ENV_ASR_MODEL,
    ENV_ASR_PROGRAM, ENV_ASR_TIMEOUT_MS, ENV_ASR_URL, ENV_TTS_EN_PREFIX, ENV_TTS_FA_PREFIX,
    ENV_WHISPER_ARGS, ENV_WHISPER_MODEL, ENV_WHISPER_PROGRAM, ENV_WHISPER_TIMEOUT_MS,
};
pub use endpointer::{
    EndpointEvent, Endpointer, EndpointerConfig, EnergyVad, UtteranceEnd, Vad,
    DEFAULT_EARLY_QUIET_BLOCKS, DEFAULT_END_QUIET_BLOCKS, DEFAULT_MAX_EARLY_ATTEMPTS,
    DEFAULT_MAX_EARLY_BLOCKS, DEFAULT_MAX_PREFIX_BLOCKS, DEFAULT_MAX_UTTERANCE_BLOCKS,
    DEFAULT_START_LOUD_BLOCKS,
};
pub use error::{Result, SpeechError};
pub use http::LoopbackEndpoint;
pub use pcm::{
    AudioBlock, PcmAudio, BLOCK_MS, BLOCK_SAMPLES, BLOCK_SECONDS, DEFAULT_LOUD_THRESHOLD,
    SAMPLE_RATE, TTS_SAMPLE_RATE,
};
pub use pipeline::{PipelineEvent, SpeechPipeline};
pub use queue::SpeechQueue;
pub use tts::{
    detect_language, split_complete_sentences, split_sentences, FakeTts, TtsCall, TtsEngine,
    TtsLanguage, TtsOptions, TtsRouter,
};
pub use tts_http::{decode_tts_audio, HttpTts};
pub use tts_jsonl::{JsonLinesTts, JsonLinesTtsConfig};
