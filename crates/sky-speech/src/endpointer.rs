//! Opensky-style energy endpointer with early-transcription requests.
//!
//! Shape (all blocks are 20 ms at 16 kHz):
//! - 4 consecutive loud blocks start an utterance; keep up to 14 blocks of
//!   prefix audio (including the starting blocks).
//! - 13 quiet blocks (260 ms) end the utterance.
//! - At 6 quiet blocks request an early transcription if the clip is at most
//!   150 blocks (3 s) and fewer than 2 attempts were made for this utterance.
//! - A loud block while an early attempt is pending cancels that attempt.
//! - 1500 blocks (~30 s) force-end the utterance and reset the state machine.

use crate::pcm::{AudioBlock, PcmAudio, DEFAULT_LOUD_THRESHOLD};

pub const DEFAULT_START_LOUD_BLOCKS: usize = 4;
pub const DEFAULT_MAX_PREFIX_BLOCKS: usize = 14;
pub const DEFAULT_END_QUIET_BLOCKS: usize = 13;
pub const DEFAULT_EARLY_QUIET_BLOCKS: usize = 6;
pub const DEFAULT_MAX_EARLY_BLOCKS: usize = 150;
pub const DEFAULT_MAX_EARLY_ATTEMPTS: usize = 2;
pub const DEFAULT_MAX_UTTERANCE_BLOCKS: usize = 1500;

/// Voice activity detector. `EnergyVad` is the default; a Silero ONNX VAD can
/// implement the same trait and be swapped in for noisy rooms.
pub trait Vad: Send {
    fn is_speech(&mut self, block: &AudioBlock) -> bool;
}

#[derive(Debug, Clone)]
pub struct EnergyVad {
    threshold: f32,
}

impl Default for EnergyVad {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_LOUD_THRESHOLD,
        }
    }
}

impl EnergyVad {
    pub fn new(threshold: f32) -> Self {
        Self { threshold }
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }
}

impl Vad for EnergyVad {
    fn is_speech(&mut self, block: &AudioBlock) -> bool {
        block.is_loud(self.threshold)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointerConfig {
    pub start_loud_blocks: usize,
    pub max_prefix_blocks: usize,
    pub end_quiet_blocks: usize,
    pub early_quiet_blocks: usize,
    pub max_early_blocks: usize,
    pub max_early_attempts: usize,
    pub max_utterance_blocks: usize,
}

impl Default for EndpointerConfig {
    fn default() -> Self {
        Self {
            start_loud_blocks: DEFAULT_START_LOUD_BLOCKS,
            max_prefix_blocks: DEFAULT_MAX_PREFIX_BLOCKS,
            end_quiet_blocks: DEFAULT_END_QUIET_BLOCKS,
            early_quiet_blocks: DEFAULT_EARLY_QUIET_BLOCKS,
            max_early_blocks: DEFAULT_MAX_EARLY_BLOCKS,
            max_early_attempts: DEFAULT_MAX_EARLY_ATTEMPTS,
            max_utterance_blocks: DEFAULT_MAX_UTTERANCE_BLOCKS,
        }
    }
}

impl EndpointerConfig {
    /// Validate invariants that would otherwise make the state machine
    /// ambiguous (e.g. a zero end pause).
    pub fn validate(&self) -> Result<(), String> {
        if self.start_loud_blocks == 0 {
            return Err("start_loud_blocks must be > 0".into());
        }
        if self.end_quiet_blocks == 0 {
            return Err("end_quiet_blocks must be > 0".into());
        }
        if self.max_prefix_blocks == 0 {
            return Err("max_prefix_blocks must be > 0".into());
        }
        if self.early_quiet_blocks == 0 || self.early_quiet_blocks > self.end_quiet_blocks {
            return Err("early_quiet_blocks must be in 1..=end_quiet_blocks".into());
        }
        if self.max_utterance_blocks < self.start_loud_blocks {
            return Err("max_utterance_blocks must be >= start_loud_blocks".into());
        }
        Ok(())
    }
}

/// Why an utterance ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UtteranceEnd {
    Silence,
    MaxLength,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EndpointEvent {
    /// 4 loud blocks were seen and an utterance is now active.
    SpeechStarted,
    /// Quiet pause reached the early-request point (Opensky `prepare` hook).
    Prepare,
    /// Request an early transcription of the clip so far.
    EarlyTranscribe {
        audio: PcmAudio,
        attempt: usize,
        blocks: usize,
    },
    /// Speech resumed while an early transcription was pending; discard it.
    EarlyCancelled { attempt: usize },
    /// End of utterance; the audio includes trailing quiet blocks.
    Utterance {
        audio: PcmAudio,
        blocks: usize,
        early_pending: bool,
        early_attempts: usize,
        end: UtteranceEnd,
    },
}

pub struct Endpointer {
    config: EndpointerConfig,
    vad: Box<dyn Vad>,
    active: bool,
    loud_count: usize,
    quiet_count: usize,
    attempts: usize,
    pending_early: bool,
    pending_attempt: usize,
    parts: Vec<AudioBlock>,
}

impl std::fmt::Debug for Endpointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpointer")
            .field("config", &self.config)
            .field("active", &self.active)
            .field("loud_count", &self.loud_count)
            .field("quiet_count", &self.quiet_count)
            .field("attempts", &self.attempts)
            .field("pending_early", &self.pending_early)
            .field("buffered_blocks", &self.parts.len())
            .finish()
    }
}

impl Default for Endpointer {
    fn default() -> Self {
        Self::energy(EndpointerConfig::default())
    }
}

impl Endpointer {
    pub fn new(config: EndpointerConfig, vad: Box<dyn Vad>) -> Self {
        Self {
            config,
            vad,
            active: false,
            loud_count: 0,
            quiet_count: 0,
            attempts: 0,
            pending_early: false,
            pending_attempt: 0,
            parts: Vec::new(),
        }
    }

    /// Endpointer using the energy VAD with the default 380 threshold.
    pub fn energy(config: EndpointerConfig) -> Self {
        Self::new(config, Box::new(EnergyVad::default()))
    }

    pub fn with_energy_threshold(config: EndpointerConfig, threshold: f32) -> Self {
        Self::new(config, Box::new(EnergyVad::new(threshold)))
    }

    pub fn config(&self) -> &EndpointerConfig {
        &self.config
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn attempts(&self) -> usize {
        self.attempts
    }

    pub fn pending_early(&self) -> bool {
        self.pending_early
    }

    pub fn buffered_blocks(&self) -> usize {
        self.parts.len()
    }

    pub fn quiet_blocks(&self) -> usize {
        self.quiet_count
    }

    pub fn loud_blocks(&self) -> usize {
        self.loud_count
    }

    /// Reset all state (used on Stop/Esc/barge-in). Does not emit events.
    pub fn reset(&mut self) {
        self.active = false;
        self.loud_count = 0;
        self.quiet_count = 0;
        self.attempts = 0;
        self.pending_early = false;
        self.pending_attempt = 0;
        self.parts.clear();
    }

    pub fn cancel(&mut self) {
        self.reset();
    }

    /// Push one 20 ms block and return zero or more endpoint events.
    pub fn push(&mut self, block: &AudioBlock) -> Vec<EndpointEvent> {
        self.push_block(block)
    }

    pub fn push_blocks(&mut self, blocks: &[AudioBlock]) -> Vec<EndpointEvent> {
        let mut events = Vec::new();
        for block in blocks {
            events.extend(self.push_block(block));
        }
        events
    }

    fn push_block(&mut self, block: &AudioBlock) -> Vec<EndpointEvent> {
        let mut events = Vec::new();
        let speech = self.vad.is_speech(block);
        self.parts.push(block.clone());

        if !self.active {
            if self.parts.len() > self.config.max_prefix_blocks {
                let excess = self.parts.len() - self.config.max_prefix_blocks;
                self.parts.drain(..excess);
            }
            if speech {
                self.loud_count += 1;
            } else {
                self.loud_count = 0;
            }
            if self.loud_count >= self.config.start_loud_blocks {
                self.active = true;
                self.quiet_count = 0;
                self.attempts = 0;
                self.pending_early = false;
                self.pending_attempt = 0;
                events.push(EndpointEvent::SpeechStarted);
            }
            return events;
        }

        if speech {
            self.quiet_count = 0;
            if self.pending_early {
                let attempt = self.pending_attempt;
                self.pending_early = false;
                self.pending_attempt = 0;
                events.push(EndpointEvent::EarlyCancelled { attempt });
            }
        } else {
            self.quiet_count += 1;
        }

        if self.quiet_count == self.config.early_quiet_blocks {
            events.push(EndpointEvent::Prepare);
            let clip_len = self.parts.len();
            if self.config.max_early_attempts > 0
                && self.attempts < self.config.max_early_attempts
                && clip_len <= self.config.max_early_blocks
            {
                self.attempts += 1;
                self.pending_early = true;
                self.pending_attempt = self.attempts;
                events.push(EndpointEvent::EarlyTranscribe {
                    audio: PcmAudio::from_blocks(&self.parts),
                    attempt: self.attempts,
                    blocks: clip_len,
                });
            }
        }

        let max_hit = self.parts.len() >= self.config.max_utterance_blocks;
        let silence_hit = self.quiet_count >= self.config.end_quiet_blocks;
        if max_hit || silence_hit {
            let audio = PcmAudio::from_blocks(&self.parts);
            let blocks = self.parts.len();
            let early_pending = self.pending_early;
            let early_attempts = self.attempts;
            let end = if max_hit {
                UtteranceEnd::MaxLength
            } else {
                UtteranceEnd::Silence
            };
            self.reset();
            events.push(EndpointEvent::Utterance {
                audio,
                blocks,
                early_pending,
                early_attempts,
                end,
            });
        }

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn quiet() -> AudioBlock {
        AudioBlock::silence()
    }

    fn loud() -> AudioBlock {
        AudioBlock::loud()
    }

    fn collect(ep: &mut Endpointer, blocks: &[AudioBlock]) -> Vec<EndpointEvent> {
        ep.push_blocks(blocks)
    }

    struct ScriptedVad {
        script: VecDeque<bool>,
        calls: usize,
    }

    impl ScriptedVad {
        fn new(script: &[bool]) -> Self {
            Self {
                script: script.iter().copied().collect(),
                calls: 0,
            }
        }
    }

    impl Vad for ScriptedVad {
        fn is_speech(&mut self, _block: &AudioBlock) -> bool {
            self.calls += 1;
            self.script.pop_front().unwrap_or(false)
        }
    }

    #[test]
    fn constants_match_opensky() {
        assert_eq!(DEFAULT_START_LOUD_BLOCKS, 4);
        assert_eq!(DEFAULT_MAX_PREFIX_BLOCKS, 14);
        assert_eq!(DEFAULT_END_QUIET_BLOCKS, 13);
        assert_eq!(DEFAULT_EARLY_QUIET_BLOCKS, 6);
        assert_eq!(DEFAULT_MAX_EARLY_BLOCKS, 150);
        assert_eq!(DEFAULT_MAX_EARLY_ATTEMPTS, 2);
        assert_eq!(DEFAULT_MAX_UTTERANCE_BLOCKS, 1500);
        assert!(EndpointerConfig::default().validate().is_ok());
    }

    #[test]
    fn quiet_input_never_starts() {
        let mut ep = Endpointer::default();
        let events = collect(&mut ep, &vec![quiet(); 50]);
        assert!(events.is_empty());
        assert!(!ep.is_active());
        assert!(ep.buffered_blocks() <= DEFAULT_MAX_PREFIX_BLOCKS);
    }

    #[test]
    fn three_loud_blocks_do_not_start_four_do() {
        let mut ep = Endpointer::default();
        let events = collect(&mut ep, &[loud(), loud(), loud()]);
        assert!(events.is_empty());
        assert!(!ep.is_active());
        let events = ep.push(&loud());
        assert_eq!(events, vec![EndpointEvent::SpeechStarted]);
        assert!(ep.is_active());
    }

    #[test]
    fn non_consecutive_loud_blocks_do_not_start() {
        let mut ep = Endpointer::default();
        let events = collect(&mut ep, &[loud(), loud(), quiet(), loud(), loud(), loud()]);
        assert!(events.is_empty());
        assert!(!ep.is_active());
        assert_eq!(ep.loud_blocks(), 3);
    }

    #[test]
    fn prefix_kept_up_to_14_blocks() {
        let mut ep = Endpointer::default();
        // 20 quiet blocks, then 4 loud: at start the buffer is the last 14
        // blocks (10 quiet + 4 loud).
        collect(&mut ep, &vec![quiet(); 20]);
        let events = collect(&mut ep, &vec![loud(); 4]);
        assert_eq!(events, vec![EndpointEvent::SpeechStarted]);
        assert_eq!(ep.buffered_blocks(), 14);
        let utterance = ep.push_blocks(&vec![quiet(); 13]);
        let utt = utterance
            .into_iter()
            .find_map(|e| match e {
                EndpointEvent::Utterance { audio, blocks, .. } => Some((audio, blocks)),
                _ => None,
            })
            .unwrap();
        assert_eq!(utt.1, 14 + 13);
        assert_eq!(utt.0.len(), (14 + 13) * 320);
        assert_eq!(utt.0.sample_rate(), 16_000);
        // First 10 blocks are quiet, next 4 loud, trailing 13 quiet.
        let blocks = utt.0.to_blocks();
        assert_eq!(blocks.len(), 27);
        assert!(!blocks[0].is_loud_default());
        assert!(blocks[10].is_loud_default());
        assert!(blocks[13].is_loud_default());
        assert!(!blocks[14].is_loud_default());
    }

    #[test]
    fn early_request_at_six_quiet_blocks_and_end_at_thirteen() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        // 5 quiet: nothing yet.
        let events = ep.push_blocks(&vec![quiet(); 5]);
        assert!(events.is_empty());
        assert_eq!(ep.quiet_blocks(), 5);
        // 6th quiet: Prepare + EarlyTranscribe.
        let events = ep.push(&quiet());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], EndpointEvent::Prepare);
        match &events[1] {
            EndpointEvent::EarlyTranscribe {
                audio,
                attempt,
                blocks,
            } => {
                assert_eq!(*attempt, 1);
                assert_eq!(*blocks, 4 + 6);
                assert_eq!(audio.len(), 10 * 320);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(ep.pending_early());
        // 7..12 quiet: no more early requests.
        let events = ep.push_blocks(&vec![quiet(); 6]);
        assert!(events.is_empty());
        assert_eq!(ep.quiet_blocks(), 12);
        // 13th quiet ends the utterance with the early still pending.
        let events = ep.push(&quiet());
        assert_eq!(events.len(), 1);
        match &events[0] {
            EndpointEvent::Utterance {
                audio,
                blocks,
                early_pending,
                early_attempts,
                end,
            } => {
                assert_eq!(*blocks, 4 + 13);
                assert_eq!(audio.len(), 17 * 320);
                assert!(*early_pending);
                assert_eq!(*early_attempts, 1);
                assert_eq!(*end, UtteranceEnd::Silence);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!ep.is_active());
        assert!(!ep.pending_early());
        assert_eq!(ep.attempts(), 0);
        assert_eq!(ep.buffered_blocks(), 0);
    }

    #[test]
    fn early_cancelled_on_loud_resume_and_retried_on_next_pause() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        let events = ep.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { attempt: 1, .. })));
        // Loud resumes: cancel early, reset quiet.
        let events = ep.push(&loud());
        assert_eq!(events, vec![EndpointEvent::EarlyCancelled { attempt: 1 }]);
        assert!(!ep.pending_early());
        assert_eq!(ep.quiet_blocks(), 0);
        // 7 quiet blocks continue; 6 of them request attempt 2 (attempts < 2).
        let events = ep.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { attempt: 2, .. })));
        assert_eq!(ep.attempts(), 2);
        // Continue to end: 13 quiet total from last loud.
        let events = ep.push_blocks(&vec![quiet(); 7]);
        let utt = events
            .into_iter()
            .find_map(|e| match e {
                EndpointEvent::Utterance {
                    early_pending,
                    early_attempts,
                    ..
                } => Some((early_pending, early_attempts)),
                _ => None,
            })
            .unwrap();
        assert!(utt.0);
        assert_eq!(utt.1, 2);
    }

    #[test]
    fn at_most_two_early_attempts_per_utterance() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        let e1 = ep.push_blocks(&vec![quiet(); 6]);
        assert!(e1
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { attempt: 1, .. })));
        // Resume and pause again -> attempt 2.
        assert!(ep
            .push(&loud())
            .contains(&EndpointEvent::EarlyCancelled { attempt: 1 }));
        let e2 = ep.push_blocks(&vec![quiet(); 6]);
        assert!(e2
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { attempt: 2, .. })));
        // Resume and pause again -> Prepare only, no third attempt.
        assert!(ep
            .push(&loud())
            .contains(&EndpointEvent::EarlyCancelled { attempt: 2 }));
        let e3 = ep.push_blocks(&vec![quiet(); 6]);
        assert!(!e3
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { .. })));
        assert!(e3.contains(&EndpointEvent::Prepare));
        assert_eq!(ep.attempts(), 2);
        // Finish with final quiet blocks: no pending early.
        let e4 = ep.push_blocks(&vec![quiet(); 7]);
        let utt = e4
            .into_iter()
            .find_map(|e| match e {
                EndpointEvent::Utterance {
                    early_pending,
                    early_attempts,
                    ..
                } => Some((early_pending, early_attempts)),
                _ => None,
            })
            .unwrap();
        assert!(!utt.0);
        assert_eq!(utt.1, 2);
    }

    #[test]
    fn long_utterance_over_three_seconds_skips_early_but_still_ends() {
        let mut ep = Endpointer::default();
        // 4 start loud + 150 loud => 154 blocks; 6 quiet => 160 > 150 (3 s).
        collect(&mut ep, &vec![loud(); 4]);
        let events = collect(&mut ep, &vec![loud(); 150]);
        assert!(events.is_empty());
        let events = ep.push_blocks(&vec![quiet(); 6]);
        assert!(events.contains(&EndpointEvent::Prepare));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { .. })),
            "early must be skipped when clip > 150 blocks"
        );
        assert_eq!(ep.buffered_blocks(), 160);
        assert_eq!(ep.attempts(), 0);
        let events = ep.push_blocks(&vec![quiet(); 7]);
        let utt = events
            .into_iter()
            .find_map(|e| match e {
                EndpointEvent::Utterance {
                    blocks,
                    early_pending,
                    audio,
                    end,
                    ..
                } => Some((blocks, early_pending, audio, end)),
                _ => None,
            })
            .unwrap();
        assert_eq!(utt.0, 167);
        assert!(!utt.1);
        assert_eq!(utt.2.len(), 167 * 320);
        assert_eq!(utt.3, UtteranceEnd::Silence);
    }

    #[test]
    fn early_allowed_at_exactly_150_blocks() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        // 134 quiet -> total 138. Then 6 more quiet => 144? Let's target 150
        // at the 6th quiet: need 140 blocks before the 6 quiet => start 4 +
        // 136 loud = 140, then 6 quiet = 146. Need 144 before quiet:
        // 4 start + 140 loud = 144, + 6 quiet = 150 exactly.
        collect(&mut ep, &vec![loud(); 140]);
        let events = ep.push_blocks(&vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { blocks: 150, .. })));
    }

    #[test]
    fn early_skipped_at_151_blocks() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        collect(&mut ep, &vec![loud(); 141]); // 145 blocks
        let events = ep.push_blocks(&vec![quiet(); 6]); // 151 blocks
        assert!(!events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { .. })));
    }

    #[test]
    fn max_utterance_1500_blocks_force_ends_and_resets() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        let events = collect(&mut ep, &vec![loud(); 1495]);
        assert!(events.is_empty());
        // 1500th block ends and resets.
        let events = ep.push(&loud());
        assert_eq!(events.len(), 1);
        match &events[0] {
            EndpointEvent::Utterance {
                blocks,
                audio,
                early_pending,
                end,
                ..
            } => {
                assert_eq!(*blocks, 1500);
                assert_eq!(audio.len(), 1500 * 320);
                assert!(!early_pending);
                assert_eq!(*end, UtteranceEnd::MaxLength);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!ep.is_active());
        assert_eq!(ep.buffered_blocks(), 0);
        // Fresh utterance can begin right away.
        let events = collect(&mut ep, &vec![loud(); 4]);
        assert_eq!(events, vec![EndpointEvent::SpeechStarted]);
        assert!(ep.is_active());
    }

    #[test]
    fn max_utterance_with_pending_early_carries_flag() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        let events = collect(&mut ep, &vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { .. })));
        // Resume with loud blocks; quiet resets, pending early cancels first.
        let events = ep.push(&loud());
        assert!(events.contains(&EndpointEvent::EarlyCancelled { attempt: 1 }));
        // Fill to 1500; total currently 11 blocks.
        let events = collect(&mut ep, &vec![loud(); 1489]);
        match events.as_slice() {
            [EndpointEvent::Utterance {
                blocks: 1500,
                early_pending: false,
                end: UtteranceEnd::MaxLength,
                ..
            }] => {}
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn multiple_utterances_are_independent() {
        let mut ep = Endpointer::default();
        let events = collect(&mut ep, &vec![loud(); 4]);
        assert_eq!(events, vec![EndpointEvent::SpeechStarted]);
        let events = collect(&mut ep, &vec![quiet(); 13]);
        let count1 = events
            .iter()
            .filter(|e| matches!(e, EndpointEvent::Utterance { .. }))
            .count();
        assert_eq!(count1, 1);

        // Second utterance starts fresh: attempts reset.
        let events = collect(&mut ep, &vec![loud(); 4]);
        assert_eq!(events, vec![EndpointEvent::SpeechStarted]);
        let events = collect(&mut ep, &vec![quiet(); 6]);
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { attempt: 1, .. })));
        let events = collect(&mut ep, &vec![quiet(); 7]);
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::Utterance { .. })));
    }

    #[test]
    fn loud_resume_without_pending_early_emits_no_cancel() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        collect(&mut ep, &vec![quiet(); 5]);
        let events = ep.push(&loud());
        assert!(events.is_empty());
        assert_eq!(ep.quiet_blocks(), 0);
    }

    #[test]
    fn scripted_vad_swaps_in_for_energy() {
        // Loud waveform blocks are classified by the script, proving the
        // endpointer uses the Vad trait rather than direct RMS checks.
        let vad = ScriptedVad::new(&[
            false, false, false, false, true, true, true,
            true, // start on loud waveform blocks
            false, false, false, false, false, false, // 6 quiet -> early
        ]);
        let config = EndpointerConfig {
            max_early_blocks: 20,
            ..Default::default()
        };
        let mut ep = Endpointer::new(config, Box::new(vad));
        let mut events = Vec::new();
        for _ in 0..4 {
            events.extend(ep.push(&quiet()));
        }
        assert!(!ep.is_active());
        for _ in 0..4 {
            events.extend(ep.push(&quiet()));
        }
        assert!(events.contains(&EndpointEvent::SpeechStarted));
        for _ in 0..6 {
            events.extend(ep.push(&loud()));
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { .. })));
    }

    #[test]
    fn energy_threshold_is_configurable() {
        let mut ep = Endpointer::with_energy_threshold(EndpointerConfig::default(), 5000.0);
        // Default loud block RMS ~0.5*32767/sqrt(2) ~ 11585 > 5000 still loud;
        // use a quieter tone.
        let medium = AudioBlock::tone(440.0, 0.1); // rms ~ 2317
        assert!(medium.rms() < 5000.0);
        for _ in 0..4 {
            ep.push(&medium);
        }
        assert!(!ep.is_active());
        let mut ep = Endpointer::with_energy_threshold(EndpointerConfig::default(), 1000.0);
        for _ in 0..4 {
            ep.push(&medium);
        }
        assert!(ep.is_active());
    }

    #[test]
    fn disabled_early_attempts_never_request() {
        let config = EndpointerConfig {
            max_early_attempts: 0,
            ..Default::default()
        };
        let mut ep = Endpointer::energy(config);
        collect(&mut ep, &vec![loud(); 4]);
        let events = collect(&mut ep, &vec![quiet(); 13]);
        assert!(events.contains(&EndpointEvent::Prepare));
        assert!(!events
            .iter()
            .any(|e| matches!(e, EndpointEvent::EarlyTranscribe { .. })));
        assert!(events.iter().any(|e| matches!(
            e,
            EndpointEvent::Utterance {
                early_pending: false,
                ..
            }
        )));
    }

    #[test]
    fn reset_or_cancel_clears_state() {
        let mut ep = Endpointer::default();
        collect(&mut ep, &vec![loud(); 4]);
        collect(&mut ep, &vec![quiet(); 6]);
        assert!(ep.is_active());
        assert!(ep.pending_early());
        ep.cancel();
        assert!(!ep.is_active());
        assert!(!ep.pending_early());
        assert_eq!(ep.buffered_blocks(), 0);
        assert_eq!(ep.attempts(), 0);
        // No events on cancel; next quiet blocks do nothing.
        assert!(collect(&mut ep, &vec![quiet(); 20]).is_empty());
    }

    #[test]
    fn config_validation_rejects_bad_values() {
        let c = EndpointerConfig {
            start_loud_blocks: 0,
            ..Default::default()
        };
        assert!(c.validate().is_err());
        let c = EndpointerConfig {
            early_quiet_blocks: 14,
            ..Default::default()
        };
        assert!(c.validate().is_err());
        let c = EndpointerConfig {
            end_quiet_blocks: 0,
            ..Default::default()
        };
        assert!(c.validate().is_err());
        let c = EndpointerConfig {
            max_prefix_blocks: 0,
            ..Default::default()
        };
        assert!(c.validate().is_err());
    }
}
