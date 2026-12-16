//! TTS trait, fakes, script-based router, and sentence splitting.

use crate::asr::FakeGate;
use crate::error::SpeechError;
use crate::pcm::{PcmAudio, TTS_SAMPLE_RATE};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TtsOptions {
    pub voice: Option<String>,
    pub speed: Option<f32>,
    pub language: Option<String>,
}

impl TtsOptions {
    pub fn with_voice(mut self, voice: impl Into<String>) -> Self {
        self.voice = Some(voice.into());
        self
    }

    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }
}

pub trait TtsEngine: Send + Sync {
    fn synthesize(&self, text: &str, options: &TtsOptions) -> Result<PcmAudio, SpeechError>;
    fn name(&self) -> &str;
}

// ---------------------------------------------------------------------------
// FakeTts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct TtsCall {
    pub text: String,
    pub options: TtsOptions,
}

#[derive(Debug)]
struct FakeTtsState {
    calls: Vec<TtsCall>,
    completed: usize,
    in_flight: usize,
    audio: PcmAudio,
    error: Option<String>,
    delay: Duration,
    gate: Option<FakeGate>,
}

#[derive(Debug)]
pub struct FakeTts {
    state: Mutex<FakeTtsState>,
    cv: Condvar,
    name: String,
}

impl Default for FakeTts {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeTts {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeTtsState {
                calls: Vec::new(),
                completed: 0,
                in_flight: 0,
                audio: PcmAudio::tone(440.0, 50, TTS_SAMPLE_RATE, 0.2),
                error: None,
                delay: Duration::ZERO,
                gate: None,
            }),
            cv: Condvar::new(),
            name: "fake-tts".into(),
        }
    }

    /// Returns silence instead of a tone.
    pub fn silent() -> Self {
        let fake = Self::new();
        fake.state.lock().unwrap().audio = PcmAudio::silence(50, TTS_SAMPLE_RATE);
        fake
    }

    pub fn with_audio(mut self, audio: PcmAudio) -> Self {
        self.state.get_mut().unwrap().audio = audio;
        self
    }

    pub fn with_error(mut self, message: impl Into<String>) -> Self {
        self.state.get_mut().unwrap().error = Some(message.into());
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.state.get_mut().unwrap().delay = delay;
        self
    }

    pub fn with_gate(mut self, gate: FakeGate) -> Self {
        self.state.get_mut().unwrap().gate = Some(gate);
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn calls(&self) -> Vec<TtsCall> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }

    pub fn call_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .len()
    }

    pub fn texts(&self) -> Vec<String> {
        self.calls().into_iter().map(|c| c.text).collect()
    }

    pub fn completed_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .completed
    }

    pub fn in_flight(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
    }

    pub fn wait_for_calls(&self, count: usize, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.calls.len() < count {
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

    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while state.in_flight > 0 {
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

    /// Clear recorded calls (useful in tests).
    pub fn clear_calls(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.calls.clear();
        state.completed = 0;
    }
}

impl TtsEngine for FakeTts {
    fn synthesize(&self, text: &str, options: &TtsOptions) -> Result<PcmAudio, SpeechError> {
        let (audio, error, delay, gate) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.calls.push(TtsCall {
                text: text.to_string(),
                options: options.clone(),
            });
            state.in_flight += 1;
            self.cv.notify_all();
            (
                state.audio.clone(),
                state.error.clone(),
                state.delay,
                state.gate.clone(),
            )
        };
        if let Some(gate) = gate {
            gate.wait();
        }
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.in_flight = state.in_flight.saturating_sub(1);
            state.completed += 1;
            self.cv.notify_all();
        }
        match error {
            Some(msg) => Err(SpeechError::Tts(msg)),
            None => Ok(audio),
        }
    }

    fn name(&self) -> &str {
        &self.name
    }
}

// ---------------------------------------------------------------------------
// Script routing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TtsLanguage {
    En,
    Fa,
}

impl TtsLanguage {
    pub fn code(self) -> &'static str {
        match self {
            TtsLanguage::En => "en",
            TtsLanguage::Fa => "fa",
        }
    }

    /// Dominant-script detection. Persian/Arabic letters count for FA, Latin
    /// letters for EN; digits, punctuation, whitespace and ZWNJ are ignored.
    /// Ties fall back to the first strong script seen, then EN.
    pub fn detect(text: &str) -> Self {
        let mut fa = 0usize;
        let mut en = 0usize;
        let mut first: Option<TtsLanguage> = None;
        for ch in text.chars() {
            let u = ch as u32;
            let is_arabic_script = (0x0600..=0x06FF).contains(&u)
                || (0x0750..=0x077F).contains(&u)
                || (0x08A0..=0x08FF).contains(&u)
                || (0xFB50..=0xFDFF).contains(&u)
                || (0xFE70..=0xFEFF).contains(&u);
            if is_arabic_script && ch.is_alphabetic() {
                fa += 1;
                if first.is_none() {
                    first = Some(TtsLanguage::Fa);
                }
            } else if ch.is_ascii_alphabetic() || (0x00C0..=0x024F).contains(&u) {
                en += 1;
                if first.is_none() {
                    first = Some(TtsLanguage::En);
                }
            }
        }
        if fa > en {
            TtsLanguage::Fa
        } else if en > fa {
            TtsLanguage::En
        } else {
            first.unwrap_or(TtsLanguage::En)
        }
    }
}

pub fn detect_language(text: &str) -> TtsLanguage {
    TtsLanguage::detect(text)
}

/// Routes each sentence/utterance to the EN or FA engine. Text is passed
/// through untouched, preserving Persian ZWNJ (U+200C) and punctuation.
pub struct TtsRouter {
    en: Arc<dyn TtsEngine>,
    fa: Arc<dyn TtsEngine>,
}

impl TtsRouter {
    pub fn new(en: Arc<dyn TtsEngine>, fa: Arc<dyn TtsEngine>) -> Self {
        Self { en, fa }
    }

    pub fn language_for(&self, text: &str) -> TtsLanguage {
        TtsLanguage::detect(text)
    }

    pub fn engine_for(&self, language: TtsLanguage) -> &Arc<dyn TtsEngine> {
        match language {
            TtsLanguage::En => &self.en,
            TtsLanguage::Fa => &self.fa,
        }
    }

    pub fn en_engine(&self) -> &Arc<dyn TtsEngine> {
        &self.en
    }

    pub fn fa_engine(&self) -> &Arc<dyn TtsEngine> {
        &self.fa
    }

    pub fn synthesize_routed(
        &self,
        text: &str,
        options: &TtsOptions,
    ) -> Result<(TtsLanguage, PcmAudio), SpeechError> {
        let lang = self.language_for(text);
        let audio = self.engine_for(lang).synthesize(text, options)?;
        Ok((lang, audio))
    }
}

impl TtsEngine for TtsRouter {
    fn synthesize(&self, text: &str, options: &TtsOptions) -> Result<PcmAudio, SpeechError> {
        let lang = self.language_for(text);
        self.engine_for(lang).synthesize(text, options)
    }

    fn name(&self) -> &str {
        "tts-router"
    }
}

// ---------------------------------------------------------------------------
// Sentence splitting
// ---------------------------------------------------------------------------

fn is_terminator(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '؟' | '۔' | '。' | '！' | '？')
}

fn is_closing(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '”' | '’' | ')' | ']' | '}' | '»' | '›' | '）' | '」' | '』'
    )
}

const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "e.g", "i.e", "eg", "ie",
    "a.m", "p.m", "u.s", "u.k", "fig", "approx", "dept", "vol", "pp", "jan", "feb", "mar", "apr",
    "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
];

fn token_before(text: &str, byte_idx: usize) -> &str {
    let before = &text[..byte_idx];
    let mut start = before.len();
    for (idx, ch) in before.char_indices().rev() {
        if ch.is_alphabetic() || ch == '.' || ch == '\'' {
            start = idx;
        } else {
            break;
        }
    }
    &before[start..]
}

fn is_abbreviation_dot(text: &str, byte_idx: usize) -> bool {
    let prev = text[..byte_idx].chars().next_back();
    let next = text[byte_idx + 1..].chars().next();
    if let (Some(p), Some(n)) = (prev, next) {
        if p.is_ascii_digit() && n.is_ascii_digit() {
            return true;
        }
    }
    let token = token_before(text, byte_idx);
    if token.is_empty() {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if ABBREVIATIONS.contains(&lower.as_str()) {
        return true;
    }
    if token.chars().count() == 1 {
        let ch = token.chars().next().unwrap();
        // Initial such as "J. Smith".
        if ch.is_ascii_uppercase() {
            return true;
        }
        // First letter of an acronym like e.g. / i.e.
        if matches!(ch, 'e' | 'i') && next.map(|n| n.is_ascii_alphabetic()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// Scan `text` and return complete sentences plus the byte index where the
/// unconsumed tail begins.
fn scan_sentences(text: &str) -> (Vec<String>, usize) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut sentences = Vec::new();
    let mut seg_start = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];

        if ch == '\n' || ch == '\r' {
            let seg = text[seg_start..byte_idx].trim();
            if !seg.is_empty() {
                sentences.push(seg.to_string());
            }
            let mut j = i + 1;
            while j < chars.len() && chars[j].1.is_whitespace() {
                j += 1;
            }
            seg_start = if j < chars.len() {
                chars[j].0
            } else {
                text.len()
            };
            i = j;
            continue;
        }

        if !is_terminator(ch) {
            i += 1;
            continue;
        }

        // Consume a run of terminators ("?!", "...").
        let start_i = i;
        let mut end_i = i + 1;
        if ch == '.' {
            while end_i < chars.len() && matches!(chars[end_i].1, '.' | '!' | '?') {
                end_i += 1;
            }
        } else {
            while end_i < chars.len() && is_terminator(chars[end_i].1) {
                end_i += 1;
            }
        }
        let run_len = end_i - start_i;

        let mut can_split = true;
        if ch == '.' && run_len == 1 {
            if is_abbreviation_dot(text, byte_idx) {
                can_split = false;
            }
            // Decimal/version/domain: next char is alphanumeric, '-', '_'.
            if let Some(&(_, next_ch)) = chars.get(end_i) {
                if next_ch.is_alphanumeric() || next_ch == '_' || next_ch == '-' {
                    can_split = false;
                }
            }
        }

        // Include trailing closing quotes/brackets in this sentence.
        let mut after_i = end_i;
        while after_i < chars.len() && is_closing(chars[after_i].1) {
            after_i += 1;
        }
        let after_byte = if after_i < chars.len() {
            chars[after_i].0
        } else {
            text.len()
        };

        // ASCII periods only split when followed by whitespace/end (apart
        // from closing quotes/brackets already consumed).
        if can_split && ch == '.' {
            if let Some(&(_, next_ch)) = chars.get(after_i) {
                if !next_ch.is_whitespace() {
                    can_split = false;
                }
            }
        }

        if can_split {
            let seg = text[seg_start..after_byte].trim();
            if !seg.is_empty() {
                sentences.push(seg.to_string());
            }
            let mut j = after_i;
            while j < chars.len() && chars[j].1.is_whitespace() {
                j += 1;
            }
            seg_start = if j < chars.len() {
                chars[j].0
            } else {
                text.len()
            };
            i = j;
        } else {
            i = start_i + 1;
        }
    }

    (sentences, seg_start)
}

/// Split text into sentences on `. ! ?`, Persian `؟`, CJK `。 ！ ？` and
/// newlines, without splitting abbreviations (`Mr.`, `Dr.`, `e.g.`, `i.e.`)
/// or decimals (`3.14`). Quotes after terminators stay with the sentence.
pub fn split_sentences(text: &str) -> Vec<String> {
    let (mut sentences, tail_start) = scan_sentences(text);
    let tail = text[tail_start..].trim();
    if !tail.is_empty() {
        sentences.push(tail.to_string());
    }
    sentences
}

/// Streaming helper: returns all complete sentences in `buffer` and the
/// unterminated remainder that should be kept until more text arrives.
pub fn split_complete_sentences(buffer: &str) -> (Vec<String>, String) {
    let (sentences, tail_start) = scan_sentences(buffer);
    let remainder = buffer[tail_start..].trim_start().to_string();
    (sentences, remainder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_persian_and_latin_dominance() {
        assert_eq!(detect_language("hello world"), TtsLanguage::En);
        assert_eq!(detect_language("سلام دنیا"), TtsLanguage::Fa);
        assert_eq!(detect_language("می\u{200c}روم"), TtsLanguage::Fa);
        // A few Latin technical terms inside a Persian sentence stay FA.
        assert_eq!(
            detect_language("اسکرول Scroll را انجام بده"),
            TtsLanguage::Fa
        );
        // A short Persian word inside an English sentence stays EN.
        assert_eq!(
            detect_language("open the settings window سلام"),
            TtsLanguage::En
        );
        assert_eq!(detect_language("12345 ... ؟!"), TtsLanguage::En);
        // Tie falls back to first strong script.
        assert_eq!(detect_language("abcd سلام"), TtsLanguage::En);
        assert_eq!(detect_language("سلام abcd"), TtsLanguage::Fa);
        assert_eq!(TtsLanguage::Fa.code(), "fa");
    }

    #[test]
    fn router_preserves_text_and_zwnj() {
        let en = Arc::new(FakeTts::new().with_name("fake-en"));
        let fa = Arc::new(FakeTts::new().with_name("fake-fa"));
        let router = TtsRouter::new(en.clone(), fa.clone());
        let opts = TtsOptions::default().with_voice("v1");

        let (lang, audio) = router.synthesize_routed("Hello there.", &opts).unwrap();
        assert_eq!(lang, TtsLanguage::En);
        assert_eq!(audio.sample_rate(), 24_000);
        assert_eq!(en.texts(), vec!["Hello there."]);
        assert_eq!(fa.call_count(), 0);

        let persian = "می\u{200c}روم به تنظیمات Scroll";
        let (lang, _) = router.synthesize_routed(persian, &opts).unwrap();
        assert_eq!(lang, TtsLanguage::Fa);
        assert_eq!(fa.texts(), vec![persian]);
        assert!(fa.texts()[0].contains('\u{200c}'));
        assert_eq!(en.call_count(), 1);
        assert_eq!(TtsEngine::name(&router), "tts-router");
        assert_eq!(router.engine_for(TtsLanguage::Fa).name(), "fake-fa");
    }

    #[test]
    fn sentence_split_ascii_persian_and_cjk() {
        assert_eq!(
            split_sentences("Hello world. How are you? Fine!"),
            vec!["Hello world.", "How are you?", "Fine!"]
        );
        assert_eq!(
            split_sentences("سلام دنیا؟ چطوری! خوبم."),
            vec!["سلام دنیا؟", "چطوری!", "خوبم."]
        );
        assert_eq!(
            split_sentences("你好。世界！好吗？"),
            vec!["你好。", "世界！", "好吗？"]
        );
        assert_eq!(
            split_sentences("Line one\nLine two\r\n\r\nLine three"),
            vec!["Line one", "Line two", "Line three"]
        );
        assert!(split_sentences("   \n\n  \t ").is_empty());
        assert_eq!(split_sentences(""), Vec::<String>::new());
    }

    #[test]
    fn sentence_split_abbreviations_and_decimals() {
        assert_eq!(
            split_sentences("Dr. Smith met Mr. Jones today. They talked."),
            vec!["Dr. Smith met Mr. Jones today.", "They talked."]
        );
        assert_eq!(
            split_sentences("Use e.g. this example. Then i.e. that one."),
            vec!["Use e.g. this example.", "Then i.e. that one."]
        );
        assert_eq!(
            split_sentences("Pi is 3.14 exactly. Nice."),
            vec!["Pi is 3.14 exactly.", "Nice."]
        );
        assert_eq!(
            split_sentences("Visit example.com now. Thanks."),
            vec!["Visit example.com now.", "Thanks."]
        );
        assert_eq!(
            split_sentences("The U.S. Army arrived. Later."),
            vec!["The U.S. Army arrived.", "Later."]
        );
    }

    #[test]
    fn sentence_split_quotes_and_runs() {
        assert_eq!(
            split_sentences("He said \"Hello.\" Then left."),
            vec!["He said \"Hello.\"", "Then left."]
        );
        assert_eq!(
            split_sentences("Really?! Yes... maybe. Okay!"),
            vec!["Really?!", "Yes...", "maybe.", "Okay!"]
        );
        assert_eq!(split_sentences("«سلام!» خوبی؟"), vec!["«سلام!»", "خوبی؟"]);
        // No empty sentences.
        let parts = split_sentences("One.\n\n\nTwo.  \n Three");
        assert_eq!(parts, vec!["One.", "Two.", "Three"]);
        assert!(parts.iter().all(|s| !s.is_empty()));
    }

    #[test]
    fn sentence_split_preserves_zwnj() {
        let s = "می\u{200c}خواهم بروم. بعداً می\u{200c}بینمت.";
        assert_eq!(
            split_sentences(s),
            vec!["می\u{200c}خواهم بروم.", "بعداً می\u{200c}بینمت."]
        );
    }

    #[test]
    fn complete_sentence_streaming_keeps_remainder() {
        let (done, rest) = split_complete_sentences("Hello. Wor");
        assert_eq!(done, vec!["Hello."]);
        assert_eq!(rest, "Wor");
        let (done, rest) = split_complete_sentences("Hello. ");
        assert_eq!(done, vec!["Hello."]);
        assert_eq!(rest, "");
        let (done, rest) = split_complete_sentences("Hello");
        assert!(done.is_empty());
        assert_eq!(rest, "Hello");
        let (done, rest) = split_complete_sentences("Dr. Smith is here. Next");
        assert_eq!(done, vec!["Dr. Smith is here."]);
        assert_eq!(rest, "Next");
        let (done, rest) = split_complete_sentences("Line one\nLine");
        assert_eq!(done, vec!["Line one"]);
        assert_eq!(rest, "Line");
    }

    #[test]
    fn fake_tts_records_and_returns_configured_audio() {
        let custom = PcmAudio::tone(660.0, 80, 24_000, 0.3);
        let fake = FakeTts::silent().with_audio(custom.clone());
        let opts = TtsOptions::default().with_voice("voice-a");
        let audio = fake.synthesize("سلام", &opts).unwrap();
        assert_eq!(audio, custom);
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].text, "سلام");
        assert_eq!(calls[0].options.voice.as_deref(), Some("voice-a"));
        assert_eq!(fake.name(), "fake-tts");
        fake.clear_calls();
        assert_eq!(fake.call_count(), 0);

        let failing = FakeTts::new().with_error("no model");
        let err = failing
            .synthesize("hi", &TtsOptions::default())
            .unwrap_err();
        assert!(matches!(err, SpeechError::Tts(_)));
        assert!(err.to_string().contains("no model"));

        let silent = FakeTts::silent()
            .synthesize("hi", &TtsOptions::default())
            .unwrap();
        assert_eq!(silent.rms(), 0.0);
    }
}
