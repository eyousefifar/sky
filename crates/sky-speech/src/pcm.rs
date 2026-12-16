//! PCM types and WAV helpers.
//!
//! Capture and ASR use 16 kHz mono int16 audio in 20 ms blocks (320 samples).
//! TTS audio is commonly 24 kHz mono int16.

use crate::error::SpeechError;
use hound::{SampleFormat, WavSpec, WavWriter};
use std::borrow::Cow;
use std::f32::consts::TAU;
use std::io::Cursor;
use std::path::Path;

pub const SAMPLE_RATE: u32 = 16_000;
pub const TTS_SAMPLE_RATE: u32 = 24_000;
pub const BLOCK_MS: u32 = 20;
pub const BLOCK_SAMPLES: usize = (SAMPLE_RATE as usize * BLOCK_MS as usize) / 1000;
pub const BLOCK_SECONDS: f32 = BLOCK_MS as f32 / 1000.0;
/// Default energy threshold used by the endpointer (RMS of int16 samples).
pub const DEFAULT_LOUD_THRESHOLD: f32 = 380.0;

/// One 20 ms block of 16 kHz mono audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioBlock {
    samples: [i16; BLOCK_SAMPLES],
}

impl Default for AudioBlock {
    fn default() -> Self {
        Self::silence()
    }
}

impl AudioBlock {
    pub fn new(samples: [i16; BLOCK_SAMPLES]) -> Self {
        Self { samples }
    }

    /// Build a block from interleaved input, zero-padding or truncating to
    /// exactly [`BLOCK_SAMPLES`].
    pub fn from_samples(samples: &[i16]) -> Self {
        let mut out = [0i16; BLOCK_SAMPLES];
        let n = samples.len().min(BLOCK_SAMPLES);
        out[..n].copy_from_slice(&samples[..n]);
        Self { samples: out }
    }

    /// Convert normalized float samples to int16 with clamping.
    /// Non-finite values become silence.
    pub fn from_f32(samples: &[f32]) -> Self {
        let mut out = [0i16; BLOCK_SAMPLES];
        let n = samples.len().min(BLOCK_SAMPLES);
        for (dst, &src) in out.iter_mut().zip(samples.iter().take(n)) {
            *dst = f32_to_i16(src);
        }
        Self { samples: out }
    }

    pub fn silence() -> Self {
        Self {
            samples: [0; BLOCK_SAMPLES],
        }
    }

    /// A 220 Hz-ish tone block; handy for synthetic speech in tests.
    pub fn tone(freq_hz: f32, amplitude: f32) -> Self {
        let mut out = [0i16; BLOCK_SAMPLES];
        for (i, dst) in out.iter_mut().enumerate() {
            let t = i as f32 / SAMPLE_RATE as f32;
            let v = (TAU * freq_hz * t).sin() * amplitude;
            *dst = f32_to_i16(v);
        }
        Self { samples: out }
    }

    /// A block loud enough to pass the default energy threshold.
    pub fn loud() -> Self {
        Self::tone(440.0, 0.5)
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    pub fn into_samples(self) -> [i16; BLOCK_SAMPLES] {
        self.samples
    }

    /// Root-mean-square level of the block.
    pub fn rms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = self.samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum / self.samples.len() as f64).sqrt() as f32
    }

    /// True if the block's energy exceeds `threshold` (default 380).
    pub fn is_loud(&self, threshold: f32) -> bool {
        self.rms() > threshold
    }

    pub fn is_loud_default(&self) -> bool {
        self.is_loud(DEFAULT_LOUD_THRESHOLD)
    }
}

fn f32_to_i16(value: f32) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}

/// Fix data chunk length when a writer left it unset (`0`/`0xFFFFFFFF`) or
/// longer than the actual payload (streaming WAV headers).
fn patch_wav_data_len(bytes: &[u8]) -> Cow<'_, [u8]> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Cow::Borrowed(bytes);
    }
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let declared = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;
        if id == b"data" {
            let available = bytes.len() - data_start;
            if declared == 0 || declared > available {
                let mut out = bytes.to_vec();
                out[offset + 4..offset + 8].copy_from_slice(&(available as u32).to_le_bytes());
                return Cow::Owned(out);
            }
            return Cow::Borrowed(bytes);
        }
        let padded = declared.saturating_add(declared & 1);
        match data_start.checked_add(padded) {
            Some(next) if next <= bytes.len() => offset = next,
            _ => break,
        }
    }
    Cow::Borrowed(bytes)
}

/// Mono PCM audio in memory. `sample_rate` is kept so TTS output (24 kHz) and
/// ASR input (16 kHz) can travel through the same type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmAudio {
    sample_rate: u32,
    samples: Vec<i16>,
}

impl PcmAudio {
    pub fn new(sample_rate: u32, samples: Vec<i16>) -> Self {
        Self {
            sample_rate,
            samples,
        }
    }

    pub fn empty() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            samples: Vec::new(),
        }
    }

    pub fn silence(duration_ms: u32, sample_rate: u32) -> Self {
        let len = (sample_rate as u64 * duration_ms as u64 / 1000) as usize;
        Self {
            sample_rate,
            samples: vec![0; len],
        }
    }

    /// Synthesize a sine tone. Handy for tests and synthetic playback.
    pub fn tone(freq_hz: f32, duration_ms: u32, sample_rate: u32, amplitude: f32) -> Self {
        let len = (sample_rate as u64 * duration_ms as u64 / 1000) as usize;
        let mut samples = Vec::with_capacity(len);
        for i in 0..len {
            let t = i as f32 / sample_rate as f32;
            samples.push(f32_to_i16((TAU * freq_hz * t).sin() * amplitude));
        }
        Self {
            sample_rate,
            samples,
        }
    }

    /// Concatenate captured 20 ms blocks into 16 kHz PCM.
    pub fn from_blocks(blocks: &[AudioBlock]) -> Self {
        let mut samples = Vec::with_capacity(blocks.len() * BLOCK_SAMPLES);
        for block in blocks {
            samples.extend_from_slice(block.samples());
        }
        Self {
            sample_rate: SAMPLE_RATE,
            samples,
        }
    }

    /// Split into 20 ms blocks at 16 kHz, zero-padding the final partial block.
    pub fn to_blocks(&self) -> Vec<AudioBlock> {
        if self.sample_rate != SAMPLE_RATE {
            // Blocks are defined at 16 kHz; callers should resample first.
            // Still produce something deterministic rather than panicking.
        }
        let mut blocks = Vec::new();
        for chunk in self.samples.chunks(BLOCK_SAMPLES) {
            blocks.push(AudioBlock::from_samples(chunk));
        }
        blocks
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    pub fn into_samples(self) -> Vec<i16> {
        self.samples
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn duration_ms(&self) -> u32 {
        if self.sample_rate == 0 {
            return 0;
        }
        ((self.samples.len() as u64 * 1000) / self.sample_rate as u64) as u32
    }

    pub fn rms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = self.samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum / self.samples.len() as f64).sqrt() as f32
    }

    /// Linear-interpolation resample to a new rate.
    pub fn resample(&self, target_rate: u32) -> PcmAudio {
        if target_rate == self.sample_rate || self.samples.is_empty() {
            return PcmAudio::new(target_rate, self.samples.clone());
        }
        let out_len = ((self.samples.len() as f64 * target_rate as f64 / self.sample_rate as f64)
            .round() as usize)
            .max(1);
        let ratio = self.sample_rate as f64 / target_rate as f64;
        let mut out = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let i0 = pos.floor() as usize;
            let frac = (pos - i0 as f64) as f32;
            let a = *self.samples.get(i0).unwrap_or(self.samples.last().unwrap()) as f32;
            let b = *self
                .samples
                .get(i0 + 1)
                .or_else(|| self.samples.last())
                .unwrap_or(&0) as f32;
            out.push(f32_to_i16(((a * (1.0 - frac)) + b * frac) / 32768.0));
        }
        PcmAudio::new(target_rate, out)
    }

    /// Encode mono 16-bit PCM WAV (RIFF).
    pub fn to_wav(&self) -> Result<Vec<u8>, SpeechError> {
        if self.sample_rate == 0 {
            return Err(SpeechError::Audio("sample rate must be > 0".into()));
        }
        let spec = WavSpec {
            channels: 1,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut writer = WavWriter::new(&mut cursor, spec)
                .map_err(|e| SpeechError::Audio(format!("wav encode: {e}")))?;
            for &sample in &self.samples {
                writer
                    .write_sample(sample)
                    .map_err(|e| SpeechError::Audio(format!("wav encode: {e}")))?;
            }
            writer
                .finalize()
                .map_err(|e| SpeechError::Audio(format!("wav encode: {e}")))?;
        }
        Ok(cursor.into_inner())
    }

    /// Decode a mono RIFF WAVE from bytes. Supports 16-bit int PCM and 32-bit
    /// float PCM (Kokoro/Kokoros). Placeholder/zero data chunk sizes (common
    /// when a streaming server does not backpatch the header) are clamped to
    /// the available payload.
    pub fn from_wav(bytes: &[u8]) -> Result<Self, SpeechError> {
        if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(SpeechError::Audio("not a RIFF WAVE payload".into()));
        }
        let patched = patch_wav_data_len(bytes);
        let reader = hound::WavReader::new(Cursor::new(patched.as_ref()))
            .map_err(|e| SpeechError::Audio(format!("wav decode: {e}")))?;
        let spec = reader.spec();
        if spec.channels != 1 {
            return Err(SpeechError::Audio(format!(
                "expected mono wav, got {} channels",
                spec.channels
            )));
        }
        let samples = match (spec.sample_format, spec.bits_per_sample) {
            (SampleFormat::Int, 16) => reader
                .into_samples::<i16>()
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| SpeechError::Audio(format!("wav decode: {e}")))?,
            (SampleFormat::Float, 32) => reader
                .into_samples::<f32>()
                .map(|sample| {
                    sample
                        .map(f32_to_i16)
                        .map_err(|e| SpeechError::Audio(format!("wav decode: {e}")))
                })
                .collect::<Result<Vec<_>, _>>()?,
            (format, bits) => {
                return Err(SpeechError::Audio(format!(
                    "expected 16-bit int or 32-bit float mono wav, got {format:?} {bits}-bit"
                )))
            }
        };
        Ok(PcmAudio::new(spec.sample_rate, samples))
    }

    pub fn write_wav_file(&self, path: &Path) -> Result<(), SpeechError> {
        let bytes = self.to_wav()?;
        std::fs::write(path, bytes)?;
        Ok(())
    }

    pub fn read_wav_file(path: &Path) -> Result<Self, SpeechError> {
        let bytes = std::fs::read(path)?;
        Self::from_wav(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_constants_match_20ms_at_16k() {
        assert_eq!(SAMPLE_RATE, 16_000);
        assert_eq!(BLOCK_SAMPLES, 320);
        assert_eq!(BLOCK_MS, 20);
    }

    #[test]
    fn from_f32_clamps_and_handles_non_finite() {
        let block = AudioBlock::from_f32(&[2.0, -2.0, f32::NAN, f32::INFINITY, 0.0, 0.5]);
        let s = block.samples();
        assert_eq!(s[0], i16::MAX);
        assert_eq!(s[1], -i16::MAX);
        assert_eq!(s[2], 0);
        assert_eq!(s[3], 0);
        assert_eq!(s[4], 0);
        assert_eq!(s[5], (0.5 * i16::MAX as f32).round() as i16);
        assert_eq!(s.len(), BLOCK_SAMPLES);
    }

    #[test]
    fn rms_and_loud_threshold() {
        let silence = AudioBlock::silence();
        assert_eq!(silence.rms(), 0.0);
        assert!(!silence.is_loud(DEFAULT_LOUD_THRESHOLD));

        // Constant amplitude 1000 => rms = 1000.
        let block = AudioBlock::from_samples(&[1000; BLOCK_SAMPLES]);
        assert!((block.rms() - 1000.0).abs() < 0.01);
        assert!(block.is_loud(DEFAULT_LOUD_THRESHOLD));
        assert!(!block.is_loud(1000.0));
        assert!(block.is_loud(999.0));

        // Threshold 380: amplitude 400 loud, 300 quiet.
        let quiet = AudioBlock::from_samples(&[300; BLOCK_SAMPLES]);
        let mid = AudioBlock::from_samples(&[400; BLOCK_SAMPLES]);
        assert!(!quiet.is_loud_default());
        assert!(mid.is_loud_default());
    }

    #[test]
    fn tone_block_is_loud_and_silence_is_not() {
        let tone = AudioBlock::tone(440.0, 0.5);
        assert!(tone.is_loud_default());
        assert!(tone.rms() > 1000.0);
        assert!(!AudioBlock::silence().is_loud_default());
        assert!(AudioBlock::loud().is_loud_default());
        // Deterministic tone.
        assert_eq!(tone, AudioBlock::tone(440.0, 0.5));
    }

    #[test]
    fn wav_round_trip_is_bit_exact() {
        let audio = PcmAudio::new(16_000, vec![0, 1, -1, 1234, -32768, 32767]);
        let wav = audio.to_wav().unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        let decoded = PcmAudio::from_wav(&wav).unwrap();
        assert_eq!(decoded, audio);
        assert_eq!(decoded.duration_ms(), 0);
    }

    #[test]
    fn wav_file_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.wav");
        let audio = PcmAudio::tone(440.0, 100, 24_000, 0.25);
        audio.write_wav_file(&path).unwrap();
        let loaded = PcmAudio::read_wav_file(&path).unwrap();
        assert_eq!(loaded, audio);
        assert_eq!(loaded.sample_rate(), 24_000);
        assert_eq!(loaded.len(), 2400);
        assert_eq!(loaded.duration_ms(), 100);
    }

    #[test]
    fn wav_decode_rejects_bad_input() {
        assert!(PcmAudio::from_wav(b"not a wav").is_err());
        assert!(PcmAudio::from_wav(b"RIFFxxxxWAVE").is_err());
        // Stereo WAV is rejected explicitly.
        let spec = WavSpec {
            channels: 2,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut w = WavWriter::new(&mut cursor, spec).unwrap();
            w.write_sample(0i16).unwrap();
            w.write_sample(0i16).unwrap();
            w.finalize().unwrap();
        }
        let stereo = cursor.into_inner();
        let err = PcmAudio::from_wav(&stereo).unwrap_err();
        assert!(err.to_string().contains("mono"));
    }

    #[test]
    fn wav_decode_accepts_float32_with_placeholder_sizes() {
        // Kokoro/Kokoros writes IEEE float32 mono WAV with 0xFFFFFFFF size
        // placeholders that are never backpatched.
        let samples = [0.0f32, 0.5, -1.0, 2.0];
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&24_000u32.to_le_bytes());
        wav.extend_from_slice(&(24_000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        for sample in samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        let decoded = PcmAudio::from_wav(&wav).unwrap();
        assert_eq!(decoded.sample_rate(), 24_000);
        assert_eq!(
            decoded.samples(),
            &[
                0,
                (0.5 * i16::MAX as f32).round() as i16,
                -i16::MAX,
                i16::MAX
            ]
        );
    }

    #[test]
    fn synthetic_helpers_and_blocks() {
        let silence = PcmAudio::silence(20, 16_000);
        assert_eq!(silence.len(), 320);
        assert_eq!(silence.duration_ms(), 20);
        assert_eq!(silence.rms(), 0.0);

        let tone = PcmAudio::tone(440.0, 1000, 16_000, 0.5);
        assert_eq!(tone.len(), 16_000);
        assert_eq!(tone.duration_ms(), 1000);
        assert!(tone.rms() > 5000.0);

        // A 440 Hz tone crosses zero ~880 times in 1 second.
        let crossings = tone
            .samples()
            .windows(2)
            .filter(|w| (w[0] >= 0) != (w[1] >= 0))
            .count();
        assert!((870..=890).contains(&crossings), "crossings={crossings}");

        let blocks = PcmAudio::from_blocks(&[
            AudioBlock::loud(),
            AudioBlock::loud(),
            AudioBlock::loud(),
            AudioBlock::loud(),
        ]);
        assert_eq!(blocks.len(), 4 * 320);
        assert_eq!(blocks.duration_ms(), 80);
        let round = blocks.to_blocks();
        assert_eq!(round.len(), 4);
        assert_eq!(round[0], AudioBlock::loud());
    }

    #[test]
    fn resample_preserves_constant_and_changes_rate() {
        let constant = PcmAudio::new(24_000, vec![1000; 2400]);
        let resampled = constant.resample(48_000);
        assert_eq!(resampled.sample_rate(), 48_000);
        assert_eq!(resampled.len(), 4800);
        assert!(resampled.samples().iter().all(|&s| (s - 1000).abs() <= 1));
        let same = constant.resample(16_000);
        assert_eq!(same.sample_rate(), 16_000);
        assert!(same.len() >= 1598 && same.len() <= 1602);
    }
}
