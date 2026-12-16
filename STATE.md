# STATE — observed reality

> Short, factual snapshot. Update at the end of every slice. Measured numbers are
> **measured** (date/machine/command); everything else is **claim**/unverified. Work order
> is in `ROADMAP.md`; unresolved items in `docs/open-questions.md`.

Last updated: **2026-12-16** (Wave 3 integrated: UX/i18n/RTL + 18 GPUI headless tests,
TurnHost bar-overlap/serialized model ops, live fixture task gate **3/3**, live speech
fixtures, packaging/licenses/setup helper; COSMIC XWayland input findings documented).

## Phase

Waves 1–3 integrated and green. Next: Wave 4 — full eval corpus/benchmarks, packaged build
smoke, independent audits, final docs sync. Hardware/external blockers remain explicitly
tracked (macOS runtime, portal consent, human-mic speech clips, real GPUI display QA).

## Crate status (verified 2026-12-16)

| Crate | Evidence | What works | Known gaps |
|---|---|---|---|
| `sky-core` | 30 tests pass | Closed 14-action schema aligned with validator; canonical reply shapes; EN+FA parser + platform-aware parser; session epoch; strict `models.toml` (single concrete profile ids, exact `size_bytes`+sha256); settings JSON; pointer default Sensitive. | Region-sum/chord validation Rust-only; config file/env I/O documented exception (`D-009`); live LFM reliability `OQ-EVAL-2`. |
| `sky-platform` | 66 pass, 6 ignored live | Geometry; driver/fake; control map redaction/hints/match + `TextField` role; takeover watchers; IPC; X11/XWayland driver (`x11rb`, warp pointer, XTest buttons/keys, window-drawable capture helpers); `linux-portal` (zbus/tokio) Screenshot/RemoteDesktop + restore-token cache/close-timeout + X11 fallback/env override; bounded zbus AT-SPI reader + focused-window fallback; probe; macOS backend implemented/compile-checked for Apple targets (not linked/run). | COSMIC XWayland live caveats: root `GetImage` BadMatch, XTest synthetic events dropped, `_NET_ACTIVE_WINDOW=0`, `XSetInputFocus` breaks GTK entry focus; portal Screenshot/RemoteDesktop consent live-blocked; PipeWire ScreenCast frames absent; Wayland-native GTK AT-SPI window-local extents; macOS runtime unverified; no hotkey/tray impl. Tracked OQ-PLAT-1..5. |
| `sky-model` | 38 tests pass | ChatModel + loopback provider/fake; supervisor health/metadata (`/props`→`/v1/models`, mismatch reject+reap, unavailable flag)/SIGTERM→SIGKILL reap/early-exit/timeout; ModelService swap old-PID check + bounded nvidia-smi VRAM wait + restart-once ensure_running; manifest exact `size_bytes`+sha256, download verifies both/cleans partials/rejects redirects. | Live app download/load/swap/stop smoke pending (`OQ-MODEL-5`). |
| `sky-speech` | 122 pass, 5 ignored live | PCM/WAV (16/32-bit, placeholder sizes), energy endpointer, early-ASR pipeline with epoch polling, ASR (`FakeAsr`, `WhisperCliAsr`, `HttpAsr`, `JsonLinesAsr`), TTS (`FakeTts`, `HttpTts`, `JsonLinesTts` inline/path/out_dir/`ok:false`), router/splitter, barge-in queue panic isolation, cpal capture/playback, `SpeechEnginesConfig` env factory, ignored live tests, committed `eval/speech_live/` fixtures + `SKY_SPEECH_LIVE_MANIFEST` scoring. | No whisper.cpp/GGUF local; fixtures TTS-generated not human-mic; Cilla FA CER improved voice2 0.43→0.28 still imperfect; live app mic→TTS smoke pending; Silero VAD absent. OQ-MODEL-3/4, OQ-SPEECH-1/2. |
| `sky-agent` | 46 tests pass | Prompt source; router; guard; Agent loop with fresh-frame verify (+60 ms settle before verification capture), correction retry, 20 rounds, approval, point-never-click, opt-in hints, repeated identical mutating batch skipped as completion; pointer takeover during AskAct+Point waits and actions/waits; TurnHost overlap tests; `mac` parser; reply validation; ChatModelAdapter skips generic schema only for LFM point array (object action schema works live). | Key/focus takeover hooks; live COSMIC focus/no-steal smoke (`OQ-AGENT-1`). |
| `sky-eval` | 25 pass, 1 ignored live | commands/injection/pointing/label/voice/tasks; complete metadata; pointing dual gate; honest label/voice flags; deterministic tasks 3/3; live fixture app (GTK3 core events, fixture simulated control map incl. textfield hints, guarded driver, window-drawable capture), `tasks --live` **3/3 passed** with Qwen3.5-4B + metadata/forbidden 0; live guarded fixture input smoke passes. | 10-task live corpus expansion; real GPUI paint; human speech clips; fixture transport is controlled-testing only (production XWayland needs portal consent). |
| `sky-app` | 74 pass default, 92 with `test-support` | Single `TurnEngine` `Agent` worker + dynamic model endpoint slot; model download/load/stop + CLI `--download`, FIFO `ModelOperationRunner` serialization + shutdown join; explicit-invoke mic/ASR pipeline/TTS queue with barge-in + split ASR/EN/FA env config (explicit per-language errors); production TurnHost bar-overlap hide/restore via foreground events with focus-neutral reopen; full EN/FA i18n table, RTL-aligned input/answer/labels/overlay wrap+clamp, localized settings/onboarding/review/about/licenses, reduced-motion sync, focus rings, Ctrl/Cmd+, settings action; 18 headless GPUI tests incl. EN/FA/AccessKit/focus/review/onboarding. | Real COSMIC display screenshots/paint/focus smoke; some non-owned store/service error/operation strings still English; mic waveform level not exposed (honest static state); Vazirmatn not bundled; settings view scrollable at 620×640; live app model/mic/TTS smoke pending. |

**Quality baseline (measured 2026-12-16 after Wave 3 integration):**
- `scripts/check-docs.sh` OK (3 models, 3 profiles, 33 requirements, 16 acceptance ids,
  16 decisions).
- `scripts/verify.sh` PASS: fmt check, clippy `-D warnings` all targets, `cargo test
  --workspace` **401 passed, 0 failed, 12 ignored**, deterministic evals
  `commands`/`injection`/`voice`/`label`/`tasks`.
- Requires sourcing `~/.local/sky-sysroot/env.sh` when present (verify.sh does it);
  otherwise GPUI app link fails on missing `libxkbcommon-x11`.
- `scripts/setup.sh --check` OK; `desktop-file-validate` OK; Info.plist parses; packaging
  license notices under `packaging/licenses/`.

## Live measurements (measured 2026-12-16, Linux COSMIC, RTX 3080 Laptop 8 GB)

### Model pointing (`A-VISION-POINTING`)
Container `ghcr.io/ggml-org/llama.cpp:server-cuda` (image `sha256:758a9690…`), LFM3-VL-2B
Q4_K_M + mmproj Q8_0, full-res PNG: **7/7 hits, p50 345.5 ms, gate ok=true**; metadata
complete (machine/session/commit/model/file/quant/engine_version). Output
`eval/results/pointing_lfm3_vl_2b_full.json`. Qwen3.5-4B 4/7 / Qwen3-VL-2B 5/7 (older)
below pointing gate; Qwen3.5-4B used for live task loop with control hints.

### Fixture task loop (`A-TASK-LOOP`)
`sky-eval tasks --live` on controlled GTK3 fixture (`GDK_BACKEND=x11`,
`GDK_CORE_DEVICE_EVENTS=1`; window-targeted core-event input; fixture simulated control
hints; guarded driver/denied open/record/copy_region; eval-only auto-allow approver):
**3/3 passed** with Qwen3.5-4B Q4_K_M + mmproj F16 (metadata complete, forbidden escapes
0); output `eval/results/tasks_live.json`. Tasks: click Add Note + enable reminders; click
entry/type hello/click Add Note; scroll list + enable reminders. Real validated:
screenshot window-drawable capture, model JSON under object schema, approvals, fresh-frame
verify, repeated-batch guard. Note: production generic X11/XWayland input on COSMIC still
needs portal RemoteDesktop consent (XTest synthetic events dropped by COSMIC XWayland);
controlled fixture strategy uses GDK core events + window-targeted SendEvent.

### Speech live bakeoff (`eval/speech_live/`, 20 distinct TTS-generated clips)
- Kokoros EN TTS HTTP: 10/10, first 485 ms, warm mean 269 ms (median 271).
- Cilla FA TTS JSONL: 10/10, first 3317 ms, warm mean 309 ms (median 300); voice2 FA
  roundtrip CER 0.284 (2/10 exact) vs voice1 CER 0.430 (0/10).
- faster-whisper large-v3-turbo JSONL ASR: EN 10/10 exact CER 0.0 warm 168–172 ms;
  FA 0/10 exact CER ~0.43 (roundtrip issue; no host errors).
- Parakeet HTTP EN: 10/10 exact CER 0.0, 64–118 ms (English-only).
- cpal capture/playback live smoke passed; all test servers/sidecars stopped; preexisting
  koko PID 2151468 untouched. TTS-generated fixtures not human-mic; human 10+10 clips
  still needed for final ASR default.

### Portal / AT-SPI live
Probe selects `linux-portal`, `portal_backend_available=true`, `atspi_tree_reader=true`;
portal CreateSession handshake pass; AT-SPI focused-window walk + controlled GTK3 XWayland
fixture buttons pass; Screenshot consent attempt bounded-timeout/close with no pixels/files
left; RemoteDesktop consent/injection skipped; PipeWire frames absent; Wayland-native GTK
AT-SPI window-local extents limitation.

## Deterministic harness (`eval/results/`)

- `commands.json`: parser **33 EN + 28 FA**; fast-path agent **30/30 EN + 25/25 FA**, zero
  model calls (only explicit screenshot captures).
- `injection.json`: **10/10**.
- `overlay_label.json`: in-process callback p50 ~0.0034 ms (`measures_gpui_paint=false`).
- `voice_fast_path.json`: synthetic 10 EN+10 FA, **10/10 + 10/10**, p50/p95 **260 ms**,
  early ASR used all, `asr_is_fake=true`.
- `tasks.json`: deterministic scripted **3/3** with approvals, `live_fixture_tasks_measured=false`.
- `tasks_live.json`: live **3/3**, `live_fixture_tasks_measured=true`.

## Packaging & machine facts (measured 2026-12-16)

- Pop!_OS COSMIC Wayland (`wayland-1`, XWayland `:1`), i7-11800H, 31 GiB RAM, RTX 3080
  Laptop 8 GB, rustc/cargo 1.100.1. Two outputs: HDMI-A-2 2560x1440 at 0,0; eDP-1
  1920x1080 at +2560+486 (RandR primary eDP); root 4480x1566.
- GPUI deps via `~/.local/sky-sysroot/env.sh` (`crates/sky-app/scripts/setup-linux-deps.sh`);
  `scripts/setup.sh --check` validates env/build/print commands.
- Models cached under `~/.cache/sky/models/{lfm3_vl_2b,qwen3_5_4b,qwen3_vl_2b}` with
  exact sizes+sha256 in `models.toml`; `qwen38-9b-distill` stopped.
- Speech assets: `~/Apps/hinata-voice` (Kokoros+Kokoro ONNX/voices, Parakeet server/model,
  sample EN wav), `/home/sixpath/Codes/hinata/app/sidecars/{stt-whisper,tts-cilla}`;
  `~/hf_access_token` present. UI tooling: PyGObject GTK3, zenity, xdotool, xprop, xwininfo;
  no tkinter/PyQt/Xvfb.
- Packaging: `packaging/linux/sky.desktop`, `packaging/macos/Info.plist` (usage strings),
  `packaging/licenses/`, `packaging/README.md`, `scripts/setup.sh`; no icon asset yet;
  packaged release build/app probe smoke unrun.

## Known gaps / risks

Tracked in `docs/open-questions.md`. Wave 4 priorities:
- Full eval corpus/benchmarks: 10-task live corpus, own screenshots/controls, 20 EN/FA
  commands, human speech clips, p50/p95 memory/binary/startup; real GPUI paint; packaged
  build/probe smoke.
- Remaining localization strings in non-owned store/service errors; real COSMIC screenshots/
  focus/shaping/Vazirmatn decision; macOS hardware verification; portal consent/PipeWire/
  Wayland GTK extents; production X11 fallback input strategy on COSMIC; live app model/
  mic/TTS end-to-end; human speech/TTS quality decisions.
- Independent contract-vs-code/acceptance audit and fresh-eyes docs audit.

## Next

Wave 4 final eval/audit/sync; run:

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true
scripts/verify.sh
scripts/check-docs.sh
```
