//! App speech integration: explicitly invoked microphone capture through
//! `sky_speech::SpeechPipeline` and answer TTS through `TtsRouter`/
//! `SpeechQueue`/`Playback`.
//!
//! All blocking engine/capture/playback work runs on dedicated worker threads;
//! the GPUI foreground only sends commands and applies events. No microphone
//! stream is opened when idle; Stop/Esc/new turn cancel capture, discard late
//! ASR results and stop TTS playback (barge-in). Engines come from
//! `SpeechEnginesConfig::from_env` in production and injected fakes in tests.

use crate::services::events::{AppEvent, EventQueue, SpeechScope};
use crate::services::turns::UiWake;
use sky_core::Session;
use sky_speech::{
    AsrEngine, AudioCapture, CpalCapture, CpalPlayback, EndpointerConfig, Playback, SpeechEngines,
    SpeechEnginesConfig, SpeechPipeline, SpeechQueue, TtsEngine, TtsOptions,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Speech engine boundary. Production builds from `SKY_SPEECH_*`; tests inject
/// deterministic fakes.
pub trait SpeechEnginesProvider: Send + Sync {
    fn build_asr(&self) -> Result<Arc<dyn AsrEngine>, String>;
    fn build_tts(&self) -> Result<Arc<dyn TtsEngine>, String>;
}

/// Capture device factory. Production returns a fresh `CpalCapture` only when
/// a listening session is explicitly started; tests inject scripted fakes.
pub trait CaptureFactory: Send + Sync {
    fn create(&self) -> Box<dyn AudioCapture>;
}

pub struct FnCaptureFactory<F>(pub F);

impl<F> CaptureFactory for FnCaptureFactory<F>
where
    F: Fn() -> Box<dyn AudioCapture> + Send + Sync,
{
    fn create(&self) -> Box<dyn AudioCapture> {
        (self.0)()
    }
}

struct EnvSpeechEngines {
    cache: Mutex<Option<SpeechEngines>>,
}

impl Default for EnvSpeechEngines {
    fn default() -> Self {
        Self {
            cache: Mutex::new(None),
        }
    }
}

impl EnvSpeechEngines {
    fn with_engines<T>(&self, project: impl FnOnce(&SpeechEngines) -> T) -> Result<T, String> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "speech engine cache lock poisoned".to_string())?;
        if guard.is_none() {
            let config = SpeechEnginesConfig::from_env()
                .map_err(|e| format!("speech configuration error: {e}"))?;
            let engines = config
                .build()
                .map_err(|e| format!("speech engine unavailable: {e}"))?;
            *guard = Some(engines);
        }
        Ok(project(guard.as_ref().expect("engine cache populated")))
    }
}

impl SpeechEnginesProvider for EnvSpeechEngines {
    fn build_asr(&self) -> Result<Arc<dyn AsrEngine>, String> {
        self.with_engines(|engines| engines.asr.clone())
    }

    fn build_tts(&self) -> Result<Arc<dyn TtsEngine>, String> {
        self.with_engines(|engines| engines.tts.clone() as Arc<dyn TtsEngine>)
    }
}

struct CpalCaptureFactory;

impl CaptureFactory for CpalCaptureFactory {
    fn create(&self) -> Box<dyn AudioCapture> {
        Box::new(CpalCapture::new())
    }
}

struct ListenHandle {
    epoch: u64,
    stop: Arc<AtomicBool>,
}

struct ListenSlot {
    current: Option<Arc<ListenHandle>>,
}

enum TtsCommand {
    Speak {
        text: String,
        epoch: u64,
        session: Session,
    },
    Stop,
    Shutdown,
}

/// Owns the explicitly invoked microphone worker and the TTS controller
/// thread. Cheap to construct; no capture/TTS engine is opened until used.
pub struct SpeechService {
    provider: Arc<dyn SpeechEnginesProvider>,
    capture_factory: Arc<dyn CaptureFactory>,
    playback: Arc<dyn Playback>,
    queue: EventQueue,
    wake: UiWake,
    listen: Arc<Mutex<ListenSlot>>,
    tts_queue: Arc<Mutex<Option<Arc<SpeechQueue>>>>,
    tts_tx: Sender<TtsCommand>,
    tts_join: Mutex<Option<JoinHandle<()>>>,
}

impl SpeechService {
    pub fn production(queue: EventQueue, wake: UiWake) -> Self {
        Self::with_deps(
            Arc::new(EnvSpeechEngines::default()),
            Arc::new(CpalCaptureFactory),
            Arc::new(CpalPlayback::new()),
            queue,
            wake,
        )
    }

    pub fn with_deps(
        provider: Arc<dyn SpeechEnginesProvider>,
        capture_factory: Arc<dyn CaptureFactory>,
        playback: Arc<dyn Playback>,
        queue: EventQueue,
        wake: UiWake,
    ) -> Self {
        let listen = Arc::new(Mutex::new(ListenSlot { current: None }));
        let tts_queue = Arc::new(Mutex::new(None));
        let (tts_tx, tts_rx) = mpsc::channel();
        let provider_worker = provider.clone();
        let playback_worker = playback.clone();
        let queue_worker = queue.clone();
        let wake_worker = wake.clone();
        let tts_queue_worker = tts_queue.clone();
        let tts_join = thread::Builder::new()
            .name("sky-tts".into())
            .spawn(move || {
                tts_worker(
                    provider_worker,
                    playback_worker,
                    queue_worker,
                    wake_worker,
                    tts_queue_worker,
                    tts_rx,
                )
            })
            .ok();
        Self {
            provider,
            capture_factory,
            playback,
            queue,
            wake,
            listen,
            tts_queue,
            tts_tx,
            tts_join: Mutex::new(tts_join),
        }
    }

    /// True while a capture worker/session is active (may be false while the
    /// worker is still unwinding after cancel).
    pub fn is_listening(&self) -> bool {
        self.listen
            .lock()
            .map(|slot| slot.current.is_some())
            .unwrap_or(false)
    }

    /// Explicitly invoked microphone session for `epoch`. Starts capture and
    /// ASR config on a background thread; reports `SpeechStarted`/`SpeechError`/
    /// `VoiceTranscript` events.
    pub fn start_listening(
        &self,
        epoch: u64,
        session: Session,
        language: Option<String>,
    ) -> Result<(), String> {
        let handle = Arc::new(ListenHandle {
            epoch,
            stop: Arc::new(AtomicBool::new(false)),
        });
        {
            let mut slot = self
                .listen
                .lock()
                .map_err(|_| "listen state lock poisoned".to_string())?;
            if let Some(previous) = slot.current.take() {
                previous.stop.store(true, Ordering::SeqCst);
            }
            slot.current = Some(handle.clone());
        }
        let provider = self.provider.clone();
        let capture_factory = self.capture_factory.clone();
        let queue = self.queue.clone();
        let wake = self.wake.clone();
        let listen = self.listen.clone();
        let worker_handle = handle.clone();
        let spawned = thread::Builder::new()
            .name("sky-mic".into())
            .spawn(move || {
                mic_worker(
                    epoch,
                    session,
                    language,
                    provider,
                    capture_factory,
                    queue,
                    wake,
                    listen,
                    worker_handle,
                );
            });
        if spawned.is_err() {
            clear_listen_handle(&self.listen, &handle);
            return Err("failed to spawn microphone worker".into());
        }
        Ok(())
    }

    /// Cancel capture/pipeline for the current listen session. Non-blocking;
    /// the capture worker stops the device and drops the pipeline.
    pub fn cancel_listening(&self) {
        if let Ok(mut slot) = self.listen.lock() {
            if let Some(handle) = slot.current.take() {
                handle.stop.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Queue an answer for TTS if its turn epoch is still current. Engine
    /// initialization and synthesis run on background threads; failures arrive
    /// as `AppEvent::SpeechError { scope: Tts }`.
    pub fn speak(&self, text: &str, epoch: u64, session: Session) {
        if text.trim().is_empty() {
            return;
        }
        let _ = self.tts_tx.send(TtsCommand::Speak {
            text: text.to_string(),
            epoch,
            session,
        });
    }

    /// Barge-in/Stop: stop audible playback immediately and clear/abort the
    /// speech queue. Safe to call when nothing is speaking.
    pub fn stop_speech(&self) {
        let _ = self.playback.stop();
        let _ = self.tts_tx.send(TtsCommand::Stop);
    }

    pub fn stop_all(&self) {
        self.cancel_listening();
        self.stop_speech();
    }

    /// Poll runtime TTS/playback errors recorded by the speech queue worker
    /// (engine failures/panics never leave the queue stuck busy).
    pub fn take_errors(&self) -> Vec<String> {
        if let Ok(guard) = self.tts_queue.lock() {
            if let Some(queue) = guard.as_ref() {
                return queue.take_errors();
            }
        }
        Vec::new()
    }

    /// Stop capture/playback and join the TTS worker so sidecars are reaped.
    pub fn shutdown(&mut self) {
        self.cancel_listening();
        let _ = self.playback.stop();
        let _ = self.tts_tx.send(TtsCommand::Shutdown);
        if let Ok(mut guard) = self.tts_join.lock() {
            if let Some(join) = guard.take() {
                let _ = join.join();
            }
        }
    }
}

impl Drop for SpeechService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn clear_listen_handle(listen: &Arc<Mutex<ListenSlot>>, handle: &Arc<ListenHandle>) {
    if let Ok(mut slot) = listen.lock() {
        let same = slot
            .current
            .as_ref()
            .map(|cur| Arc::ptr_eq(cur, handle))
            .unwrap_or(false);
        if same {
            slot.current = None;
        }
    }
}

fn push_event(queue: &EventQueue, wake: &UiWake, event: AppEvent) {
    queue.push(event);
    wake.wake();
}

#[allow(clippy::too_many_arguments)]
fn mic_worker(
    epoch: u64,
    session: Session,
    language: Option<String>,
    provider: Arc<dyn SpeechEnginesProvider>,
    capture_factory: Arc<dyn CaptureFactory>,
    queue: EventQueue,
    wake: UiWake,
    listen: Arc<Mutex<ListenSlot>>,
    handle: Arc<ListenHandle>,
) {
    let stopped = || handle.stop.load(Ordering::SeqCst) || !session.is_current(epoch);
    let asr = match provider.build_asr() {
        Ok(asr) => asr,
        Err(error) => {
            if !stopped() {
                push_event(
                    &queue,
                    &wake,
                    AppEvent::SpeechError {
                        epoch,
                        scope: SpeechScope::Mic,
                        message: error,
                    },
                );
            }
            clear_listen_handle(&listen, &handle);
            return;
        }
    };
    if stopped() {
        clear_listen_handle(&listen, &handle);
        return;
    }
    let mut capture = capture_factory.create();
    let rx = match capture.start() {
        Ok(rx) => rx,
        Err(error) => {
            if !stopped() {
                push_event(
                    &queue,
                    &wake,
                    AppEvent::SpeechError {
                        epoch,
                        scope: SpeechScope::Mic,
                        message: error.to_string(),
                    },
                );
            }
            clear_listen_handle(&listen, &handle);
            return;
        }
    };
    if stopped() {
        capture.stop();
        clear_listen_handle(&listen, &handle);
        return;
    }
    push_event(&queue, &wake, AppEvent::SpeechStarted { epoch });
    let options = sky_speech::AsrOptions {
        language,
        ..Default::default()
    };
    let mut pipeline =
        SpeechPipeline::new(asr, options, EndpointerConfig::default(), session.clone());
    let mut ended = false;
    while !stopped() && !ended {
        let block = match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(block) => block,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if !stopped() {
                    push_event(
                        &queue,
                        &wake,
                        AppEvent::SpeechError {
                            epoch,
                            scope: SpeechScope::Mic,
                            message: "microphone stream ended".into(),
                        },
                    );
                }
                break;
            }
        };
        for event in pipeline.push(&block) {
            match event {
                sky_speech::PipelineEvent::Transcript { result, used_early } => {
                    let text = result.text.trim().to_string();
                    if text.is_empty() {
                        if !stopped() {
                            push_event(
                                &queue,
                                &wake,
                                AppEvent::SpeechError {
                                    epoch,
                                    scope: SpeechScope::Mic,
                                    message: "empty voice transcript".into(),
                                },
                            );
                        }
                    } else if !stopped() {
                        push_event(
                            &queue,
                            &wake,
                            AppEvent::VoiceTranscript {
                                epoch,
                                text,
                                used_early,
                            },
                        );
                    }
                    ended = true;
                }
                sky_speech::PipelineEvent::TranscriptFailed { error } => {
                    if !stopped() {
                        push_event(
                            &queue,
                            &wake,
                            AppEvent::SpeechError {
                                epoch,
                                scope: SpeechScope::Mic,
                                message: error,
                            },
                        );
                    }
                    ended = true;
                }
                _ => {}
            }
            if ended {
                break;
            }
        }
    }
    capture.stop();
    clear_listen_handle(&listen, &handle);
}

fn tts_worker(
    provider: Arc<dyn SpeechEnginesProvider>,
    playback: Arc<dyn Playback>,
    queue: EventQueue,
    wake: UiWake,
    shared_queue: Arc<Mutex<Option<Arc<SpeechQueue>>>>,
    rx: Receiver<TtsCommand>,
) {
    // The queue uses a private session so `queue.stop()` barge-in never bumps
    // the app turn epoch; stale-answer freshness is checked against the app
    // session passed with each Speak command.
    let mut speech_queue: Option<Arc<SpeechQueue>> = None;
    while let Ok(command) = rx.recv() {
        match command {
            TtsCommand::Speak {
                text,
                epoch,
                session,
            } => {
                if !session.is_current(epoch) {
                    continue;
                }
                if speech_queue.is_none() {
                    match provider.build_tts() {
                        Ok(engine) => {
                            let created = Arc::new(SpeechQueue::new(
                                engine,
                                playback.clone(),
                                TtsOptions::default(),
                                Session::new(),
                            ));
                            if let Ok(mut guard) = shared_queue.lock() {
                                *guard = Some(created.clone());
                            }
                            speech_queue = Some(created);
                        }
                        Err(error) => {
                            push_event(
                                &queue,
                                &wake,
                                AppEvent::SpeechError {
                                    epoch,
                                    scope: SpeechScope::Tts,
                                    message: error,
                                },
                            );
                            continue;
                        }
                    }
                }
                if !session.is_current(epoch) {
                    continue;
                }
                if let Some(speech_queue) = &speech_queue {
                    if let Err(error) = speech_queue.speak(&text) {
                        push_event(
                            &queue,
                            &wake,
                            AppEvent::SpeechError {
                                epoch,
                                scope: SpeechScope::Tts,
                                message: error.to_string(),
                            },
                        );
                    }
                }
            }
            TtsCommand::Stop => {
                if let Some(speech_queue) = &speech_queue {
                    let _ = speech_queue.stop();
                } else {
                    let _ = playback.stop();
                }
            }
            TtsCommand::Shutdown => {
                if let Some(speech_queue) = &speech_queue {
                    let _ = speech_queue.stop();
                }
                break;
            }
        }
    }
    if let Ok(mut guard) = shared_queue.lock() {
        *guard = None;
    }
    if let Some(speech_queue) = speech_queue.take() {
        let _ = speech_queue.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_speech::{AudioBlock, FakeAsr, FakeCapture, FakePlayback, FakeTts, PcmAudio};

    struct TestProvider {
        asr: Arc<FakeAsr>,
        tts: Arc<FakeTts>,
        asr_error: Option<String>,
        tts_error: Option<String>,
    }

    impl TestProvider {
        fn ok(asr: Arc<FakeAsr>, tts: Arc<FakeTts>) -> Self {
            Self {
                asr,
                tts,
                asr_error: None,
                tts_error: None,
            }
        }
    }

    impl SpeechEnginesProvider for TestProvider {
        fn build_asr(&self) -> Result<Arc<dyn AsrEngine>, String> {
            if let Some(error) = &self.asr_error {
                Err(error.clone())
            } else {
                Ok(self.asr.clone())
            }
        }
        fn build_tts(&self) -> Result<Arc<dyn TtsEngine>, String> {
            if let Some(error) = &self.tts_error {
                Err(error.clone())
            } else {
                Ok(self.tts.clone())
            }
        }
    }

    struct SharedCapture(Arc<Mutex<FakeCapture>>);

    impl AudioCapture for SharedCapture {
        fn start(&mut self) -> Result<Receiver<AudioBlock>, sky_speech::SpeechError> {
            self.0.lock().unwrap().start()
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().stop();
        }
        fn is_running(&self) -> bool {
            self.0.lock().unwrap().is_running()
        }
    }

    fn blocks_with_speech() -> Vec<AudioBlock> {
        let mut blocks = vec![AudioBlock::loud(); 4];
        blocks.extend(vec![AudioBlock::silence(); 13]);
        blocks
    }

    fn wait_for<F: FnMut() -> bool>(mut cond: F, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if cond() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn mic_requires_explicit_start_and_reports_missing_engine_error() {
        let provider = TestProvider {
            asr: Arc::new(FakeAsr::new()),
            tts: Arc::new(FakeTts::new()),
            asr_error: Some("SKY_SPEECH_WHISPER_PROGRAM is required".into()),
            tts_error: None,
        };
        let queue = EventQueue::new();
        let capture = Arc::new(Mutex::new(FakeCapture::new(blocks_with_speech())));
        let capture_for_factory = capture.clone();
        let service = SpeechService::with_deps(
            Arc::new(provider),
            Arc::new(FnCaptureFactory(move || {
                Box::new(SharedCapture(capture_for_factory.clone())) as Box<dyn AudioCapture>
            })),
            Arc::new(FakePlayback::new()),
            queue.clone(),
            UiWake::none(),
        );
        // No capture started just by constructing the service.
        assert_eq!(capture.lock().unwrap().start_count(), 0);
        let session = Session::new();
        service
            .start_listening(session.current(), session, None)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut found = None;
        while std::time::Instant::now() < deadline && found.is_none() {
            for event in queue.drain() {
                if let AppEvent::SpeechError { message, .. } = event {
                    found = Some(message);
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(found.unwrap().contains("SKY_SPEECH_WHISPER_PROGRAM"));
        // Config failure happened before any capture device was opened.
        assert_eq!(capture.lock().unwrap().start_count(), 0);
        assert!(!service.is_listening());
    }

    #[test]
    fn transcript_event_and_cancel_stop_capture() {
        let asr = Arc::new(FakeAsr::scripted(&["label Hello"]));
        let provider = TestProvider::ok(asr, Arc::new(FakeTts::new()));
        let queue = EventQueue::new();
        let capture = Arc::new(Mutex::new(FakeCapture::new(blocks_with_speech())));
        let capture_for_factory = capture.clone();
        let service = SpeechService::with_deps(
            Arc::new(provider),
            Arc::new(FnCaptureFactory(move || {
                Box::new(SharedCapture(capture_for_factory.clone())) as Box<dyn AudioCapture>
            })),
            Arc::new(FakePlayback::new()),
            queue.clone(),
            UiWake::none(),
        );
        let session = Session::new();
        let epoch = session.current();
        service
            .start_listening(epoch, session.clone(), None)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut events = Vec::new();
        while std::time::Instant::now() < deadline {
            events.extend(queue.drain());
            if events
                .iter()
                .any(|e| matches!(e, AppEvent::VoiceTranscript { .. }))
            {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, AppEvent::SpeechStarted { epoch: e_epoch } if *e_epoch == epoch)));
        let transcript = events
            .iter()
            .find_map(|e| match e {
                AppEvent::VoiceTranscript { text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("expected transcript event");
        assert_eq!(transcript, "label Hello");
        assert!(wait_for(
            || capture.lock().unwrap().stop_count() >= 1,
            Duration::from_secs(2)
        ));
        assert!(!service.is_listening());
        // New start then cancel releases the capture device.
        let next_epoch = session.bump();
        service
            .start_listening(next_epoch, session.clone(), None)
            .unwrap();
        assert!(wait_for(
            || capture.lock().unwrap().start_count() >= 2,
            Duration::from_secs(2)
        ));
        service.cancel_listening();
        assert!(wait_for(
            || capture.lock().unwrap().stop_count() >= 2,
            Duration::from_secs(2)
        ));
    }

    #[test]
    fn tts_enqueues_answer_and_barge_in_stops_playback() {
        let tts = Arc::new(FakeTts::new().with_audio(PcmAudio::tone(440.0, 200, 24_000, 0.1)));
        let provider = TestProvider::ok(Arc::new(FakeAsr::new()), tts.clone());
        let queue = EventQueue::new();
        let playback = Arc::new(FakePlayback::new().with_delay(Duration::from_millis(200)));
        let service = SpeechService::with_deps(
            Arc::new(provider),
            Arc::new(FnCaptureFactory(|| {
                Box::new(FakeCapture::new(vec![])) as Box<dyn AudioCapture>
            })),
            playback.clone(),
            queue.clone(),
            UiWake::none(),
        );
        let session = Session::new();
        let epoch = session.current();
        service.speak("Hello there.", epoch, session.clone());
        assert!(tts.wait_for_calls(1, Duration::from_secs(2)));
        assert!(playback.wait_for_plays_started(1, Duration::from_secs(2)));
        service.stop_speech();
        assert!(wait_for(|| playback.stops() >= 2, Duration::from_secs(2)));
        assert!(tts.wait_idle(Duration::from_secs(2)));
        // Stale answer epoch is never synthesized.
        tts.clear_calls();
        session.bump();
        service.speak("Stale answer.", epoch, session.clone());
        service.stop_speech();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(tts.call_count(), 0);
    }

    #[test]
    fn tts_missing_engine_emits_explicit_error() {
        let provider = TestProvider {
            asr: Arc::new(FakeAsr::new()),
            tts: Arc::new(FakeTts::new()),
            asr_error: None,
            tts_error: Some("SKY_SPEECH_TTS_EN_URL is required".into()),
        };
        let queue = EventQueue::new();
        let service = SpeechService::with_deps(
            Arc::new(provider),
            Arc::new(FnCaptureFactory(|| {
                Box::new(FakeCapture::new(vec![])) as Box<dyn AudioCapture>
            })),
            Arc::new(FakePlayback::new()),
            queue.clone(),
            UiWake::none(),
        );
        let session = Session::new();
        service.speak("hello", session.current(), session);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut found = None;
        while std::time::Instant::now() < deadline {
            for event in queue.drain() {
                if let AppEvent::SpeechError {
                    scope: SpeechScope::Tts,
                    message,
                    ..
                } = event
                {
                    found = Some(message);
                }
            }
            if found.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(found.unwrap().contains("SKY_SPEECH_TTS_EN_URL"));
    }

    #[test]
    fn tts_runtime_error_is_pollable_and_queue_not_stuck() {
        let tts = Arc::new(FakeTts::new().with_error("engine down"));
        let provider = TestProvider::ok(Arc::new(FakeAsr::new()), tts);
        let queue = EventQueue::new();
        let service = SpeechService::with_deps(
            Arc::new(provider),
            Arc::new(FnCaptureFactory(|| {
                Box::new(FakeCapture::new(vec![])) as Box<dyn AudioCapture>
            })),
            Arc::new(FakePlayback::new()),
            queue,
            UiWake::none(),
        );
        let session = Session::new();
        service.speak("hello", session.current(), session);
        let mut errors = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while errors.is_empty() && std::time::Instant::now() < deadline {
            errors = service.take_errors();
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            errors.iter().any(|e| e.contains("engine down")),
            "{errors:?}"
        );
        // Another answer can still be enqueued after a failed one.
        let session2 = Session::new();
        service.speak("hello again", session2.current(), session2);
    }
}
