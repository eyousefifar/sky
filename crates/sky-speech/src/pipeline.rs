//! Speech pipeline: endpointer + early ASR during the endpoint pause.
//!
//! Mirrors Opensky's `Speech` class: early transcription starts at 6 quiet
//! blocks, is cancelled/discarded if speech resumes, and the endpoint uses the
//! early result if it succeeds (awaiting an in-flight attempt) or falls back
//! to a final transcription.

use crate::asr::{AsrEngine, AsrOptions, AsrResult};
use crate::endpointer::{EndpointEvent, Endpointer, EndpointerConfig};
use crate::pcm::{AudioBlock, PcmAudio};
use sky_core::Session;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelineEvent {
    SpeechStarted,
    Prepare,
    EarlyRequested {
        attempt: usize,
        blocks: usize,
        clip_ms: u32,
    },
    EarlyCancelled {
        attempt: usize,
    },
    EarlyFailed {
        attempt: usize,
        error: String,
    },
    Transcript {
        result: AsrResult,
        used_early: bool,
    },
    TranscriptFailed {
        error: String,
    },
}

struct PendingEarly {
    attempt: usize,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<AsrResult, String>>,
    join: JoinHandle<()>,
}

impl PendingEarly {
    fn cancel_only(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

struct CancelledThread {
    cancel: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

pub struct SpeechPipeline {
    asr: Arc<dyn AsrEngine>,
    options: AsrOptions,
    session: Session,
    endpointer: Endpointer,
    pending: Option<PendingEarly>,
    cancelled: Vec<CancelledThread>,
    turn_epoch: Option<u64>,
    last_transcript: Option<AsrResult>,
    last_used_early: Option<bool>,
}

impl std::fmt::Debug for SpeechPipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechPipeline")
            .field("options", &self.options)
            .field("active", &self.endpointer.is_active())
            .field("pending_early", &self.pending.is_some())
            .field("turn_epoch", &self.turn_epoch)
            .field("last_transcript", &self.last_transcript)
            .finish()
    }
}

impl SpeechPipeline {
    pub fn new(
        asr: Arc<dyn AsrEngine>,
        options: AsrOptions,
        config: EndpointerConfig,
        session: Session,
    ) -> Self {
        let endpointer = Endpointer::energy(config);
        Self::from_endpointer(asr, options, endpointer, session)
    }

    pub fn with_new_session(
        asr: Arc<dyn AsrEngine>,
        options: AsrOptions,
        config: EndpointerConfig,
    ) -> Self {
        Self::new(asr, options, config, Session::new())
    }

    pub fn from_endpointer(
        asr: Arc<dyn AsrEngine>,
        options: AsrOptions,
        endpointer: Endpointer,
        session: Session,
    ) -> Self {
        Self {
            asr,
            options,
            session,
            endpointer,
            pending: None,
            cancelled: Vec::new(),
            turn_epoch: None,
            last_transcript: None,
            last_used_early: None,
        }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn endpointer(&self) -> &Endpointer {
        &self.endpointer
    }

    pub fn is_active(&self) -> bool {
        self.endpointer.is_active()
    }

    pub fn pending_early(&self) -> bool {
        self.pending.is_some()
    }

    pub fn last_transcript(&self) -> Option<&AsrResult> {
        self.last_transcript.as_ref()
    }

    pub fn last_used_early(&self) -> Option<bool> {
        self.last_used_early
    }

    /// Cancel the current turn: bump the session epoch, cancel any pending
    /// early ASR and reset the endpointer. Late results are dropped.
    pub fn cancel(&mut self) {
        self.session.bump();
        self.discard_pending();
        self.endpointer.reset();
        self.turn_epoch = None;
        self.reap_cancelled();
    }

    fn discard_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel_only();
            self.cancelled.push(CancelledThread {
                cancel: Arc::clone(&pending.cancel),
                join: pending.join,
            });
            // Drop the receiver without blocking; the worker checks `cancel`
            // after transcription and will not send a late result.
        }
    }

    fn reap_cancelled(&mut self) {
        let mut still_running = Vec::new();
        for cancelled in self.cancelled.drain(..) {
            if cancelled.join.is_finished() {
                let _ = cancelled.join.join();
            } else {
                still_running.push(cancelled);
            }
        }
        self.cancelled = still_running;
    }

    pub fn push(&mut self, block: &AudioBlock) -> Vec<PipelineEvent> {
        let mut events = Vec::new();
        // Stimulus after an external Stop/epoch bump invalidates the turn.
        if let Some(epoch) = self.turn_epoch {
            if !self.session.is_current(epoch) {
                self.discard_pending();
                self.endpointer.reset();
                self.turn_epoch = None;
                self.reap_cancelled();
                return events;
            }
        }
        self.reap_cancelled();

        let endpoint_events = self.endpointer.push(block);
        for event in endpoint_events {
            match event {
                EndpointEvent::SpeechStarted => {
                    self.turn_epoch = Some(self.session.current());
                    events.push(PipelineEvent::SpeechStarted);
                }
                EndpointEvent::Prepare => {
                    events.push(PipelineEvent::Prepare);
                }
                EndpointEvent::EarlyTranscribe {
                    audio,
                    attempt,
                    blocks,
                } => {
                    if self.pending.is_some() {
                        self.discard_pending();
                    }
                    let clip_ms = audio.duration_ms();
                    let asr = Arc::clone(&self.asr);
                    let options = self.options.clone();
                    let cancel = Arc::new(AtomicBool::new(false));
                    let cancel_thread = Arc::clone(&cancel);
                    let (tx, rx) = mpsc::channel();
                    let join = thread::spawn(move || {
                        let result = asr.transcribe(&audio, &options);
                        if cancel_thread.load(Ordering::SeqCst) {
                            return;
                        }
                        let _ = tx.send(result.map_err(|e| e.to_string()));
                    });
                    self.pending = Some(PendingEarly {
                        attempt,
                        cancel,
                        rx,
                        join,
                    });
                    events.push(PipelineEvent::EarlyRequested {
                        attempt,
                        blocks,
                        clip_ms,
                    });
                }
                EndpointEvent::EarlyCancelled { attempt } => {
                    self.discard_pending();
                    events.push(PipelineEvent::EarlyCancelled { attempt });
                }
                EndpointEvent::Utterance {
                    audio,
                    early_pending,
                    ..
                } => {
                    self.finalize(audio, early_pending, &mut events);
                }
            }
        }
        events
    }

    pub fn push_blocks(&mut self, blocks: &[AudioBlock]) -> Vec<PipelineEvent> {
        let mut events = Vec::new();
        for block in blocks {
            events.extend(self.push(block));
        }
        events
    }

    fn finalize(&mut self, audio: PcmAudio, early_pending: bool, events: &mut Vec<PipelineEvent>) {
        let Some(turn_epoch) = self.turn_epoch.take() else {
            return;
        };
        if !self.session.is_current(turn_epoch) {
            self.discard_pending();
            return;
        }

        if early_pending {
            if let Some(pending) = self.pending.take() {
                let PendingEarly {
                    attempt,
                    cancel,
                    rx,
                    join,
                } = pending;
                // Await the in-flight early result, but stay responsive to an
                // external Stop/barge-in epoch bump instead of blocking on a
                // slow engine until its timeout.
                let outcome = loop {
                    if !self.session.is_current(turn_epoch) {
                        cancel.store(true, Ordering::SeqCst);
                        self.cancelled.push(CancelledThread { cancel, join });
                        self.reap_cancelled();
                        return;
                    }
                    match rx.recv_timeout(Duration::from_millis(5)) {
                        Ok(result) => {
                            if join.join().is_err() {
                                break Err("early ASR thread panicked".to_string());
                            }
                            break result;
                        }
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => {
                            if join.join().is_err() {
                                break Err("early ASR thread panicked".to_string());
                            }
                            break Err("early ASR produced no result".to_string());
                        }
                    }
                };
                if !self.session.is_current(turn_epoch) {
                    return;
                }
                match outcome {
                    Ok(result) => {
                        if !result.text.trim().is_empty() {
                            self.last_transcript = Some(result.clone());
                            self.last_used_early = Some(true);
                            events.push(PipelineEvent::Transcript {
                                result,
                                used_early: true,
                            });
                            return;
                        }
                        events.push(PipelineEvent::EarlyFailed {
                            attempt,
                            error: "empty early transcript".into(),
                        });
                    }
                    Err(error) => {
                        events.push(PipelineEvent::EarlyFailed { attempt, error });
                    }
                }
            }
        } else {
            // Defensive: no pending attempt should survive an utterance end.
            self.discard_pending();
        }

        if !self.session.is_current(turn_epoch) {
            return;
        }
        self.reap_cancelled();
        match self.asr.transcribe(&audio, &self.options) {
            Ok(result) => {
                if !self.session.is_current(turn_epoch) {
                    return;
                }
                self.last_transcript = Some(result.clone());
                self.last_used_early = Some(false);
                events.push(PipelineEvent::Transcript {
                    result,
                    used_early: false,
                });
            }
            Err(e) => {
                if !self.session.is_current(turn_epoch) {
                    return;
                }
                events.push(PipelineEvent::TranscriptFailed {
                    error: e.to_string(),
                });
            }
        }
    }
}

impl Drop for SpeechPipeline {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel_only();
            self.cancelled.push(CancelledThread {
                cancel: Arc::clone(&pending.cancel),
                join: pending.join,
            });
        }
        for cancelled in self.cancelled.drain(..) {
            cancelled.cancel.store(true, Ordering::SeqCst);
            let _ = cancelled.join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{AsrOptions, FakeAsr, FakeGate};
    use crate::endpointer::EndpointerConfig;
    use std::time::Duration;

    fn quiet() -> AudioBlock {
        AudioBlock::silence()
    }

    fn loud() -> AudioBlock {
        AudioBlock::loud()
    }

    fn transcript_events(events: &[PipelineEvent]) -> Vec<(&AsrResult, bool)> {
        events
            .iter()
            .filter_map(|e| match e {
                PipelineEvent::Transcript { result, used_early } => Some((result, *used_early)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn early_request_at_six_quiet_and_early_result_used_without_final() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_text_delayed("scroll down", Duration::from_millis(25));
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );

        let events = pipeline.push_blocks(&vec![loud(); 4]);
        assert_eq!(events, vec![PipelineEvent::SpeechStarted]);

        // 5 quiet blocks: no early request yet.
        let events = pipeline.push_blocks(&vec![quiet(); 5]);
        assert!(events.is_empty());
        assert!(!pipeline.pending_early());

        // 6th quiet: Prepare + EarlyRequested(attempt 1, 10 blocks = 200 ms).
        let events = pipeline.push(&quiet());
        assert_eq!(
            events,
            vec![
                PipelineEvent::Prepare,
                PipelineEvent::EarlyRequested {
                    attempt: 1,
                    blocks: 10,
                    clip_ms: 200
                }
            ]
        );
        assert!(pipeline.pending_early());
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));

        // Quiet blocks 7..12 produce nothing.
        assert!(pipeline.push_blocks(&vec![quiet(); 6]).is_empty());

        // 13th quiet ends the utterance and uses the early result.
        let events = pipeline.push(&quiet());
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "scroll down");
        assert!(transcripts[0].1, "should use early transcript");
        assert_eq!(fake.call_count(), 1, "no final ASR call needed");
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].audio.len(), 10 * 320);
        assert_eq!(pipeline.last_transcript().unwrap().text, "scroll down");
        assert_eq!(pipeline.last_used_early(), Some(true));
        assert!(!pipeline.is_active());
        assert!(fake.wait_idle(Duration::from_secs(2)));
    }

    #[test]
    fn early_attempt_still_running_at_endpoint_is_awaited() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("gated early", Some("en"), 0), gate.clone());
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        let events = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(gate.wait_entered(Duration::from_secs(2)));
        pipeline.push_blocks(&vec![quiet(); 6]);

        // The 13th quiet block blocks awaiting the in-flight early attempt;
        // release the gate from another thread.
        let releaser = {
            let gate = gate.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                gate.release();
            })
        };
        let events = pipeline.push(&quiet());
        releaser.join().unwrap();
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "gated early");
        assert!(transcripts[0].1);
        assert_eq!(fake.call_count(), 1);
    }

    #[test]
    fn discard_early_on_loud_resume_then_final_fallback() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("STALE early", Some("en"), 0), gate.clone());
        fake.push_text("fresh final");
        let config = EndpointerConfig {
            max_early_attempts: 1,
            ..Default::default()
        };
        let mut pipeline =
            SpeechPipeline::with_new_session(fake.clone(), AsrOptions::default(), config);

        pipeline.push_blocks(&vec![loud(); 4]);
        let events = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(gate.wait_entered(Duration::from_secs(2)));

        // Speech resumes: early attempt is cancelled and discarded.
        let events = pipeline.push(&loud());
        assert!(events.contains(&PipelineEvent::EarlyCancelled { attempt: 1 }));
        assert!(!pipeline.pending_early());
        gate.release();
        assert!(fake.wait_idle(Duration::from_secs(2)));

        // End the utterance. No second early attempt (max=1); final ASR runs.
        let events = pipeline.push_blocks(&vec![quiet(); 13]);
        assert!(!events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { .. })));
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "fresh final");
        assert!(!transcripts[0].1);
        assert_eq!(fake.call_count(), 2);
        let calls = fake.calls();
        assert_eq!(calls[0].audio.len(), 10 * 320);
        // Final clip: 4 loud + 6 quiet + 1 loud + 13 quiet = 24 blocks.
        assert_eq!(calls[1].audio.len(), 24 * 320);
        assert_eq!(pipeline.last_transcript().unwrap().text, "fresh final");
        assert_eq!(pipeline.last_used_early(), Some(false));
    }

    #[test]
    fn retry_final_after_early_failure() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_error("early engine hiccup");
        fake.push_text("recovered final");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        let events = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(fake.wait_idle(Duration::from_secs(2)));
        pipeline.push_blocks(&vec![quiet(); 6]);
        let events = pipeline.push(&quiet());

        assert!(events.iter().any(|e| matches!(
            e,
            PipelineEvent::EarlyFailed { attempt: 1, error } if error.contains("early engine hiccup")
        )));
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "recovered final");
        assert!(!transcripts[0].1);
        assert_eq!(fake.call_count(), 2);
        assert_eq!(fake.calls()[1].audio.len(), 17 * 320);
    }

    #[test]
    fn empty_early_transcript_falls_back_to_final() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_text("   ");
        fake.push_text("final text");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        pipeline.push_blocks(&vec![quiet(); 6]);
        let events = pipeline.push(&quiet());
        assert!(events.iter().any(|e| matches!(
            e,
            PipelineEvent::EarlyFailed { attempt: 1, error } if error.contains("empty")
        )));
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts[0].0.text, "final text");
        assert!(!transcripts[0].1);
        assert_eq!(fake.call_count(), 2);
    }

    #[test]
    fn long_speech_over_three_seconds_skips_early_and_calls_final() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_text("final text");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![loud(); 150]); // 154 blocks
        let events = pipeline.push_blocks(&vec![quiet(); 6]); // 160 blocks > 150
        assert!(events.contains(&PipelineEvent::Prepare));
        assert!(!events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { .. })));
        assert_eq!(fake.call_count(), 0);
        let events = pipeline.push_blocks(&vec![quiet(); 7]);
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "final text");
        assert!(!transcripts[0].1);
        assert_eq!(fake.call_count(), 1);
        assert_eq!(fake.calls()[0].audio.len(), 167 * 320);
    }

    #[test]
    fn max_two_early_attempts_then_final() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_text("early one");
        fake.push_text("early two");
        fake.push_text("final three");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);

        let e1 = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(e1
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(fake.wait_idle(Duration::from_secs(2)));
        let cancel1 = pipeline.push(&loud());
        assert!(cancel1.contains(&PipelineEvent::EarlyCancelled { attempt: 1 }));

        let e2 = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(e2
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 2, .. })));
        assert!(fake.wait_for_calls(2, Duration::from_secs(2)));
        assert!(fake.wait_idle(Duration::from_secs(2)));
        let cancel2 = pipeline.push(&loud());
        assert!(cancel2.contains(&PipelineEvent::EarlyCancelled { attempt: 2 }));

        let e3 = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(e3.contains(&PipelineEvent::Prepare));
        assert!(!e3
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { .. })));
        assert_eq!(fake.call_count(), 2);
        let events = pipeline.push_blocks(&vec![quiet(); 7]);
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "final three");
        assert!(!transcripts[0].1);
        assert_eq!(fake.call_count(), 3);
    }

    #[test]
    fn early_discard_works_even_when_early_result_already_finished() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_text("ready early");
        fake.push_error("second early fails");
        fake.push_text("final");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(fake.wait_idle(Duration::from_secs(2))); // result buffered
                                                         // Speech resumes: pending attempt is discarded even though ready.
        let events = pipeline.push(&loud());
        assert!(events.contains(&PipelineEvent::EarlyCancelled { attempt: 1 }));
        let events = pipeline.push_blocks(&vec![quiet(); 13]);
        // The second early attempt fails; final ASR runs and is used.
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyFailed { attempt: 2, .. })));
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "final");
        assert!(!transcripts[0].1);
        // First early ("ready early") was never used.
        assert_ne!(pipeline.last_transcript().unwrap().text, "ready early");
    }

    #[test]
    fn cancel_discards_late_transcript_and_allows_new_utterance() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("LATE", Some("en"), 0), gate.clone());
        fake.push_text("new utterance");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(gate.wait_entered(Duration::from_secs(2)));

        pipeline.cancel();
        assert!(!pipeline.is_active());
        assert!(!pipeline.pending_early());
        gate.release();
        assert!(fake.wait_idle(Duration::from_secs(2)));
        assert_eq!(fake.completed_calls(), 1);
        assert!(pipeline.last_transcript().is_none());

        // Quiet blocks after cancel never produce a late transcript.
        let events = pipeline.push_blocks(&vec![quiet(); 20]);
        assert!(events.is_empty());

        // A new utterance works with a fresh attempt counter.
        let events = pipeline.push_blocks(&vec![loud(); 4]);
        assert_eq!(events, vec![PipelineEvent::SpeechStarted]);
        let events = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(2, Duration::from_secs(2)));
        let events = pipeline.push_blocks(&vec![quiet(); 7]);
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "new utterance");
        assert!(transcripts[0].1);
        assert_eq!(fake.call_count(), 2);
        // No "LATE" ever surfaced.
        assert_eq!(pipeline.last_transcript().unwrap().text, "new utterance");
    }

    #[test]
    fn external_session_bump_cancels_turn_silently() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("LATE", Some("en"), 0), gate.clone());
        fake.push_text("after bump");
        let session = Session::new();
        let mut pipeline = SpeechPipeline::new(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
            session.clone(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(gate.wait_entered(Duration::from_secs(2)));
        session.bump();
        // Next input is ignored/reset because the turn epoch is stale.
        let events = pipeline.push(&quiet());
        assert!(events.is_empty());
        assert!(!pipeline.is_active());
        gate.release();
        assert!(fake.wait_idle(Duration::from_secs(2)));
        assert!(pipeline.last_transcript().is_none());
        // No transcript from remaining quiet blocks.
        assert!(pipeline.push_blocks(&vec![quiet(); 20]).is_empty());
        assert_eq!(fake.call_count(), 1);

        // New turn after bump works.
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(2, Duration::from_secs(2)));
        let events = pipeline.push_blocks(&vec![quiet(); 7]);
        let transcripts = transcript_events(&events);
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].0.text, "after bump");
        assert!(transcripts[0].1);
    }

    #[test]
    fn drop_joins_cancelled_early_thread() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("late", Some("en"), 0), gate.clone());
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(gate.wait_entered(Duration::from_secs(2)));
        pipeline.cancel();
        assert_eq!(fake.in_flight(), 1);
        let releaser = {
            let gate = gate.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                gate.release();
            })
        };
        drop(pipeline);
        releaser.join().unwrap();
        // Drop joined the worker: it is no longer in flight.
        assert_eq!(fake.in_flight(), 0);
        assert_eq!(fake.completed_calls(), 1);
    }

    #[test]
    fn external_bump_while_awaiting_early_does_not_block_or_emit_transcript() {
        let fake = Arc::new(FakeAsr::new());
        let gate = FakeGate::new();
        fake.push_gated(AsrResult::new("LATE", Some("en"), 0), gate.clone());
        let session = Session::new();
        let mut pipeline = SpeechPipeline::new(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
            session.clone(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        assert!(gate.wait_entered(Duration::from_secs(2)));
        pipeline.push_blocks(&vec![quiet(); 6]);

        let (entered_tx, entered_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = entered_tx.send(());
            let events = pipeline.push(&quiet());
            let _ = done_tx.send((
                events,
                pipeline.last_transcript().cloned(),
                pipeline.last_used_early(),
                pipeline.is_active(),
            ));
        });
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        // Let the push reach the finalize wait, then bump the shared epoch.
        thread::sleep(Duration::from_millis(25));
        session.bump();
        let (events, last, used_early, active) = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("push must return promptly after external epoch bump");
        assert!(events.is_empty());
        assert!(last.is_none());
        assert!(used_early.is_none());
        assert!(!active);
        gate.release();
        assert!(fake.wait_idle(Duration::from_secs(2)));
        worker.join().unwrap();
    }

    #[test]
    fn multiple_utterances_reset_attempts_and_max_length_force_ends() {
        let fake = Arc::new(FakeAsr::new());
        fake.push_text("first utterance");
        fake.push_text("second utterance");
        let mut pipeline = SpeechPipeline::with_new_session(
            fake.clone(),
            AsrOptions::default(),
            EndpointerConfig::default(),
        );
        pipeline.push_blocks(&vec![loud(); 4]);
        let events = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(1, Duration::from_secs(2)));
        let events = pipeline.push_blocks(&vec![quiet(); 7]);
        let t1 = transcript_events(&events);
        assert_eq!(t1[0].0.text, "first utterance");
        assert!(t1[0].1);

        // Second utterance independently starts at attempt 1 again.
        pipeline.push_blocks(&vec![loud(); 4]);
        let events = pipeline.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, PipelineEvent::EarlyRequested { attempt: 1, .. })));
        assert!(fake.wait_for_calls(2, Duration::from_secs(2)));
        let events = pipeline.push_blocks(&vec![quiet(); 7]);
        let t2 = transcript_events(&events);
        assert_eq!(t2[0].0.text, "second utterance");
        assert!(t2[0].1);
        assert_eq!(fake.call_count(), 2);

        // Max-length utterance force-ends at block 1500 and resets.
        fake.push_text("long final");
        let events = pipeline.push_blocks(&vec![loud(); 1500]);
        let t3 = transcript_events(&events);
        assert_eq!(t3.len(), 1);
        assert_eq!(t3[0].0.text, "long final");
        assert!(!t3[0].1);
        assert!(!pipeline.is_active());
    }

    #[test]
    fn transcript_failed_event_when_final_asr_errors() {
        let fake = Arc::new(FakeAsr::new());
        let config = EndpointerConfig {
            max_early_attempts: 0,
            ..Default::default()
        };
        let mut pipeline =
            SpeechPipeline::with_new_session(fake.clone(), AsrOptions::default(), config);
        pipeline.push_blocks(&vec![loud(); 4]);
        let events = pipeline.push_blocks(&vec![quiet(); 13]);
        assert!(events.iter().any(|e| matches!(e, PipelineEvent::TranscriptFailed { error } if error.contains("no scripted reply"))));
        assert!(pipeline.last_transcript().is_none());
    }
}
