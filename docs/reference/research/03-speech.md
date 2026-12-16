> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Research 03 — Local speech (STT + TTS) EN + FA

Goal: local, low-latency, private voice in/out for this Linux box and the M4 Mac, with
English and Persian. Speech runs only during a user-invoked session; no wake word.

Measured baselines from **hinata** (same Linux 3080/31 GB box) and **Opensky** (M3 Max
48 GB) are labeled **measured**. Model-card numbers are **vendor claims**.

## 0. TL;DR

- **Capture:** Rust `cpal` (PipeWire/Pulse on Linux, CoreAudio on macOS), mono 16 kHz,
  20 ms blocks (320 samples), short prefix ring buffer; echoCancellation preference if
  available, noise suppression/AGC **off** (hinata law).
- **Endpointing:** energy threshold first (simple, robust), with Silero VAD (ONNX via
  `ort`) as a trait-swapped option for noisy rooms. Copy Opensky's shape: 4 loud blocks to
  start, keep up to 14-block prefix, **13 quiet blocks = 260 ms pause** to end; at 6 quiet
  blocks start an early transcript if clip ≤ 3 s and attempts < 2; cancel/ignore if speech
  resumes; max utterance 1500 blocks (~30 s).
- **ASR:** **Qwen3-ASR-0.6B** (Apache-2.0, 30 languages incl. **Persian**, GGUF/llama.cpp
  supported per multimodal docs) or **Whisper large-v3-turbo** (MIT, proven in hinata:
  EN 614 ms / FA 283 ms on 3080; faster-whisper sidecar; whisper.cpp for a pure-Rust/GGUF
  path). Evaluate both on 10 EN + 10 FA clips; pick default per machine. Whisper `base`/
  `small` only for English fast commands; they break Persian (hinata research).
- **TTS EN:** **Kokoro-82M** (Apache-2.0): ONNX via `ort` in-process (preferred new path),
  Kokoros HTTP on Linux or MLX sidecar on Mac (both proven in hinata).
- **TTS FA:** **Cilla Lite** (100M, 24 kHz, CC-BY-NC — personal use; warm Python sidecar
  pattern from hinata) or **tiny-ava v2** (8.2M, CC-BY-4.0, EN+FA, 34 MB ONNX — evaluate
  quality/ezafe first). Script/dominant-language router per sentence (Persian/Arabic
  script → Cilla/tiny-ava; Latin → Kokoro).
- **Playback:** `rodio`/`cpal`, 24 kHz WAV/PCM queue per sentence; barge-in stops synthesis
  + playback and cancels LLM stream.

## 1. ASR candidates

| Engine | Size / runtime | Langs | License | Evidence | Role |
|---|---|---|---|---|---|
| **Whisper large-v3-turbo** | 809M; 1,618 MB disk, 1,042 MiB VRAM int8_float16 (measured hinata); whisper.cpp GGUF Q4/Q5 ~536–620 MB | 99 incl. EN+FA | MIT | **Measured hinata Linux 3080**: EN 2.9 s clip **614 ms**, FA 3.8 s clip **283 ms**, app-warm **527 ms**, exact Persian smoke; generic FLEURS FA ~18.7% WER, `givia` fine-tune 6.9%; **measured Opensky**: whisper.cpp `base.en` M3 Max warm 309–369 ms incl. 260 ms pause | **Accuracy/default candidate**; multilingual safety net; stronger FA than small Whisper |
| **Qwen3-ASR-0.6B / 1.7B** | 0.6B/1.7B; GGUF `ggml-org/Qwen3-ASR-0.6B-GGUF`, `1.7B-GGUF`; vLLM streaming | 30 languages + 22 Chinese dialects; **includes Persian (fa)**, English, Arabic | Apache-2.0 | Vendor: strong noisy/real-world ASR; LM-based, language ID, **offline/streaming** (streaming via vLLM currently); llama.cpp multimodal lists Qwen3-ASR GGUF | **Recommended modern ASR** to benchmark; smaller/faster than Whisper turbo; ideal for streaming later. Verify audio chat format + latency on our box/llama.cpp in Stage 3. |
| Whisper base / small | base ~148 MB, small ~488 MB | multilingual | MIT | Opensky: base.en text-only 309–369 ms warm M3 Max; hinata: small fails Persian badly; medium largely fails real FA mic | English fast-command ASR only / low-memory fallback, not FA |
| **Nemotron 3.5 ASR Streaming 0.6B** | 0.6B cache-aware FastConformer-RNNT; ONNX/GGUF | 40 locale tiers (32 production), **no Persian** | OpenMDW 1.1 | Vendor: native streaming, cache-aware, language-ID prompt | English streaming specialist if Whisper/Qwen too slow; not bilingual |
| **Parakeet TDT 0.6B v3** | 0.6B; MLX/GGUF (box has `parakeet.cpp` + tdt-0.6b-v2-q8 gguf) | 25 European, **no Persian** | CC-BY-4.0 | Very fast English/European baseline; hinata evaluated Parakeet and removed | Not v1 (no FA); English-only alternative |
| **Moonshine Streaming** (tiny/small/medium) | edge models; ONNX/GGUF | English only | MIT | Low-latency sliding-window streaming on-device | Not v1 (English only); useful if English-only mode later |
| **tinyasr en-fa** | 60M / 29 MB model + Silero VAD; Rust sidecar | EN+FA | GPL-3.0 | **Measured hinata**: warm 50/42 ms; quality poor on names/Persian ("Kokoro"→"Kakoro"; messy Persian) | CPU fallback only, if CUDA/Qwen fails |
| **SenseVoiceSmall** | small multilingual (ZH/EN/yue/ja/ko) | likely no FA | check | — | Not v1 |

Persian evidence from hinata's own research (`../hinata/docs/research/asr-size-en-fa.md`):
- No smaller vanilla Whisper works for FA: medium/small produced garbage on real Persian
  mic audio; published FLEURS FA WER: turbo fine-tune 6.9%, vanilla turbo 18.7%, large-v3
  17.3%, small-persian 25.8% (small fine-tunes 19–48%).
- `faster-whisper` int8_float16 CUDA on the 3080 is good enough for v1; GGUF Q5/Q4 via
  whisper.cpp saves VRAM with ~0.1 WER cost; fine-tune beats shrinking.
- Qwen3-ASR-0.6B is new since hinata's research; it explicitly lists Persian and is a
  promising smaller/multilingual replacement — **test it on our FA clips** before changing
  the default. Do not assume vendor quality equals Whisper turbo on Persian.

### ASR latency plan (Opensky's early-transcription trick)

Measured Opensky (M3 Max, whisper.cpp base.en, 20 ms blocks):
- 4 loud blocks → start utterance (keep prefix);
- **13 quiet blocks (260 ms)** end the command. This is deliberate; tuning parameter.
- At **6 quiet blocks** start early transcription; gives ASR ~140 ms before the endpoint.
  Only if local ASR, clip ≤ 3 s, attempts < 2. Cancel pending request if a loud block
  arrives; discard early attempt; if still running at endpoint, await it; else start final.
- Warm median "scroll down": **309–369 ms** from last voiced block to validated scroll;
  scroll-to-painted-pixels **266 ms** with ChatGPT connected, **267 ms** with Whisper only
  (measured in an offscreen Electron window; excludes hardware mic/OS input/display).
- Subtract 260 ms pause → ~49–109 ms for WAV encode + ASR + dispatch. A faster LLM cannot
  save the pause; early ASR and a small/fast model can shave it.
- On our Linux box, Whisper turbo was 283–614 ms (GPU, warm) for multi-second clips; for
  short 1–2 s command clips expect lower. Qwen3-ASR-0.6B should be faster if it fits; test.
- Language lock (`en` / `fa` / auto) + `beam_size=1` + hotwords ("sky", app names, task
  words) are cheap wins from hinata ADR-019.

## 2. TTS candidates

| Engine | Params / sample rate | Runtime | License | Languages | Evidence / notes |
|---|---|---|---|---|---|
| **Kokoro-82M** | 82M, 24 kHz | ONNX (`ort`), Kokoros HTTP, MLX sidecar; box has `~/Apps/hinata-voice` Kokoro ONNX + voices, Kokoros | Apache-2.0 | EN + 8 others, **no FA** | **Measured hinata**: MLX 287–628 ms/sentence, e2e 900 ms on Mac; Kokoros served WAV on :18093 (needs `response_format: wav`, RIFF size fix). Linux English default. |
| **Cilla Lite** (`mehdi-hf/cilla-lite`) | 100M, 24 kHz, voice cloning from prompt | warm Python JSON-lines sidecar (`speak_cilla.py` in hinata) | **CC-BY-NC-4.0** (personal/non-commercial; commercial license needed) | Persian only; Latin words dropped | **Measured hinata**: 3.8 s FA WAV for 2 sentences warm; card 1.88× realtime on one x86 thread. Gated repo; model/venv gitignored. Best FA quality we have. |
| **Cilla Mini** | 18M | ONNX/Pocket/Phonon/WASM variants | CC-BY-NC | FA | Smaller/faster, quality lower; optional lightweight FA. |
| **tiny-ava v2** (`mehdi-hf/tiny-ava`) | 8.2M, 34 MB ONNX | ONNX CPU/WebView; no Python | **CC-BY-4.0** | **English + Persian** (card says bilingual) | Proposed first in hinata ADR-018 but never evaluated. **Evaluate first for FA fallback/permissive distribution**: intelligibility via ASR + blind listen; ezafe/names/numbers. |
| **Qwen3-TTS-12Hz-0.6B/1.7B** | 0.6B/1.7B | PyTorch/vLLM; GGUF exists (`Serveurperso/Qwen3-TTS-GGUF`, `ggml-org/...1.7B-Base-GGUF`) | Apache-2.0 | 10 major languages (zh, en, ja, ko, de, fr, ru, pt, es, it), dialects; **no Persian** | Vendor: ultra-low streaming latency (~97 ms first audio), voice design/clone; could be future EN TTS if Rust/GGUF integration lands; no FA. |
| **LFM3-Omni-2B** speech | 2.17B omni | llama.cpp realtime speech server (card), 24 kHz speech out | LFM Open v1.0 | 19 speech locales incl. en/ar/etc; **no Persian** | One model for ASR+TTS+vision in 1.5 GiB; no FA; young server support. R&D candidate. |
| **Piper fa_IR / en** | 20–60 MB/voice | ONNX CPU CLI | MIT + voice licenses | FA (+EN voices) | Lightweight classic fallback; quality below Cilla/Kokoro; not default. |
| **Chatterbox / Farsi variants** | 500M+ | PyTorch/CUDA | custom NC | EN + FA variants | GPU-heavy; not needed for v1. |

### Router & playback

- Route per sentence by dominant script: Persian/Arabic script → Cilla (or tiny-ava);
  Latin → Kokoro. A few Latin technical terms in a Persian sentence stay with FA engine
  unless Latin dominates (hinata behavior).
- Stream sentence-by-sentence: LLM stream → sentence splitter → TTS engine → PCM/WAV
  queue; start playback of first sentence while next synthesizes. Cap synthesis queue and
  drop on barge-in.
- Warm both engines at launch or lazily on first use; report load state in UI. Cilla missing
  model/venv = clear error with setup instructions, English still works.
- Barge-in: bump session epoch → abort LLM stream, stop/cancel TTS synthesis, clear
  playback queue; target ≤ 200 ms to silence. UI should show mic state immediately.
- Capture/playback config: 16 kHz mono int16 input; 24 kHz output; speaker/device errors
  surfaced clearly. Use `cpal` 0.18 + `rodio` 0.23 (or direct cpal) — check versions in Stage 3.

## 3. What we are not building (v1)

- No always-on wake word (hinata tried and reverted; mic privacy/latency).
- No full-duplex omni voice loop (LFM3-Omni/MiniCPM-o/Gemini Live style) in v1; evaluate
  post-v1.
- No cloud speech providers in default path; optional later behind traits.
- No simultaneous code-switching inside a single sentence requiring bilingual model; sentence
  routing is enough.

## 4. Stage 3 bake-off (minimum)

1. **Clips:** 10 EN + 10 FA short commands (1–4 s), 16 kHz mono WAV/raw PCM; reuse hinata
   fixtures where possible or generate with Kokoro/Cilla/macOS `say`; record references.
2. **ASR:** Whisper large-v3-turbo (faster-whisper/whisper.cpp) vs Qwen3-ASR-0.6B:
   transcript accuracy (exact command match / WER), p50/p95 latency after endpoint, VRAM,
   cold load. Pick default; keep fallback.
3. **Endpointer:** energy vs Silero on quiet + noisy (keyboard/fan) clips; measure false
   splits/latency.
4. **TTS:** Kokoro EN; Cilla vs tiny-ava FA: first-audio ms, RTF, intelligibility (ASR
   round-trip CER/WER), blind listen 1–5 for naturalness/ezafe/names. Pick FA default; record
   license implications.
5. **E2E:** replay clips through capture blocks → endpointer → ASR → fast-path action and
   compare to Opensky's 266–369 ms numbers; record in `STATE.md`.

## Sources

- Opensky `docs/fast-voice.md`, `docs/latency.md`, `app/speech.js`, `docs/local.md`,
  `docs/benchmarks/whisper.md`.
- Hinata `README.md`, `STATE.md`, `docs/voice.md`, `docs/decisions/ADR-014-asr-whisper.md`,
  `ADR-015-tts-kokoro-cilla.md`, `ADR-018-voice-bakeoff.md`, `ADR-019-defer-asr-optimization.md`,
  `docs/research/asr-size-en-fa.md`.
- HF cards fetched 2026-12-16: `Qwen/Qwen3-ASR-0.6B`, `Qwen/Qwen3-ASR-1.7B`,
  `Qwen/Qwen3-TTS-12Hz-0.6B-Base`, `Qwen/Qwen3-TTS-12Hz-1.7B-Base`,
  `nvidia/nemotron-3.5-asr-streaming-0.6b`, `nvidia/parakeet-tdt-0.6b-v3`,
  `moonshine-ai/moonshine-streaming-small`, `LiquidAI/LFM3-Omni-2B`,
  `hexgrad/Kokoro-82M`, `mehdi-hf/cilla-lite`, `mehdi-hf/tiny-ava`.
- llama.cpp `docs/multimodal.md` (Qwen3-ASR, Gemma 4 audio).

---

## 5. Implementation status (2026-12-16)

`sky-speech` implements all of the above contracts behind traits with deterministic fakes:
- 16 kHz mono / 20 ms 320-sample blocks, WAV encode/decode, resample helper;
- energy `Vad` + `Endpointer` (4 loud start, 14-block prefix, 6-quiet early request only for
  ≤150-block clips and <2 attempts, cancel/discard on resumed speech, 13-quiet 260 ms end,
  1500-block cap);
- `SpeechPipeline` early/final ASR orchestration with thread join/cancel and session epoch;
- `WhisperCliAsr` (supervised temp-WAV CLI with timeout/kill) and `HttpAsr` (loopback
  multipart); `HttpTts` (loopback JSON/WAV) and `JsonLinesTts` (supervised persistent
  sidecar, base64/path WAV); `TtsRouter` + sentence splitter + barge-in `SpeechQueue`;
- `CpalCapture` / `CpalPlayback` and `FakeCapture` / `FakePlayback`.

Measured synthetic harness (`cargo run -p sky-eval -- voice`, 2026-12-16, this Linux box):
- 20 synthetic 16 kHz clips (10 EN + 10 FA, 0.5 s loud + 0.3 s silence) replayed through the
  real endpointer/early-ASR pipeline with `FakeAsr` returning reference transcripts
  (simulated 120 ms ASR): **10/10 EN + 10/10 FA** fast-path actions, **0 model calls**,
  **260 ms p50/p95** end-of-speech → dispatch (deliberate 6→13 quiet-block pause; early ASR
  used on all 20). This validates the latency structure, not ASR accuracy.
  Output: `eval/results/voice_fast_path.json`.

Not yet measured on this box: real microphone capture, real Whisper/Qwen3-ASR/Cilla/TTS
audio-in/out latency and WER/CER (models/weight files are machine-local; live cpal tests are
`#[ignore]`). Use `SKY_LIVE=1` and explicit engine configuration before making claims.
