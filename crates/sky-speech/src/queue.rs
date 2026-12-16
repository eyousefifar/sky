//! Sentence-streamed speech queue with barge-in / epoch cancellation.

use crate::audio::Playback;
use crate::error::SpeechError;
use crate::tts::{split_complete_sentences, split_sentences, TtsEngine, TtsOptions};
use sky_core::Session;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Job {
    text: String,
    epoch: u64,
}

#[derive(Debug, Default)]
struct InnerState {
    pending: VecDeque<Job>,
    partial: String,
    busy: bool,
    shutdown: bool,
    errors: Vec<String>,
}

struct Inner {
    state: Mutex<InnerState>,
    cv: Condvar,
    engine: Arc<dyn TtsEngine>,
    playback: Arc<dyn Playback>,
    options: TtsOptions,
    session: Session,
}

impl Inner {
    fn record_error(&self, message: String) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.errors.push(message);
        self.cv.notify_all();
    }

    fn worker_loop(&self) {
        loop {
            let job = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if state.shutdown {
                        return;
                    }
                    if let Some(job) = state.pending.pop_front() {
                        state.busy = true;
                        break Some(job);
                    }
                    state = self.cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            };
            let Some(job) = job else {
                return;
            };

            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !self.session.is_current(job.epoch) {
                    return;
                }
                match self.engine.synthesize(&job.text, &self.options) {
                    Ok(audio) => {
                        // Drop late synthesis results after Stop/barge-in.
                        if self.session.is_current(job.epoch) {
                            if let Err(e) = self.playback.play(&audio) {
                                self.record_error(format!("playback error: {e}"));
                            }
                        }
                    }
                    Err(e) => self.record_error(format!("tts error: {e}")),
                }
            }))
            .is_err();
            if panicked {
                // A panicking engine/playback adapter must not poison the
                // worker and leave the queue permanently "busy".
                self.record_error("speech worker panic".into());
            }

            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.busy = false;
            self.cv.notify_all();
        }
    }
}

/// Plays sentences in order, synthesizing the next sentence while the previous
/// one is audible. `stop` clears queued/partial text, bumps the session epoch
/// and stops playback; late synthesis results are discarded.
pub struct SpeechQueue {
    inner: Arc<Inner>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for SpeechQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechQueue")
            .field("speaking", &self.is_speaking())
            .field("pending", &self.pending_count())
            .finish()
    }
}

impl SpeechQueue {
    pub fn new(
        engine: Arc<dyn TtsEngine>,
        playback: Arc<dyn Playback>,
        options: TtsOptions,
        session: Session,
    ) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::new(InnerState::default()),
            cv: Condvar::new(),
            engine,
            playback,
            options,
            session,
        });
        let worker_inner = Arc::clone(&inner);
        let worker = thread::spawn(move || worker_inner.worker_loop());
        Self {
            inner,
            worker: Some(worker),
        }
    }

    pub fn session(&self) -> &Session {
        &self.inner.session
    }

    /// Enqueue all complete sentences of a full text response.
    pub fn speak(&self, text: &str) -> Result<(), SpeechError> {
        let sentences = split_sentences(text);
        self.enqueue_sentences(sentences)
    }

    /// Enqueue a single already-split sentence.
    pub fn push_sentence(&self, sentence: impl Into<String>) -> Result<(), SpeechError> {
        let sentence = sentence.into();
        let trimmed = sentence.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let text = trimmed.to_string();
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return Err(SpeechError::Process("speech queue is shut down".into()));
        }
        let epoch = self.inner.session.current();
        state.pending.push_back(Job { text, epoch });
        self.inner.cv.notify_all();
        Ok(())
    }

    /// Feed streaming text (e.g. from the LLM). Complete sentences are queued
    /// immediately; an unterminated tail is buffered until `finish_text`.
    pub fn push_text(&self, delta: &str) -> Result<(), SpeechError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return Err(SpeechError::Process("speech queue is shut down".into()));
        }
        state.partial.push_str(delta);
        let (complete, remainder) = split_complete_sentences(&state.partial);
        state.partial = remainder;
        let epoch = self.inner.session.current();
        for sentence in complete {
            state.pending.push_back(Job {
                text: sentence,
                epoch,
            });
        }
        self.inner.cv.notify_all();
        Ok(())
    }

    /// Flush any buffered streaming tail as a sentence.
    pub fn finish_text(&self) -> Result<(), SpeechError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return Err(SpeechError::Process("speech queue is shut down".into()));
        }
        let partial = std::mem::take(&mut state.partial);
        let sentences = split_sentences(&partial);
        let epoch = self.inner.session.current();
        for sentence in sentences {
            state.pending.push_back(Job {
                text: sentence,
                epoch,
            });
        }
        self.inner.cv.notify_all();
        Ok(())
    }

    fn enqueue_sentences(&self, sentences: Vec<String>) -> Result<(), SpeechError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return Err(SpeechError::Process("speech queue is shut down".into()));
        }
        let epoch = self.inner.session.current();
        for sentence in sentences {
            state.pending.push_back(Job {
                text: sentence,
                epoch,
            });
        }
        self.inner.cv.notify_all();
        Ok(())
    }

    /// Barge-in: invalidate the current turn, clear queued/partial text and
    /// stop playback immediately. The worker drops any in-flight synthesis
    /// result when it returns.
    pub fn stop(&self) -> Result<(), SpeechError> {
        self.inner.session.bump();
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending.clear();
            state.partial.clear();
            self.inner.cv.notify_all();
        }
        self.inner.playback.stop()
    }

    pub fn is_speaking(&self) -> bool {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.busy || !state.pending.is_empty()
    }

    pub fn pending_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .len()
    }

    pub fn partial_text(&self) -> String {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .partial
            .clone()
    }

    pub fn errors(&self) -> Vec<String> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .errors
            .clone()
    }

    pub fn take_errors(&self) -> Vec<String> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut state.errors)
    }

    /// Wait until the queue is empty and the worker is idle (for tests/UI).
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.busy || !state.pending.is_empty() {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .inner
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }
}

impl Drop for SpeechQueue {
    fn drop(&mut self) {
        let was_busy = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            state.pending.clear();
            self.inner.cv.notify_all();
            state.busy
        };
        if was_busy {
            let _ = self.inner.playback.stop();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::FakeGate;
    use crate::audio::FakePlayback;
    use crate::pcm::PcmAudio;
    use crate::tts::{FakeTts, TtsRouter};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn queue_with_fake(
        engine: Arc<dyn TtsEngine>,
        playback: Arc<FakePlayback>,
        session: Session,
    ) -> SpeechQueue {
        SpeechQueue::new(engine, playback, TtsOptions::default(), session)
    }

    /// TTS whose audio length encodes the text length, to verify play order.
    struct LengthTts;
    impl TtsEngine for LengthTts {
        fn synthesize(&self, text: &str, _options: &TtsOptions) -> Result<PcmAudio, SpeechError> {
            Ok(PcmAudio::silence(
                (text.chars().count() as u32) * 10,
                24_000,
            ))
        }
        fn name(&self) -> &str {
            "length-tts"
        }
    }

    #[test]
    fn synthesizes_and_plays_sentences_in_order() {
        let tts = Arc::new(LengthTts);
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts, Arc::clone(&playback), Session::new());
        queue.speak("Hi. Hello world! Bye.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        let played = playback.played();
        assert_eq!(played.len(), 3);
        // "Hi." 3 chars -> 30 ms (720 samples), "Hello world!" 12 -> 120 ms,
        // "Bye." 4 -> 40 ms.
        assert_eq!(played[0].len(), 720);
        assert_eq!(played[1].len(), 2880);
        assert_eq!(played[2].len(), 960);
        assert!(!queue.is_speaking());
        assert_eq!(queue.pending_count(), 0);
        assert!(queue.errors().is_empty());
    }

    #[test]
    fn streaming_text_emits_complete_sentences_and_flushes_tail() {
        let tts = Arc::new(FakeTts::new());
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());

        queue.push_text("Hello. Wor").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.texts(), vec!["Hello."]);
        assert_eq!(queue.partial_text(), "Wor");

        queue.push_text("ld! Done").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.texts(), vec!["Hello.", "World!"]);
        assert_eq!(queue.partial_text(), "Done");

        queue.finish_text().unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.texts(), vec!["Hello.", "World!", "Done"]);
        assert_eq!(playback.played_count(), 3);
        assert_eq!(queue.partial_text(), "");
    }

    #[test]
    fn router_inside_queue_routes_sentences_by_script() {
        let en = Arc::new(FakeTts::new().with_name("en"));
        let fa = Arc::new(FakeTts::new().with_name("fa"));
        let router = Arc::new(TtsRouter::new(en.clone(), fa.clone()));
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(router, Arc::clone(&playback), Session::new());
        queue.speak("Hello there. سلام دنیا. Goodbye.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(en.texts(), vec!["Hello there.", "Goodbye."]);
        assert_eq!(fa.texts(), vec!["سلام دنیا."]);
        assert_eq!(playback.played_count(), 3);
    }

    #[test]
    fn stop_with_gated_synthesis_clears_queue_and_drops_late_result() {
        let gate = FakeGate::new();
        let tts = Arc::new(FakeTts::new().with_gate(gate.clone()));
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());

        queue.speak("One. Two. Three.").unwrap();
        assert!(tts.wait_for_calls(1, Duration::from_secs(2)));
        assert_eq!(queue.pending_count(), 2);
        queue.stop().unwrap();
        assert_eq!(playback.stops(), 1);
        assert_eq!(queue.pending_count(), 0);
        gate.release();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        // The in-flight synthesis completed after stop: its audio must be dropped.
        assert_eq!(playback.played_count(), 0);
        assert!(tts.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.call_count(), 1);
        assert!(!queue.is_speaking());

        // The queue recovers and plays new text after barge-in.
        queue.speak("Fresh.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.texts(), vec!["One.", "Fresh."]);
        assert_eq!(playback.played_count(), 1);
    }

    #[test]
    fn barge_in_interrupts_blocking_playback() {
        let tts = Arc::new(FakeTts::new());
        let playback = Arc::new(FakePlayback::new().with_delay(Duration::from_millis(600)));
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());

        queue.speak("A long sentence.").unwrap();
        assert!(playback.wait_for_plays_started(1, Duration::from_secs(2)));
        let started = Instant::now();
        queue.stop().unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert!(started.elapsed() < Duration::from_millis(300));
        assert_eq!(playback.stops(), 1);
        assert_eq!(playback.played_count(), 0);
    }

    #[test]
    fn external_epoch_bump_discards_pending_and_late_results() {
        let gate = FakeGate::new();
        let tts = Arc::new(FakeTts::new().with_gate(gate.clone()));
        let playback = Arc::new(FakePlayback::new());
        let session = Session::new();
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), session.clone());

        queue.speak("One. Two.").unwrap();
        assert!(tts.wait_for_calls(1, Duration::from_secs(2)));
        session.bump();
        gate.release();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(playback.played_count(), 0);
        assert_eq!(playback.stops(), 0);
        assert_eq!(tts.call_count(), 1);
        assert_eq!(queue.pending_count(), 0);
    }

    #[test]
    fn playback_error_leaves_queue_usable() {
        let tts = Arc::new(FakeTts::new());
        let playback = Arc::new(FakePlayback::new().with_failing_next_plays(1));
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());

        queue.speak("First. Second.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(playback.played_count(), 1);
        let errors = queue.take_errors();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("playback error"));
        assert!(!queue.is_speaking());

        queue.speak("Third.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(playback.played_count(), 2);
        assert_eq!(tts.texts(), vec!["First.", "Second.", "Third."]);
    }

    #[test]
    fn synthesis_error_leaves_queue_usable_and_not_stuck() {
        let tts = Arc::new(FakeTts::new().with_error("engine offline"));
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());
        queue.speak("One. Two.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(playback.played_count(), 0);
        assert_eq!(queue.errors().len(), 2);
        assert!(!queue.is_speaking());
        // stop while idle is safe and still stops playback.
        queue.stop().unwrap();
        assert_eq!(playback.stops(), 1);
        queue.stop().unwrap();
        assert_eq!(playback.stops(), 2);
    }

    #[test]
    fn stop_clears_streaming_partial_text() {
        let tts = Arc::new(FakeTts::new());
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());
        queue.push_text("partial without punctuation").unwrap();
        assert_eq!(queue.partial_text(), "partial without punctuation");
        queue.stop().unwrap();
        assert_eq!(queue.partial_text(), "");
        queue.finish_text().unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.call_count(), 0);
        // Post-stop streaming uses the new epoch and works.
        queue.push_text("New sentence. Tail").unwrap();
        queue.finish_text().unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.texts(), vec!["New sentence.", "Tail"]);
    }

    #[test]
    fn empty_and_whitespace_input_enqueues_nothing() {
        let tts = Arc::new(FakeTts::new());
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());
        queue.speak("   \n  ").unwrap();
        queue.push_sentence("   ").unwrap();
        queue.push_text("").unwrap();
        queue.finish_text().unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(tts.call_count(), 0);
        assert_eq!(playback.played_count(), 0);
    }

    #[test]
    fn panicking_engine_does_not_leave_queue_stuck() {
        struct PanicOnceTts {
            panicked: AtomicUsize,
        }
        impl TtsEngine for PanicOnceTts {
            fn synthesize(
                &self,
                text: &str,
                _options: &TtsOptions,
            ) -> Result<PcmAudio, SpeechError> {
                if self.panicked.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("engine exploded");
                }
                Ok(PcmAudio::silence(
                    (text.chars().count() as u32) * 10,
                    24_000,
                ))
            }
            fn name(&self) -> &str {
                "panic-once-tts"
            }
        }
        let tts = Arc::new(PanicOnceTts {
            panicked: AtomicUsize::new(0),
        });
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts, Arc::clone(&playback), Session::new());
        queue.speak("One. Two.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert!(!queue.is_speaking());
        let errors = queue.take_errors();
        assert!(
            errors.iter().any(|e| e.contains("panic")),
            "errors={errors:?}"
        );
        // The second sentence still played and the queue recovers.
        assert_eq!(playback.played_count(), 1);
        queue.speak("Three.").unwrap();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        assert_eq!(playback.played_count(), 2);
    }

    #[test]
    fn drop_joins_worker_without_orphan_thread() {
        let gate = FakeGate::new();
        let tts = Arc::new(FakeTts::new().with_gate(gate.clone()));
        let playback = Arc::new(FakePlayback::new());
        let queue = queue_with_fake(tts.clone(), Arc::clone(&playback), Session::new());
        queue.speak("One.").unwrap();
        assert!(tts.wait_for_calls(1, Duration::from_secs(2)));
        gate.release();
        assert!(queue.wait_idle(Duration::from_secs(2)));
        drop(queue);
        assert_eq!(tts.in_flight(), 0);
    }

    #[test]
    fn concurrent_enqueue_from_two_threads_preserves_all_sentences() {
        let tts = Arc::new(FakeTts::new());
        let playback = Arc::new(FakePlayback::new());
        let queue = Arc::new(queue_with_fake(
            tts.clone(),
            Arc::clone(&playback),
            Session::new(),
        ));
        let count = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for i in 0..4 {
            let q = Arc::clone(&queue);
            let c = Arc::clone(&count);
            handles.push(thread::spawn(move || {
                q.speak(&format!("Thread {i} sentence.")).unwrap();
                c.fetch_add(1, Ordering::SeqCst);
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(count.load(Ordering::SeqCst), 4);
        // Wait on queue while Arc still held; drop after.
        assert!(queue.wait_idle(Duration::from_secs(3)));
        assert_eq!(tts.call_count(), 4);
        assert_eq!(playback.played_count(), 4);
    }
}
