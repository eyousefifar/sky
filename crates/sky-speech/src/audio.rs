//! Audio capture/playback traits, fakes, and cpal 0.15 backends.
//!
//! Capture is strictly session-scoped: `CpalCapture` does not open a stream
//! until `start()` is called and `stop()` drops it. Playback is a simple
//! blocking sink with an atomic stop flag for barge-in.

use crate::error::SpeechError;
use crate::pcm::{AudioBlock, PcmAudio, BLOCK_SAMPLES, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Session-scoped microphone capture. `start` returns a channel of 20 ms
/// blocks; `stop` ends the stream and releases the device.
pub trait AudioCapture: Send {
    fn start(&mut self) -> Result<Receiver<AudioBlock>, SpeechError>;
    fn stop(&mut self);
    fn is_running(&self) -> bool;
}

/// Blocking audio sink. `play` returns when playback finishes or `stop` is
/// called; `stop` is callable from another thread and must return promptly.
pub trait Playback: Send + Sync {
    fn play(&self, audio: &PcmAudio) -> Result<(), SpeechError>;
    fn stop(&self) -> Result<(), SpeechError>;
}

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

/// Scripted finite microphone: emits the provided blocks on `start`.
pub struct FakeCapture {
    blocks: Vec<AudioBlock>,
    start_count: AtomicUsize,
    stop_count: AtomicUsize,
    running: AtomicBool,
}

impl FakeCapture {
    pub fn new(blocks: Vec<AudioBlock>) -> Self {
        Self {
            blocks,
            start_count: AtomicUsize::new(0),
            stop_count: AtomicUsize::new(0),
            running: AtomicBool::new(false),
        }
    }

    pub fn from_blocks(blocks: &[AudioBlock]) -> Self {
        Self::new(blocks.to_vec())
    }

    pub fn start_count(&self) -> usize {
        self.start_count.load(Ordering::SeqCst)
    }

    pub fn stop_count(&self) -> usize {
        self.stop_count.load(Ordering::SeqCst)
    }
}

impl AudioCapture for FakeCapture {
    fn start(&mut self) -> Result<Receiver<AudioBlock>, SpeechError> {
        if self.running.load(Ordering::SeqCst) {
            return Err(SpeechError::Config("capture already running".into()));
        }
        self.start_count.fetch_add(1, Ordering::SeqCst);
        self.running.store(true, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        for block in &self.blocks {
            let _ = tx.send(block.clone());
        }
        Ok(rx)
    }

    fn stop(&mut self) {
        self.stop_count.fetch_add(1, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
struct FakePlaybackState {
    played: Vec<PcmAudio>,
    play_latencies_ms: Vec<u128>,
    stop_latencies_ms: Vec<u128>,
    stops: usize,
    plays_started: usize,
    fail_next_plays: usize,
    delay: Duration,
}

/// Recording fake playback. Supports simulated latency (`with_delay`) that
/// can be interrupted by `stop`, and deterministic failure injection.
pub struct FakePlayback {
    state: Mutex<FakePlaybackState>,
    cv: Condvar,
    stop_gen: AtomicU64,
}

impl Default for FakePlayback {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePlayback {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakePlaybackState {
                played: Vec::new(),
                play_latencies_ms: Vec::new(),
                stop_latencies_ms: Vec::new(),
                stops: 0,
                plays_started: 0,
                fail_next_plays: 0,
                delay: Duration::ZERO,
            }),
            cv: Condvar::new(),
            stop_gen: AtomicU64::new(0),
        }
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.state.get_mut().unwrap().delay = delay;
        self
    }

    pub fn with_failing_next_plays(mut self, count: usize) -> Self {
        self.state.get_mut().unwrap().fail_next_plays = count;
        self
    }

    pub fn set_delay(&self, delay: Duration) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).delay = delay;
    }

    pub fn fail_next_plays(&self, count: usize) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fail_next_plays = count;
    }

    pub fn played(&self) -> Vec<PcmAudio> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .played
            .clone()
    }

    pub fn played_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .played
            .len()
    }

    pub fn stops(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stops
    }

    pub fn plays_started(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .plays_started
    }

    pub fn play_latencies_ms(&self) -> Vec<u128> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .play_latencies_ms
            .clone()
    }

    pub fn stop_latencies_ms(&self) -> Vec<u128> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop_latencies_ms
            .clone()
    }

    pub fn wait_for_plays_started(&self, count: usize, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.plays_started < count {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }

    pub fn wait_for_played(&self, count: usize, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.played.len() < count {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }
}

impl Playback for FakePlayback {
    fn play(&self, audio: &PcmAudio) -> Result<(), SpeechError> {
        let started = Instant::now();
        let generation = self.stop_gen.load(Ordering::SeqCst);
        let (delay, fail) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.plays_started += 1;
            let fail = state.fail_next_plays > 0;
            if fail {
                state.fail_next_plays -= 1;
            }
            self.cv.notify_all();
            (state.delay, fail)
        };
        if !delay.is_zero() {
            let deadline = Instant::now() + delay;
            loop {
                if self.stop_gen.load(Ordering::SeqCst) != generation {
                    return Ok(());
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                thread::sleep((deadline - now).min(Duration::from_millis(5)));
            }
        }
        if self.stop_gen.load(Ordering::SeqCst) != generation {
            return Ok(());
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.play_latencies_ms.push(started.elapsed().as_millis());
        if fail {
            self.cv.notify_all();
            return Err(SpeechError::Audio("fake playback failure".into()));
        }
        state.played.push(audio.clone());
        self.cv.notify_all();
        Ok(())
    }

    fn stop(&self) -> Result<(), SpeechError> {
        let started = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stops += 1;
        state.stop_latencies_ms.push(started.elapsed().as_millis());
        self.stop_gen.fetch_add(1, Ordering::SeqCst);
        self.cv.notify_all();
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// cpal capture
// ---------------------------------------------------------------------------

struct ActiveCapture {
    stop_tx: Sender<()>,
    join: Option<JoinHandle<()>>,
}

/// Microphone capture via cpal, always 16 kHz mono 20 ms blocks. A dedicated
/// thread owns the cpal stream (cpal streams are not Send across platforms).
pub struct CpalCapture {
    device_name: Option<String>,
    active: Option<ActiveCapture>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl Default for CpalCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl CpalCapture {
    pub fn new() -> Self {
        Self {
            device_name: None,
            active: None,
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_device(name: impl Into<String>) -> Self {
        Self {
            device_name: Some(name.into()),
            active: None,
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    pub fn device_name(&self) -> Option<&str> {
        self.device_name.as_deref()
    }

    pub fn list_input_devices() -> Result<Vec<String>, SpeechError> {
        let host = cpal::default_host();
        let devices = host.input_devices().map_err(|e| {
            SpeechError::Unavailable(format!("cannot enumerate input devices: {e}"))
        })?;
        let mut names = Vec::new();
        for device in devices {
            if let Ok(name) = device.name() {
                names.push(name);
            }
        }
        Ok(names)
    }

    pub fn take_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

impl AudioCapture for CpalCapture {
    fn start(&mut self) -> Result<Receiver<AudioBlock>, SpeechError> {
        if self.active.is_some() {
            return Err(SpeechError::Config("capture already running".into()));
        }
        let device_name = self.device_name.clone();
        let (block_tx, block_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), SpeechError>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let last_error = Arc::clone(&self.last_error);
        let handle = thread::spawn(move || {
            match build_capture_stream(device_name.as_deref(), block_tx, last_error) {
                Ok(stream) => {
                    if let Err(e) = stream.play() {
                        let _ = ready_tx.send(Err(SpeechError::Audio(format!(
                            "failed to start input stream: {e}"
                        ))));
                        return;
                    }
                    let _ = ready_tx.send(Ok(()));
                    let _ = stop_rx.recv();
                    let _ = stream.pause();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        });
        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.active = Some(ActiveCapture {
                    stop_tx,
                    join: Some(handle),
                });
                Ok(block_rx)
            }
            Ok(Err(e)) => {
                drop(stop_tx);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                let _ = handle.join();
                Err(SpeechError::Audio(
                    "capture thread exited during setup".into(),
                ))
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut active) = self.active.take() {
            let _ = active.stop_tx.send(());
            if let Some(join) = active.join.take() {
                let _ = join.join();
            }
        }
    }

    fn is_running(&self) -> bool {
        self.active.is_some()
    }
}

impl Drop for CpalCapture {
    fn drop(&mut self) {
        AudioCapture::stop(self);
    }
}

fn supported_input_format(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16 | SampleFormat::I32
    )
}

fn build_capture_stream(
    device_name: Option<&str>,
    tx: Sender<AudioBlock>,
    last_error: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, SpeechError> {
    let host = cpal::default_host();
    let device = match device_name {
        Some(name) => {
            let devices = host.input_devices().map_err(|e| {
                SpeechError::Unavailable(format!("cannot enumerate input devices: {e}"))
            })?;
            let mut found = None;
            for device in devices {
                if device.name().ok().as_deref() == Some(name) {
                    found = Some(device);
                    break;
                }
            }
            found.ok_or_else(|| {
                SpeechError::Unavailable(format!("input device not found: {name}"))
            })?
        }
        None => host
            .default_input_device()
            .ok_or_else(|| SpeechError::Unavailable("no microphone input device".into()))?,
    };
    let display_name = device.name().unwrap_or_else(|_| "<input>".into());
    let target_rate = cpal::SampleRate(SAMPLE_RATE);
    let mut ranges = device
        .supported_input_configs()
        .map_err(|e| {
            SpeechError::Audio(format!(
                "cannot query input configs for {display_name}: {e}"
            ))
        })?
        .collect::<Vec<_>>();
    ranges.retain(|r| {
        supported_input_format(r.sample_format())
            && r.min_sample_rate() <= target_rate
            && target_rate <= r.max_sample_rate()
    });
    ranges.sort_by_key(|r| (if r.channels() == 1 { 0u16 } else { 1u16 }, r.channels()));
    let range = ranges.into_iter().next().ok_or_else(|| {
        SpeechError::Unavailable(format!(
            "input device '{display_name}' does not support 16 kHz capture"
        ))
    })?;
    let supported = range.try_with_sample_rate(target_rate).ok_or_else(|| {
        SpeechError::Unavailable(format!(
            "input device '{display_name}' rejected 16 kHz sample rate"
        ))
    })?;
    let sample_format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels;
    let err_cb = move |err: cpal::StreamError| {
        let mut slot = last_error.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(err.to_string());
        }
    };
    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            &config,
            make_input_callback(channels, tx, |s: f32| s),
            err_cb,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            &config,
            make_input_callback(channels, tx, |s: i16| s as f32 / 32768.0),
            err_cb,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream::<u16, _, _>(
            &config,
            make_input_callback(channels, tx, |s: u16| (s as f32 - 32768.0) / 32768.0),
            err_cb,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream::<i32, _, _>(
            &config,
            make_input_callback(channels, tx, |s: i32| s as f32 / 2_147_483_648.0),
            err_cb,
            None,
        ),
        other => {
            return Err(SpeechError::Audio(format!(
                "unsupported input sample format: {other:?}"
            )))
        }
    }
    .map_err(|e| {
        SpeechError::Audio(format!(
            "failed to build input stream for {display_name}: {e}"
        ))
    })?;
    Ok(stream)
}

fn make_input_callback<T, F>(
    channels: u16,
    tx: Sender<AudioBlock>,
    convert: F,
) -> impl FnMut(&[T], &cpal::InputCallbackInfo) + Send + 'static
where
    T: cpal::SizedSample + Send + 'static,
    F: Fn(T) -> f32 + Send + 'static,
{
    let channels = channels.max(1) as usize;
    let mut acc: Vec<f32> = Vec::with_capacity(BLOCK_SAMPLES);
    move |data: &[T], _info: &cpal::InputCallbackInfo| {
        for frame in data.chunks(channels) {
            if frame.is_empty() {
                continue;
            }
            let mut sum = 0.0f32;
            for &sample in frame {
                sum += convert(sample);
            }
            acc.push(sum / frame.len() as f32);
            if acc.len() >= BLOCK_SAMPLES {
                let block = AudioBlock::from_f32(&acc[..BLOCK_SAMPLES]);
                acc.clear();
                let _ = tx.send(block);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// cpal playback
// ---------------------------------------------------------------------------

/// Linear-interpolation resampler for int16 PCM.
pub fn resample_linear(samples: &[i16], from_rate: u32, to_rate: u32) -> Vec<i16> {
    if samples.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return samples.to_vec();
    }
    let out_len =
        ((samples.len() as f64 * to_rate as f64 / from_rate as f64).round() as usize).max(1);
    let ratio = from_rate as f64 / to_rate as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let i0 = pos.floor() as usize;
        let frac = (pos - i0 as f64) as f32;
        let a = *samples.get(i0).unwrap_or_else(|| samples.last().unwrap()) as f32;
        let b = *samples.get(i0 + 1).or_else(|| samples.last()).unwrap_or(&0) as f32;
        out.push(((a * (1.0 - frac) + b * frac).round()).clamp(-32768.0, 32767.0) as i16);
    }
    out
}

/// Simple cpal output sink: resamples mono PCM to the device's default
/// config, plays it on a temporary stream and blocks until finished or stopped.
pub struct CpalPlayback {
    device_name: Option<String>,
    cancel: Arc<AtomicBool>,
    play_lock: Mutex<()>,
}

impl Default for CpalPlayback {
    fn default() -> Self {
        Self::new()
    }
}

impl CpalPlayback {
    pub fn new() -> Self {
        Self {
            device_name: None,
            cancel: Arc::new(AtomicBool::new(false)),
            play_lock: Mutex::new(()),
        }
    }

    pub fn with_device(name: impl Into<String>) -> Self {
        Self {
            device_name: Some(name.into()),
            cancel: Arc::new(AtomicBool::new(false)),
            play_lock: Mutex::new(()),
        }
    }

    pub fn device_name(&self) -> Option<&str> {
        self.device_name.as_deref()
    }

    pub fn list_output_devices() -> Result<Vec<String>, SpeechError> {
        let host = cpal::default_host();
        let devices = host.output_devices().map_err(|e| {
            SpeechError::Unavailable(format!("cannot enumerate output devices: {e}"))
        })?;
        let mut names = Vec::new();
        for device in devices {
            if let Ok(name) = device.name() {
                names.push(name);
            }
        }
        Ok(names)
    }

    fn resolve_device(&self) -> Result<(cpal::Device, cpal::SupportedStreamConfig), SpeechError> {
        let host = cpal::default_host();
        let device = match &self.device_name {
            Some(name) => {
                let devices = host.output_devices().map_err(|e| {
                    SpeechError::Unavailable(format!("cannot enumerate output devices: {e}"))
                })?;
                let mut found = None;
                for device in devices {
                    if device.name().ok().as_deref() == Some(name.as_str()) {
                        found = Some(device);
                        break;
                    }
                }
                found.ok_or_else(|| {
                    SpeechError::Unavailable(format!("output device not found: {name}"))
                })?
            }
            None => host
                .default_output_device()
                .ok_or_else(|| SpeechError::Unavailable("no audio output device".into()))?,
        };
        let display_name = device.name().unwrap_or_else(|_| "<output>".into());
        let supported = device.default_output_config().map_err(|e| {
            SpeechError::Audio(format!(
                "cannot query output config for {display_name}: {e}"
            ))
        })?;
        Ok((device, supported))
    }
}

impl Playback for CpalPlayback {
    fn play(&self, audio: &PcmAudio) -> Result<(), SpeechError> {
        let _guard = self.play_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.cancel.store(false, Ordering::SeqCst);
        if audio.is_empty() {
            return Ok(());
        }
        let (device, supported) = self.resolve_device()?;
        let sample_format = supported.sample_format();
        if !supported_input_format(sample_format) {
            return Err(SpeechError::Audio(format!(
                "unsupported output sample format: {sample_format:?}"
            )));
        }
        let config = supported.config();
        let target_rate = config.sample_rate.0;
        let resampled = resample_linear(audio.samples(), audio.sample_rate(), target_rate);
        let mono: Arc<Vec<f32>> = Arc::new(
            resampled
                .iter()
                .map(|&s| s as f32 / 32768.0)
                .collect::<Vec<_>>(),
        );
        let total = mono.len();
        let cursor = Arc::new(AtomicUsize::new(0));
        let channels = config.channels.max(1) as usize;
        let cancel = Arc::clone(&self.cancel);
        let err_cb = |_err: cpal::StreamError| {};
        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
                &config,
                make_output_callback(
                    channels,
                    mono.clone(),
                    cursor.clone(),
                    cancel.clone(),
                    |v| v,
                ),
                err_cb,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
                &config,
                make_output_callback(
                    channels,
                    mono.clone(),
                    cursor.clone(),
                    cancel.clone(),
                    |v| (v.clamp(-1.0, 1.0) * 32767.0) as i16,
                ),
                err_cb,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream::<u16, _, _>(
                &config,
                make_output_callback(
                    channels,
                    mono.clone(),
                    cursor.clone(),
                    cancel.clone(),
                    |v| ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16,
                ),
                err_cb,
                None,
            ),
            SampleFormat::I32 => device.build_output_stream::<i32, _, _>(
                &config,
                make_output_callback(
                    channels,
                    mono.clone(),
                    cursor.clone(),
                    cancel.clone(),
                    |v| (v.clamp(-1.0, 1.0) * 2_147_483_647.0) as i32,
                ),
                err_cb,
                None,
            ),
            other => {
                return Err(SpeechError::Audio(format!(
                    "unsupported output sample format: {other:?}"
                )))
            }
        }
        .map_err(|e| SpeechError::Audio(format!("failed to build output stream: {e}")))?;
        stream
            .play()
            .map_err(|e| SpeechError::Audio(format!("failed to start output stream: {e}")))?;
        while cursor.load(Ordering::Relaxed) < total && !self.cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
        let _ = stream.pause();
        Ok(())
    }

    fn stop(&self) -> Result<(), SpeechError> {
        self.cancel.store(true, Ordering::SeqCst);
        Ok(())
    }
}

fn make_output_callback<T, F>(
    channels: usize,
    samples: Arc<Vec<f32>>,
    cursor: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    convert: F,
) -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static
where
    T: cpal::SizedSample + Send + 'static,
    F: Fn(f32) -> T + Send + 'static,
{
    let channels = channels.max(1);
    let total = samples.len();
    move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
        let silent = T::EQUILIBRIUM;
        if cancel.load(Ordering::Relaxed) {
            for sample in data.iter_mut() {
                *sample = silent;
            }
            return;
        }
        for frame in data.chunks_mut(channels) {
            let idx = cursor.load(Ordering::Relaxed);
            if idx < total {
                let value = samples[idx];
                cursor.fetch_add(1, Ordering::Relaxed);
                let out = convert(value);
                for sample in frame.iter_mut() {
                    *sample = out;
                }
            } else {
                for sample in frame.iter_mut() {
                    *sample = silent;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_linear_preserves_constant_and_length() {
        let input = vec![1000i16; 2400];
        let out = resample_linear(&input, 24_000, 48_000);
        assert_eq!(out.len(), 4800);
        assert!(out.iter().all(|&s| s == 1000));
        let down = resample_linear(&input, 48_000, 24_000);
        assert_eq!(down.len(), 1200);
        assert!(down.iter().all(|&s| s == 1000));
        assert!(resample_linear(&[], 16_000, 48_000).is_empty());
        assert_eq!(resample_linear(&[1, 2, 3], 16_000, 16_000), vec![1, 2, 3]);
        // Linearly interpolates between 0 and 100.
        let interp = resample_linear(&[0, 100], 2, 4);
        assert_eq!(interp.len(), 4);
        assert!(interp[0] == 0 || interp[0] == 1);
        assert!(interp.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn fake_capture_scripted_blocks_and_state() {
        let blocks = vec![AudioBlock::loud(), AudioBlock::silence()];
        let mut cap = FakeCapture::new(blocks.clone());
        assert!(!cap.is_running());
        assert_eq!(cap.start_count(), 0);
        let rx = AudioCapture::start(&mut cap).unwrap();
        assert!(cap.is_running());
        assert_eq!(cap.start_count(), 1);
        // Starting twice is an explicit error.
        assert!(AudioCapture::start(&mut cap).is_err());
        let received: Vec<AudioBlock> = rx.iter().collect();
        assert_eq!(received, blocks);
        AudioCapture::stop(&mut cap);
        assert!(!cap.is_running());
        assert_eq!(cap.stop_count(), 1);
        // Restartable.
        let _rx2 = AudioCapture::start(&mut cap).unwrap();
        assert!(cap.is_running());
    }

    #[test]
    fn fake_playback_records_clips_stops_and_latency() {
        let playback = FakePlayback::new();
        let a = PcmAudio::tone(440.0, 20, 24_000, 0.2);
        let b = PcmAudio::tone(880.0, 20, 24_000, 0.2);
        playback.play(&a).unwrap();
        playback.play(&b).unwrap();
        assert_eq!(playback.played(), vec![a, b]);
        assert_eq!(playback.played_count(), 2);
        assert_eq!(playback.stops(), 0);
        playback.stop().unwrap();
        assert_eq!(playback.stops(), 1);
        assert_eq!(playback.play_latencies_ms().len(), 2);
        assert_eq!(playback.stop_latencies_ms().len(), 1);
    }

    #[test]
    fn fake_playback_failure_does_not_record_clip_and_recovers() {
        let playback = FakePlayback::new().with_failing_next_plays(1);
        let audio = PcmAudio::silence(10, 24_000);
        let err = playback.play(&audio).unwrap_err();
        assert!(matches!(err, SpeechError::Audio(_)));
        assert_eq!(playback.played_count(), 0);
        playback.play(&audio).unwrap();
        assert_eq!(playback.played_count(), 1);
    }

    #[test]
    fn fake_playback_stop_interrupts_delayed_play() {
        let playback = Arc::new(FakePlayback::new().with_delay(Duration::from_millis(500)));
        let p2 = Arc::clone(&playback);
        let audio = PcmAudio::silence(10, 24_000);
        let handle = thread::spawn(move || p2.play(&audio));
        assert!(playback.wait_for_plays_started(1, Duration::from_secs(2)));
        let started = Instant::now();
        playback.stop().unwrap();
        handle.join().unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_millis(300));
        assert_eq!(playback.played_count(), 0);
        assert_eq!(playback.stops(), 1);
    }

    #[test]
    fn fake_playback_wait_helpers_work() {
        let playback = Arc::new(FakePlayback::new().with_delay(Duration::from_millis(40)));
        let p2 = Arc::clone(&playback);
        let audio = PcmAudio::silence(10, 24_000);
        let handle = thread::spawn(move || p2.play(&audio));
        assert!(playback.wait_for_played(1, Duration::from_secs(2)));
        handle.join().unwrap().unwrap();
        assert_eq!(playback.played(), vec![PcmAudio::silence(10, 24_000)]);
    }

    #[test]
    #[ignore = "live audio device test; run explicitly"]
    fn live_cpal_capture_smoke() {
        let mut capture = CpalCapture::new();
        let rx = AudioCapture::start(&mut capture).expect("start microphone");
        let block = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("receive 20 ms block");
        assert_eq!(block.samples().len(), BLOCK_SAMPLES);
        AudioCapture::stop(&mut capture);
        assert!(!capture.is_running());
    }

    #[test]
    #[ignore = "live audio device test; run explicitly"]
    fn live_cpal_playback_smoke() {
        let playback = CpalPlayback::new();
        let audio = PcmAudio::tone(440.0, 80, 24_000, 0.1);
        playback.play(&audio).expect("play tone");
        playback.stop().expect("stop playback");
    }
}
