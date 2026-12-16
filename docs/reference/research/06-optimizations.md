> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Research 06 — Optimizations (latency, memory, UX, battery)

Every optimization we know, where it applies, its expected effect, and how to measure it.
Rule: **measure on the target machine with the same fixtures before claiming a win.**
Optimization ideas are ranked by user-visible impact per day of work.

## 0. Priority stack (do in this order)

1. **Fast path before model** (zero GPU, zero screenshot) — biggest latency win for common commands.
2. **Early ASR during endpoint pause** + energy/Silero VAD — hides 140–260 ms of ASR latency.
3. **Pick a model that fits entirely in VRAM** (LFM3-VL-2B 1.25 GiB / Qwen3.5-4B 3.25 GiB) —
   never SSD paging; stop the 5.85 GiB Qwen3.8-9B container while testing.
4. **Warm sidecars + prompt caching + reasoning off** — first-token 30–300 ms instead of seconds.
5. **Small screenshot + image token budget + skip duplicate frames + a11y map first** —
   cuts prefill, network, and model calls.
6. **Structured output + validation + batch ≤ 8 actions, screenshot only when needed** —
   fewer model rounds; retries only once.
7. **Overlay click-through + bar overlap hide (~35 ms) + takeover cancel** — correctness & feel.
8. **Speculative decoding / MTP / draft models** — optional after baseline measured.
9. **UI render optimizations** (GPUI reuse, virtual lists, 120 fps animations, no redundant notify).
10. **Idle/battery policy** (unload models, stop audio devices, sleep timers) — polish.

---

## 1. Interaction & routing

- **Deterministic command parser first** (`sky-core`): typed *and* transcript text passes
  through local phrase tables (EN+FA) before any model. Output is the same validated action
  JSON (`{action, dy}` etc.). Zero screenshots, zero model calls, no GPU. Opensky: "scroll
  down" open app etc. all local; 266 ms end-of-speech to changed pixels. Multi-language
  phrase tables = free localization for common commands.
- **Prefix stripping**: "hey sky", "can you", "could you", "please" optional; no wake-word
  activation (only invoked turns).
- **Follow-up context only where safe**: "a little more"/"a bit more" repeats scroll ±200
  if last successful local scroll < 15 s; any other command/Stop clears. Never infer
  clicks/directions from model's prior action.
- **Warm on first keystroke**: like Opensky's `warm` message when input length becomes 1 —
  pre-load model/sidecar/connection and prepare screenshot path so submit is fast. Do not
  start listening or screen sharing just from warming.
- **Single-flight + coalescing**: huge win on slow laptops — cancel superseded request when
  user submits again or hits Stop; never queue duplicate model requests.
- **One model turn for pure Q&A** where possible; tool loop only when steps are emitted.

## 2. Speech optimizations

- **20 ms blocks / 16 kHz mono** pipeline; keep ring prefix (≤14 blocks) so first syllable
  is never lost.
- **Endpointing**: 4 loud blocks start; 13 quiet blocks (260 ms) end (tunable 150–300 ms);
  max utterance 1500 blocks (~30 s). Energy threshold 380 RMS (Opensky `isLoud`) initially;
  Silero VAD via ONNX (`ort`) behind trait for noisy rooms — measure CPU cost (~few ms).
- **Early transcription**: at 6 quiet blocks start ASR if ≤3 s and attempts < 2; abort on
  loud block; use pending result at endpoint if still running; else final request. Gives
  ASR ~140 ms head start during the deliberate pause.
- **ASR knobs**: `beam_size=1` (greedy), lock language when UI known (`en`/`fa`), `hotwords`
  ("sky", app names, task/focus words, "Kokoro", "Cilla"), `without_timestamps` if it stops
  hallucinations, VAD filter only if not already trimmed. Hinata: beam=5 changed nothing on
  clean turbo but made small hallucinate; greedy is faster.
- **Warm ASR**: keep model loaded; avoid process spawn per turn; persistent JSON-lines sidecar
  or in-process whisper-rs; sidecar kill on timeout.
- **TTS streaming**: split LLM stream into sentences; synthesize sentence 1 while LLM streams
  sentence 2; play immediately; pre-warm both EN/FA engines at startup or first open; cache
  voices; avoid regenerating same sentence.
- **Barge-in**: bump epoch, abort LLM/ASR request, stop synthesis, clear playback queue; target
  ≤200 ms silence. Stop mic capture synchronously on Stop/release.
- **Audio device choice**: 16 kHz capture, 24 kHz playback; avoid resampling in hot path;
  cpal stream with small buffer (20 ms blocks = 320 samples); measure xruns; no AGC/NS for
  command clarity (echoCancellation only if available; else UI barge-in button/Esc).

## 3. Model selection & serving (llama.cpp)

Baseline flags for our profiles (validate against installed llama.cpp version):

```sh
llama-server -m MODEL.gguf --mmproj MMPROJ.gguf \
  --host 127.0.0.1 --port $PORT --jinja \
  --reasoning-format deepseek --reasoning off \
  -ngl 99 -fa on -ctk q8_0 -ctv q8_0 \
  -c 8192 -np 1 --cache-prompt --cache-reuse 256 \
  --image-min-tokens 256 --image-max-tokens 1024 \
  --temp 0
```

(For Nanbeige Q4_K_M, try `-ctk q5_1 -ctv q5_1` per its card; for models with MTP/draft,
see speculative section. `--image-*` flags only for dynamic-resolution models; check support
before adding.)

- **Fit in VRAM**: LFM3-VL-2B Q4+mmproj 1.22 GiB, Qwen3.5-2B 1.82 GiB, Qwen3.5-4B 3.18 GiB,
  Nanbeige4.3-3B Q4 2.60 GiB. Qwen4-35B-A3B (~20 GB) / MiniCPM-o 4.5 (10–11.5 GiB RSS) not
  interactive on these machines. Opensky: Qwen4 4-bit on M3 Max 48 GB was 1.77 s, but 10 GB
  SSD Memory Saver was **16.15 s** → SSD offload is a latency disaster.
- **Quant choice**: Q4_K_M is the sweet spot; Q6_K (Nanbeige recommended for 8–16 GB; LFM3
  +0.3 GiB) if VRAM allows; Q8_0 only if quality needs (not worth VRAM for v1). Image
  projector Q8_0/F16: LFM3 mmproj Q8 194 MiB; Qwen3.5 mmproj F16 641 MiB (Q8 not listed in
  unsloth repo at check; check `ggml-org` repo).
- **KV cache**: `-ctk q8_0 -ctv q8_0` (or model-trained q5_1/q5_1) + `-fa on`; context
  **8192** for voice/desktop (screenshots consume image tokens; 16K for long tasks); keep
  `-np 1` single slot; unified KV default.
- **Prompt caching**: `--cache-prompt` default on; stable system prompt + static tool
  schema/prefix across turns makes repeated calls near-instant TTFT (hinata measured
  0.03–0.05 s warm first token on 9B distil). `--cache-reuse 256` helps when early history
  rotates; don't mutate the prefix needlessly.
- **Reasoning off**: request `chat_template_kwargs: {"enable_thinking": false}` (Qwen3.5,
  Nanbeige) or server `--reasoning off`/`--reasoning-budget 0`; strip `<think>` blocks in
  any case (hinata `ThinkFilter`) and cap `max_tokens` (~300–500 for answers, ~80 for
  pointing, ~400–800 for JSON steps). Reasoning models without this burn the whole budget
  and delay speech (hinata ADR-011).
- **Multimodal prefill**: `--image-min-tokens`/`--image-max-tokens` (dynamic-res models) and
  resize screenshots before base64; JPEG q≈78; long edge 640–960. Opensky evidence: 480 px
  lost one of seven controls for Qwen3-VL-2B (6/7, 1.92 s) vs 640 px 7/7 (2.02 s); 4B 480
  7/7 (3.13 s) vs 640 7/7 (2.87 s); noise high due to resizing/load — **test on our box**.
  Prefer **ROI crop** around active window/control hints when available; full screen only
  when needed. Keep mmproj on GPU (`--mmproj-offload` default) unless VRAM tight.
- **Batch/threads**: CUDA on 8 GB laptop: `-ngl 99`, threads 4–8 (test; i7-11800H has 8 P-cores
  16T; `-t 6`/`-t 8`), `-tb` for batch/prompt; `--load-mode mmap` vs `mmap+mlock` (avoid
  pageouts; 31 GB RAM can mlock small models), `--no-mmap` maybe faster load but memory heavy.
- **Speculative decoding** (current llama.cpp supports `--spec-type` including
  `draft-dflash2`, `draft-dspark`, `draft-mtp`, `draft-simple`, `ngram-*`):
  draft models exist for Nanbeige4.3-3B (Dflash2 0.9B), LFM3-VL-2B/LFM2.5-VL-3B (DSpark),
  MiniCPM-V-4.7-1B (DSpark 0.2B/0.4B), Gemma 4 E2B (MTP 93 MiB Q8), Qwen3.5-4B (MTP).
  For short desktop outputs (a few tokens to ~50), drafter overhead may outweigh gains —
  measure on real pointing + JSON tasks; only enable if p50 improves without VRAM overflow.
  Ngram-cache speculation can help repetitive action JSON with zero extra model.
- **Structured outputs**: JSON schema/grammar constrain generation to `{answer, steps}` or
  `[x,y]`, eliminating retry loops/empty parses; keep schema small; one corrective retry max
  (Opensky).
- **Warm swapping**: one active model; when switching profiles, stop old process, wait for
  VRAM free, start new; keep last-used profile at startup; optional idle unload after
  N minutes (`--no-idle`? manage in app) to free GPU for games/other apps; clear UI state
  while loading.
- **Model-specific knobs**:
  - LFM3-VL-2B: non-reasoning recommended for speed; no-think mode; vision preprocessor
    native resolution/thumbnail; max image tokens (card says 64–256 for 1.6B; check 2B config).
  - Qwen3.5-2B/4B: thinking off, temp 0 (or model card non-thinking 0.7/top_p .8? use 0 for
    deterministic pointing/actions; test quality), max tokens small.
  - Nanbeige4.3-3B: `enable_thinking:false` fast mode; agentic sampling temp 1.0 top_p .95
    top_k 20 only for tool calls if temp 0 hurts; `tool_call_format="xml"` if using tools;
    preserve_thinking true for multi-turn tool use if thinking enabled (not for voice).
  - Qwen3-ASR: language lock if known; chunk audio; keep model warm; streaming via server.

## 4. Agent loop & context

- **Control map before pixels**: AT-SPI/AX tree costs ~10–50 ms locally vs a model round;
  exact local label match for "point to X" can skip the model entirely. Share hints only if
  opted in (≤48 controls; redacted).
- **Screen change detection**: hash frames (skip identical frames during waits); after an
  action batch, capture fresh frame and compare; if unchanged, send observation to model
  instead of re-running same action; never repeat failing action blindly. Opensky Gemini
  loop sampled ≤1 fps and skipped identical backgrounds; local screenshot hashed.
- **Batch actions**: allow 1–8 ordered steps/call; include `wait`; then inspect. Model can
  batch predictable sequences; fewer round trips. Hard cap 20 rounds/task.
- **Early action execution**: Opensky Realtime runs complete action request while rest of
  response streams; only if output is reliably parseable/validated (streaming JSON parser
  or per-action schema). Optional optimization after core works.
- **History compaction**: keep last ~8 turns; for long tasks keep summarized observation +
  last screenshot; prefix caching depends on stable system prompt; avoid dumping full
  screenshot history (token blowup). Max tokens 500–800 for voice/desktop replies.
- **Session epoch**: cancellation prevents wasted GPU/network work and late UI updates.
- **One vision round for pointing** vs multi-step; dedicated point prompt returns one
  coordinate pair with max 80 tokens (Opensky).

## 5. UI (GPUI) performance

- **Native GPU rendering**: GPUI targets 8 ms frame (120 fps); no DOM/WebView/bridge.
  Avoid unnecessary `cx.notify()` — only notify when rendered state changes.
- **Virtualize** history / lists (`uniform_list`, `data_table` patterns from GPUI/gpui-kit);
  don't render hidden settings panels.
- **Cache assets**: SVG icons, images via GPUI image cache; text layout caching handled by
  GPUI; avoid recreating huge styled trees every frame; use `AnyElement` sparingly.
- **Animations**: waveform/orb at 60–120 fps using GPUI animation/canvas; keep per-frame work
  tiny (e.g., 20–32 bars from mic level ring buffer); allow reduced motion.
- **Overlay**: transparent layer-shell window; only redraw on marks change; clear on stop;
  text labels edge-clamped; no full-screen opaque fill; click-through.
- **Startup**: small binary (Rust release LTO, strip, panic=abort as hinata); lazy-load
  heavy services after first frame; show bar immediately; warm model asynchronously.
- **Focus tactics**: show/focus bar quickly; restore previous window focus without flashing;
  hide bar when target overlaps (35 ms acceptable) and restore without stealing focus.
- **Overlay latency measurement**: replicate Opensky `label Hello` submit→overlay update
  benchmark (median 7.7 ms, p95 10.1 ms in Electron DOM); target ≤15 ms p50 in GPUI.
- **Tray/hotkey**: zero-polling event-driven; IPC socket non-blocking; no busy loops.

## 6. System / platform

- **Stop GPU hogs**: `docker stop qwen38-9b-distill` frees 5.85 GiB; keep sd-server off
  during tests. Consider capping background GPU use in onboarding.
- **Linux**: native llama.cpp CUDA binary/server vs Docker overhead (Docker adds memory/mmap
  layers; native binary simpler to bundle; existing Docker image fine for spikes). Use
  `nvidia-smi` to verify VRAM; avoid Vulkan vs CUDA mismatch (pick one per build).
- **Mac unified memory**: Metal llama.cpp; keep models + speech ≤10 GB; process memory
  footprint matters (avoid duplicate model copies; unload old before new); optional MLX
  sidecar for 4-bit speed if measured; power/battery: don't keep GPU busy spinning; idle
  unload/timers; App Nap/QoS if applicable.
- **Model download**: resumable, progress, checksum verify, show license before download
  (Cilla NC, LFM threshold); store under `~/.cache/sky/models/`; support offline mode.
- **Logging**: local JSONL with bounded size/rotation; latency measurements built in
  (stage timings) for `sky-eval` and diagnostics screen; no pixel/audio logging.
- **Packaging**: strip/LTO release profile; bundle fonts/icons minimal; sidecars discovered
  in PATH/app dir; clear error if missing; no orphan processes via kill-on-drop/atexit.

## 7. Measurement plan (what to record)

| Metric | How | Target |
|---|---|---|
| End-of-speech → local action dispatch | replay PCM through real pipeline, record monotonic clock; simulated driver timestamps | p50 ≤ 300 ms; compare Opensky 266 ms |
| Submit → overlay label update | `label Hello` benchmark repeat 20×; in-app clock | p50 ≤ 15 ms |
| ASR warm latency EN/FA | 1–4 s clips, 10 reps; record engine/model/lang | EN/FA p50 & p95 |
| ASR accuracy | WER/CER + exact command match on eval clips | track; target ≥ 90% FA/EN command |
| VLM pointing | Opensky 7 controls + own 20; per-image hits + ms; warmup excluded; all attempts counted | 7/7 expected for 2B/4B candidates; p50 ≤ 2.0 s (GPU) |
| VLM TTFT / decode | server logs or client timing | record; tok/s |
| First spoken word | end-of-speech → first audio sample | ≤ 2.5 s |
| TTS first audio / RTF | per sentence EN/FA | ≤ 700–900 ms / RTF |
| Disk / VRAM / RSS | `du`, `nvidia-smi`, `/proc` RSS | within budgets |
| Frame / UI | GPUI inspector/frame timing; label benchmark | no jank, ≤ 8 ms draw goal |
| Task success | 10 fixture tasks (local model) | track with versions/prompts |

Keep raw JSONL results under `eval/results/` (future) and summarize in `STATE.md` with
date, machine, model files, flags, prompt version. Never mix vendor claims with measurements.

---

## 7. Measured results on this box (2026-12-16)

- **Fast path before model:** `sky-eval commands` — 33 EN + 28 FA typed corpus entries route
  as expected in parser, and 30/30 EN + 25/25 FA fast actions execute through `sky-agent`
  with zero model calls and zero captures (except the `screenshot` command itself, which is
  `copy_region` by definition). `eval/results/commands.json`.
- **Speech early ASR:** synthetic clip replay through real endpointer/early-ASR pipeline
  (FakeAsr, simulated 120 ms ASR): 10/10 EN + 10/10 FA, 260 ms p50 dispatch (deliberate
  260 ms pause dominates; early result used on all clips), zero model calls. Real ASR not
  measured yet. `eval/results/voice_fast_path.json`.
- **Overlay label fast path (in-process/agent sink):** 20 warm `label Hello` submits: p50
  0.003 ms, p95 0.004 ms submit → overlay callback (no GPUI frame draw; see Stage 6 app
  measurement). `eval/results/overlay_label.json`.
- **Pointing:** LFM3-VL-2B Q4_K_M + Q8 mmproj full-res: 7/7, p50 341 ms / p95 345 ms, 2.5 GiB
  VRAM (`eval/results/pointing_lfm3_vl_2b_full.json`). Generic JSON-schema grammar broke
  LFM3 grounding (negative coordinates) — skip `response_format` for `lfm*` models and parse
  native `point_2d`. 640px JPEG was worse (6/7, 599 ms) in this run.
- **Qwen3.5-4B** Q4_K_M + F16 mmproj: 4/7, 664 ms p50, 4.5 GiB VRAM — below pointing gate;
  keep LFM3-VL-2B default.
- **Model-server flag note:** llama.cpp warns `--cache-reuse` is unsupported by multimodal
  and disables it; `--cache-prompt` still works. `-fa on`, KV q8_0, `-c 8192` fit. Prompt
  caching cut a repeat prompt from 1164 tokens to 4 tokens in manual check.
