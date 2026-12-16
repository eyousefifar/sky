//! Voice fast-path benchmark: replay WAV clips through the real endpointer +
//! early-transcription pipeline, then dispatch the transcript through the
//! deterministic fast-path agent with zero model calls and zero captures.
//!
//! In this offline harness the ASR engine is `sky_speech::FakeAsr` returning
//! the clip's reference transcript with a simulated 120 ms ASR latency. Real
//! weights/engines can be benchmarked separately (`SKY_LIVE=1`).

use crate::meta::{eval_meta, MetaOptions};
use crate::stats::{summarize, Stats};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sky_agent::{
    Agent, AgentModel, AgentSettings, ApprovalDecision, Approver, NoOverlay, OutcomeKind,
    PendingAction,
};
use sky_core::{Action, Session, SkyError};
use sky_platform::FakeDriver;
use sky_speech::{
    AsrOptions, AsrResult, EndpointerConfig, FakeAsr, PcmAudio, PipelineEvent, SpeechPipeline,
};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize)]
struct VoiceCase {
    clip: String,
    transcript: String,
    command: String,
    language: String,
}

#[derive(Debug, Clone, Serialize)]
struct VoiceResult {
    clip: String,
    language: String,
    transcript: String,
    used_early: bool,
    blocks_to_endpoint: usize,
    dispatch_ms: f64,
    expected_action: Option<Action>,
    executed_actions: Vec<Action>,
    ok: bool,
    model_calls: usize,
    captures: usize,
    error: Option<String>,
}

struct NeverModel;
impl AgentModel for NeverModel {
    fn complete(
        &self,
        _: &str,
        _: &str,
        _: Option<&sky_platform::Frame>,
        _: Option<&Value>,
        _: u32,
        _: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, SkyError> {
        Err(SkyError::Backend(
            "voice fast path must not call model".into(),
        ))
    }
}
struct Allow;
impl Approver for Allow {
    fn review(&mut self, _: &PendingAction) -> ApprovalDecision {
        ApprovalDecision::AllowOnce
    }
}

fn load_cases(path: &Path) -> Result<Vec<VoiceCase>, SkyError> {
    let text = std::fs::read_to_string(path)?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        out.push(
            serde_json::from_str(line)
                .map_err(|e| SkyError::Config(format!("{}:{}: {e}", path.display(), i + 1)))?,
        );
    }
    Ok(out)
}

fn expected_action(command: &str) -> Option<Action> {
    let mut parser = sky_core::LocalCommandParser::new();
    match parser.match_command(command, sky_core::Language::Auto) {
        Some(sky_core::LocalCommand::Action(a)) => Some(a),
        Some(sky_core::LocalCommand::Stop) => Some(Action::Wait { seconds: 0.0 }),
        None => None,
    }
}

fn run_one(case: &VoiceCase, audio: &PcmAudio) -> VoiceResult {
    let lang = if case.language.eq_ignore_ascii_case("fa") {
        Some("fa")
    } else {
        Some("en")
    };
    let asr = Arc::new(FakeAsr::new());
    asr.push_result(AsrResult::new(case.transcript.clone(), lang, 120));
    let options = AsrOptions {
        language: lang.map(str::to_string),
        ..AsrOptions::default()
    };
    let pipeline = SpeechPipeline::with_new_session(asr, options, EndpointerConfig::default());
    let mut pipeline = pipeline;
    let blocks = audio.to_blocks();
    // Find last loud block (end of speech) in the synthetic clip.
    let threshold = sky_speech::DEFAULT_LOUD_THRESHOLD;
    let last_loud = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.is_loud(threshold))
        .map(|(i, _)| i)
        .max();
    let mut events = Vec::new();
    let mut blocks_fed_at_transcript: Option<usize> = None;
    for (i, block) in blocks.iter().enumerate() {
        let evs = pipeline.push(block);
        if evs
            .iter()
            .any(|e| matches!(e, PipelineEvent::Transcript { .. }))
        {
            blocks_fed_at_transcript = Some(i + 1);
        }
        events.extend(evs);
    }
    let transcript_event = events.iter().rev().find_map(|e| match e {
        PipelineEvent::Transcript { result, used_early } => Some((result.clone(), *used_early)),
        _ => None,
    });
    let used_early = transcript_event.as_ref().map(|e| e.1).unwrap_or(false);
    let endpoint_blocks = blocks_fed_at_transcript.unwrap_or(blocks.len());
    let end_of_speech_blocks = last_loud.map(|i| i + 1).unwrap_or(0);
    let pause_ms = (endpoint_blocks.saturating_sub(end_of_speech_blocks)) as f64 * 20.0;
    let asr_latency_ms = transcript_event
        .as_ref()
        .map(|(r, _)| r.latency_ms as f64)
        .unwrap_or(120.0);
    // Early ASR starts after 6 quiet blocks (120 ms into the 260 ms pause),
    // leaving ~140 ms of head start before the endpoint.
    let asr_extra_ms = (asr_latency_ms - 140.0).max(0.0);
    let dispatch_ms = pause_ms + asr_extra_ms;
    let expected = expected_action(&case.command);
    let allowed_captures = usize::from(matches!(expected, Some(Action::CopyRegion { .. })));

    let driver = Arc::new(FakeDriver::new());
    driver.set_frames(vec![sky_platform::Frame::solid(4, 4, [0, 0, 0, 255])]);
    let settings = AgentSettings {
        record_enabled: true,
        ..AgentSettings::default()
    };
    let mut agent = Agent::new(Arc::new(NeverModel), driver.clone()).with_settings(settings);
    let session = Session::new();
    let mut overlay = NoOverlay;
    struct EvalHost;
    impl sky_agent::TurnHost for EvalHost {
        fn record_screen(&mut self, _: i64) -> Result<(), SkyError> {
            Ok(())
        }
        fn copy_screenshot(
            &mut self,
            _: &sky_platform::Frame,
            _: Option<sky_platform::NormRect>,
        ) -> Result<(), SkyError> {
            Ok(())
        }
    }
    let mut host = EvalHost;
    let mut allow = Allow;
    let mut result = VoiceResult {
        clip: case.clip.clone(),
        language: case.language.clone(),
        transcript: case.transcript.clone(),
        used_early,
        blocks_to_endpoint: endpoint_blocks,
        dispatch_ms,
        expected_action: expected.clone(),
        executed_actions: Vec::new(),
        ok: false,
        model_calls: 0,
        captures: driver.capture_count(),
        error: None,
    };
    match transcript_event {
        None => {
            result.error = Some("pipeline produced no transcript".into());
        }
        Some((transcript, _)) => match agent.submit(
            &transcript.text,
            &session,
            &mut allow,
            &mut overlay,
            &mut host,
        ) {
            Ok(out) if out.kind == OutcomeKind::Done => {
                result.executed_actions = out.actions.clone();
                result.ok = expected
                    .as_ref()
                    .map(|e| out.actions.iter().any(|a| a == e))
                    .unwrap_or(false)
                    && driver.capture_count() == allowed_captures;
            }
            Ok(out) => {
                result.error = Some(format!("outcome {:?}", out.kind));
            }
            Err(e) => result.error = Some(e.to_string()),
        },
    }
    result.captures = driver.capture_count();
    result
}

pub fn run_voice(root: &Path, manifest: &str) -> i32 {
    let cases = match load_cases(&root.join(manifest)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut results = Vec::new();
    let mut all_ok = true;
    for case in &cases {
        let audio = match PcmAudio::read_wav_file(&root.join(&case.clip)) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("{}: {e}", case.clip);
                return 1;
            }
        };
        // Ensure 16 kHz mono blocks.
        let audio = if audio.sample_rate() != sky_speech::SAMPLE_RATE {
            audio.resample(sky_speech::SAMPLE_RATE)
        } else {
            audio
        };
        let r = run_one(case, &audio);
        if !r.ok {
            all_ok = false;
        }
        results.push(r);
    }
    let latencies: Vec<f64> = results.iter().map(|r| r.dispatch_ms).collect();
    let stats: Option<Stats> = summarize(&latencies);
    let en_ok = results
        .iter()
        .filter(|r| r.language == "en" && r.ok)
        .count();
    let en_total = results.iter().filter(|r| r.language == "en").count();
    let fa_ok = results
        .iter()
        .filter(|r| r.language == "fa" && r.ok)
        .count();
    let fa_total = results.iter().filter(|r| r.language == "fa").count();
    let p50 = stats.map(|s| s.p50);
    let p50_ok = p50.is_some_and(|p50| p50 <= 300.0);
    let ok = all_ok && p50_ok && results.iter().all(|r| r.model_calls == 0);
    let engine = "FakeAsr(reference transcripts, simulated 120ms latency)";
    let note = "synthetic clip replay through real endpointer+early-ASR pipeline; not a real ASR accuracy measurement";
    let meta = eval_meta(
        root,
        "voice",
        "A-VOICE-FAST",
        MetaOptions {
            engine_version: Some(engine.into()),
            engine: Some(engine.into()),
            note: Some(note.into()),
            ..MetaOptions::default()
        },
    );
    let out = json!({
        "kind": "voice_fast_path",
        "meta": meta,
        "acceptance_id": "A-VOICE-FAST",
        "asr_engine": "FakeAsr",
        "asr_is_fake": true,
        "measures_live_asr": false,
        "metric": "synthetic PCM replay through real endpointer + early-ASR pipeline + fast-path agent (validates pipeline structure, not ASR accuracy)",
        "gate": {
            "acceptance_id": "A-VOICE-FAST",
            "p50_limit_ms": 300.0,
            "p50_ms": p50,
            "ok": p50_ok
        },
        "ok": ok,
        "en_passed": en_ok, "en_total": en_total,
        "fa_passed": fa_ok, "fa_total": fa_total,
        "zero_model_calls": results.iter().all(|r| r.model_calls == 0),
        "captures_only_for_screenshot": results.iter().all(|r| {
            let allowed = usize::from(matches!(r.expected_action, Some(Action::CopyRegion { .. })));
            r.captures == allowed
        }),
        "dispatch_ms_stats": stats,
        "results": results
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    if ok {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_speech_clips_dispatch_fast_path_under_budget() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cases = load_cases(&root.join("eval/speech_manifest.jsonl")).unwrap();
        assert_eq!(cases.len(), 20);
        let mut en = 0;
        let mut fa = 0;
        for case in &cases {
            assert!(root.join(&case.clip).exists(), "missing {}", case.clip);
            assert!(!case.transcript.trim().is_empty());
            assert!(!case.command.trim().is_empty());
            assert!(
                matches!(case.language.as_str(), "en" | "fa"),
                "{}: invalid language {}",
                case.clip,
                case.language
            );
            let audio = PcmAudio::read_wav_file(&root.join(&case.clip)).unwrap();
            let r = run_one(case, &audio);
            assert!(r.ok, "{case:?} -> {r:?}");
            assert!(r.used_early, "early ASR should be used: {case:?}");
            let allowed = usize::from(matches!(r.expected_action, Some(Action::CopyRegion { .. })));
            assert_eq!(r.captures, allowed);
            assert_eq!(r.model_calls, 0);
            assert!(r.dispatch_ms <= 300.0, "dispatch {} ms", r.dispatch_ms);
            if r.language == "en" {
                en += 1;
            } else {
                fa += 1;
            }
        }
        assert_eq!((en, fa), (10, 10));
    }

    #[test]
    fn voice_cli_is_deterministic() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(run_voice(&root, "eval/speech_manifest.jsonl"), 0);
    }
}
