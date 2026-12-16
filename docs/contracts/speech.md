# Contract: speech (`sky-speech`)

Normative audio, endpointing, ASR/TTS, routing, barge-in, and engine adapter rules. Source:
`crates/sky-speech/src/{pcm,endpointer,pipeline,asr,asr_jsonl,tts,queue,audio,http,tts_http,tts_jsonl,process,config}.rs`.

## R-SPEECH-1 Audio format

- Capture/ASR: 16 kHz mono int16 PCM; 20 ms blocks = 320 samples (`BLOCK_SAMPLES`,
  `BLOCK_MS=20`, `BLOCK_SECONDS=0.02`). Float input clamped to [-1,1] → int16; non-finite
  becomes 0.
- TTS output: 24 kHz mono int16 (`TTS_SAMPLE_RATE`), resample linearly if needed. WAV
  helpers for fixtures/tests.
- `AudioBlock` fixed 320 samples; `PcmAudio { sample_rate, samples }` supports silence/tone/
  WAV/encode/decode (decoder accepts 16-bit PCM and 32-bit float mono WAV, clamps
  placeholder/zero/oversized data-chunk lengths). `AudioCapture` and `Playback` traits
  with cpal implementations (`CpalCapture`, `CpalPlayback`) and deterministic fakes;
  start/stop explicit and session-scoped, no background capture.

## R-SPEECH-2 Endpointer (`Endpointer` + `Vad`)

Defaults (`EndpointerConfig::default`, validated):
`start_loud_blocks=4`, `max_prefix_blocks=14`, `end_quiet_blocks=13` (260 ms),
`early_quiet_blocks=6`, `max_early_blocks=150` (≤3 s), `max_early_attempts=2`,
`max_utterance_blocks=1500` (~30 s). `Vad::is_speech(&mut block)` default `EnergyVad`
threshold 380 RMS; alternative Silero VAD must implement same trait.

State machine events: 4 consecutive loud blocks start utterance (`SpeechStarted`), keeping
up to 14 prefix blocks including start; at 6 quiet blocks `Prepare` then
`EarlyTranscribe { audio, attempt, blocks }` if ≤150 blocks and attempts<2; loud block while
early pending → `EarlyCancelled`; 13 quiet blocks → `Utterance { audio incl. trailing quiet,
blocks, early_pending, early_attempts, end: Silence|MaxLength }`; 1500 blocks force end
(`MaxLength`). `reset`/`cancel` explicit. Config invariants validated
(`early_quiet_blocks` in 1..=end, nonzero start/end/prefix, max ≥ start).

## R-SPEECH-3 Early ASR pipeline (`SpeechPipeline`)

Combines `Endpointer` + `Arc<dyn AsrEngine>` + `AsrOptions { language?, hotwords,
beam_size=1 }` + `Session`. Events: `SpeechStarted`, `Prepare`, `EarlyRequested`,
`EarlyCancelled`, `EarlyFailed`, `Transcript { result, used_early }`, `TranscriptFailed`.
Early request runs on worker thread checked against epoch/cancel flag; if speech resumes,
cancel/join/discard and allow retry within attempt cap; at endpoint await in-flight early
result while polling session epoch (~5 ms) so external Stop/barge-in returns promptly and
discards late results, else final ASR. Every event/result dropped if session epoch changed;
no stale transcript dispatched. `cancel()` bumps/cancels cleanly; threads joined (no leak).

## R-SPEECH-4 ASR engines & adapters

`AsrEngine: Send + Sync`: `transcribe(&PcmAudio, &AsrOptions) -> Result<AsrResult, SpeechError>`;
`name() -> &str`. `AsrResult { text, language?, latency_ms }`; `AsrOptions` language lock
(`None`/`auto` detect; `fa`/`en` manual), hotwords, greedy `beam_size=1`.
Adapters: `FakeAsr` deterministic scripted (delays/gates/errors, call recording),
`WhisperCliAsr` (supervised CLI subprocess with timeout/cleanup; default engine plan for
Whisper large-v3-turbo), `HttpAsr` (loopback multipart `/inference`-style JSON response),
`JsonLinesAsr` (supervised persistent sidecar protocol `{"id","wav","langs","beam"}` →
`{"id","ok","text","lang"|"language","ms"}`; temp WAV cleanup, stale-id skip, timeout
kill+reap, Drop/exit no orphan; faster-whisper/Hinata sidecar), and future
Qwen3-ASR/streaming sidecars behind same trait.
`SpeechEnginesConfig::{from_env, from_lookup, build}` constructs engines from explicit
config/`SKY_SPEECH_*` env (no hardcoded machine paths; missing config/model/program gives
explicit `SpeechError::Config`/`Unavailable`). Live engine integration/accuracy is measured
in `A-ASR-LIVE`; never fake success.

## R-SPEECH-5 TTS router, queue, barge-in

- `TtsEngine: Send + Sync`: `synthesize(text, &TtsOptions{voice?,speed?,language?}) ->
  Result<PcmAudio, SpeechError>`; `name()`.
- `TtsLanguage` detect by dominant script (Persian/Arabic script → Fa, otherwise En);
  `TtsRouter::new(en, fa)` routes per sentence and exposes `engine_for`, `synthesize_routed`.
  Sentence splitting handles punctuation/abbreviations; streaming `split_complete_sentences`
  returns complete sentences + remainder; ZWNJ/RTL text preserved.
- Engines/adapters: `FakeTts`, `HttpTts` (loopback `/v1/audio/speech`, sends OpenAI
  `input`+`model` plus legacy `text`, omits empty voice, decodes RIFF WAV/float WAV or raw
  24 kHz s16le), `JsonLinesTts` supervised persistent sidecar (one JSON request/response
  line, audio inline base64/path or optional `out_dir` protocol with `id`/`out`/`ok:false`;
  timeout kill+wait; Drop/exit no orphan).
  Default EN = Kokoro-82M via ONNX/HTTP adapter; default FA = Cilla Lite JSON-lines sidecar
  (Python allowed as machine-specific supervised sidecar; CC-BY-NC license surfaced).
  Alternative tiny-ava/Qwen/Kokoro-ONNX paths require measurement/open-question closure.
- `SpeechQueue` sentence-streams text deltas into synthesis/playback; `speak`,
  `push_sentence`, `push_text`, `finish_text`, `stop`, `is_speaking`, pending count,
  errors; barge-in/`stop` clears pending queue, aborts synthesis/playback promptly
  (`A-BARGE-IN`, target ≤200 ms silence live); engine/playback panics are caught/recorded
  so the queue cannot stick busy. Callers use `queue.stop()` for barge-in (external epoch
  bump alone does not interrupt an already-blocking `Playback::play`).

## R-SPEECH-6 Loopback-only endpoints

Speech HTTP adapters accept only loopback `http://` endpoints (IPv4 loopback, localhost,
IPv6 loopback), reject https/non-loopback/credentials/query/fragment, bound response size
(16 MiB), enforce timeouts, and never log audio/transcripts by default. `tts_jsonl` and
`asr_jsonl` child processes are supervised with timeout and reap; no orphan sidecars.

## R-SPEECH-7 Engine environment config

`SKY_SPEECH_*` keys (see `crates/sky-speech/src/config.rs`): `SKY_SPEECH_ASR_ENGINE`
(`whisper-cli` default | `http` | `jsonl`), `SKY_SPEECH_WHISPER_{PROGRAM,MODEL,ARGS,TIMEOUT_MS}`,
`SKY_SPEECH_ASR_{URL,MODEL,TIMEOUT_MS}` and JSON-lines ASR
`SKY_SPEECH_ASR_{PROGRAM,ARGS,CWD,MODEL,TIMEOUT_MS}` (`MODEL` is HTTP model id or JSONL
optional model path). Engine selectors have defaults noted above; required engine-specific
program/URL/model values must be set explicitly or build fails naming the variable. The app
parses ASR, EN TTS, and FA TTS independently (per-language `UnavailableTts` when one TTS
group is missing; mic/ASR still usable). TTS EN/FA prefixes
`SKY_SPEECH_TTS_{EN,FA}_ENGINE` (`http` default EN, `jsonl` default FA) plus `_URL`,
`_VOICE`, `_MODEL`, `_PROGRAM`, `_ARGS`, `_CWD`, `_TIMEOUT_MS`, `_RAW_SAMPLE_RATE`,
`_OUT_DIR`. Missing required values fail explicitly naming the variable; timeouts and
program/model existence validated at build time. Machine-specific asset paths/commands are
documented in `STATE.md`/`docs/setup.md`, not hardcoded in the crate.
