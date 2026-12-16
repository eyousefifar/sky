# STATE — observed reality

> Short, factual snapshot. Update at the end of every slice. Measured numbers are
> **measured** (date/machine/command); everything else is **claim**/unverified. Work order
> is in `ROADMAP.md`; unresolved items in `docs/open-questions.md`.

Last updated: **2026-12-16** (Wave 2 integrated: app model+speech wiring, live speech
bakeoff, macOS backend code, fixture task harness; live pointing rerun passed; live
fixture task gate blocked on COSMIC XWayland click/focus).

## Phase

Wave 1 + Wave 2 integrated and green. Next: Wave 3 (UX/i18n/GPUI tests, safety/takeover
app wiring, live task unblock, speech live app smoke, platform follow-up), then Wave 4
(packaging/full eval/independent audit).

## Crate status (verified 2026-12-16 unless noted)

| Crate | Evidence | What works | Known gaps |
|---|---|---|---|
| `sky-core` | 30 tests pass | 14-action closed schema aligned with validator; canonical reply shapes (answer/steps/bare array, unknown fields rejected); EN+FA parser with 15 s one-shot `"a little more"` + platform-aware parser; session epoch; strict `models.toml` parsing (concrete profile ids, exact `size_bytes` + sha256); settings JSON; pointer default Sensitive 6/5. | Region-sum/chord checks remain Rust-only; config file/env I/O documented exception (`D-009`); live LFM reliability tracked `OQ-EVAL-2`. |
| `sky-platform` | 66 pass, 6 ignored live | Geometry mapping; `PlatformDriver`/FakeDriver; control-map redaction/hints/match; takeover watchers; Unix IPC; X11/XWayland driver (`x11rb` + xdotool typing, warp-based motion + XTest buttons/keys, window-drawable capture helpers); `linux-portal` (zbus/tokio) Screenshot + RemoteDesktop with request close/timeout/restore-token cache (`0600` atomic/symlink-safe) + X11 fallback/env override; bounded zbus AT-SPI reader wired into `control_map()` + focused-window fallback; probe; macOS native backend implemented behind `cfg(target_os="macos")` (compile/clippy-checked for aarch64/x86_64 Apple, not linked/run). | **Live discovery:** on COSMIC XWayland root `GetImage` fails BadMatch (window drawable capture works), XTest fake motion ignored (XWarpPointer works), `_NET_ACTIVE_WINDOW=0`, synthetic clicks to fixture window unreliable; portal Screenshot/RemoteDesktop consent branch live-blocked; PipeWire ScreenCast frames absent; AT-SPI Wayland-native GTK extents window-local; macOS runtime hardware-unverified; no hotkey/tray impl. Tracked OQ-PLAT-1..5. |
| `sky-model` | 38 tests pass | ChatModel + loopback provider/fake; LlamaServer health/metadata (`/props`→`/v1/models` mismatch rejects+reaps, unavailable flagged)/SIGTERM→SIGKILL reap/early-exit/timeout; ModelService swap old-PID check + bounded nvidia-smi VRAM wait, check_running + restart-once ensure_running; manifest requires exact `size_bytes`+sha256, download verifies exact size/hash, rejects redirects/credentials, cleans partials. | Live app download/load/swap/stop smoke still pending (`OQ-MODEL-5`); profile-switch stop/load serialization noted in app. |
| `sky-speech` | 120 pass, 5 ignored live | PCM/WAV (16/32-bit, placeholder sizes), energy endpointer, early-ASR pipeline with epoch polling, ASR (`FakeAsr`, `WhisperCliAsr`, `HttpAsr`, `JsonLinesAsr` supervised sidecar), TTS (`FakeTts`, `HttpTts` OpenAI fields, `JsonLinesTts` inline/path/out_dir/`ok:false`), script TtsRouter/sentence splitter, barge-in SpeechQueue with panic isolation, cpal capture/playback, `SpeechEnginesConfig` env factory (`SKY_SPEECH_*`), live ignored tests. | Default whisper.cpp/GGUF unavailable locally; `eval/speech/*.wav` identical synthetic clips; Cilla FA roundtrip CER high; live app mic→TTS path unmeasured; Silero VAD absent; all-or-nothing env config. Tracked OQ-MODEL-3/4, OQ-SPEECH-1/2. |
| `sky-agent` | 46 tests pass | Single prompt source; router; guard; Agent loop with fresh-frame verify/correction retry/20 rounds/approval/point-never-click/opt-in hints; pointer takeover during AskAct+Point waits and action execution/wait; TurnHost overlap hide/restore tests; `AgentSettings.mac` parser; reply validation; ChatModelAdapter now skips generic schema only for LFM **point array** while sending constrained schema for LFM object action tasks (verified live: valid `{action,x,y}` outputs). | Key/focus takeover hooks; app TurnHost bar-overlap no-op; live task clicks blocked on platform (OQ-AGENT-3). |
| `sky-eval` | 24 tests pass | commands/injection/pointing/label/voice/tasks; metadata complete non-empty machine/session/commit/prompt fingerprint; pointing gate checks hits ≥6/7 AND p50 ≤2.5 s + target; label/voice honest flags; tasks deterministic 3/3 + gated `--live` runner with GTK3 fixture app/guarded driver; fixture app fixed `Gdk 3.0` version requirement; debug hooks env-gated. | Live task gate 0/3 blocked on COSMIC XWayland click delivery/focus; real GPUI paint; live ASR/TTS scoring/human clips. |
| `sky-app` | 61 pass (69 with `test-support`) | Production `TurnEngine` single `Agent` on worker with dynamic `ModelSlot` endpoint resolution (`LocalChatModel` over loaded URL, fallback SKY_MODEL_PORT, honest offline); model backend download/load/stop real wiring + CLI `--download`; dynamic model chip/status/profile switch stops mismatched model + epoch bump; speech service explicit-invoke capture worker + SpeechPipeline via env factory + TTS queue/playback with Stop/Esc/new-turn barge-in; honest errors for missing config; review UI forwards Rust guard decisions; overlay callback/render/next-frame timing hooks; GPUI shell; CLI/IPC/probe. | Live app model/mic/TTS smoke unrun; `TurnHost` bar-overlap no-op; profile-switch stop/load race serialization; settings change rebuilds Agent (optional `set_settings`); i18n strings partly hard-coded English; real COSMIC GPUI paint smoke pending; `SKY_SPEECH_*` all-or-nothing makes mic unavailable unless all groups configured. |

**Quality baseline (measured 2026-12-16 after Wave 2 integration):**
- `scripts/check-docs.sh` OK (3 models, 3 profiles, 33 requirements, 16 acceptance ids, 14 decisions)
- `scripts/verify.sh` PASS: fmt check, clippy `-D warnings` all targets, `cargo test
  --workspace` **385 passed, 0 failed, 11 ignored**, deterministic evals
  `commands`/`injection`/`voice`/`label`/`tasks`.
- Requires sourcing `~/.local/sky-sysroot/env.sh` when present (verify.sh does it);
  otherwise GPUI app link fails on missing `libxkbcommon-x11`.

## Live measurements (measured 2026-12-16, Linux COSMIC, RTX 3080 Laptop 8 GB)

### Model pointing (`A-VISION-POINTING`, rerun with Wave 1 metadata/gate)
Container `ghcr.io/ggml-org/llama.cpp:server-cuda` (image `sha256:758a9690…`), model
LFM3-VL-2B Q4_K_M + mmproj Q8_0, full-res PNG (`--max-edge 0`), warm-up excluded:
**7/7 hits, p50 345.5 ms, gate ok=true**; metadata machine=`pop-os`, session=`COSMIC`,
commit=`e40c083`, model/file/quant/engine_version recorded. Output
`eval/results/pointing_lfm3_vl_2b_full.json`. Previous full-res baseline 7/7 p50 341 ms.
Qwen3.5-4B 4/7 / Qwen3-VL-2B 5/7 below gate (older results remain).

### Speech live bakeoff (TTS-generated 10 EN + 10 FA command clips, `/tmp/opencode/speech-live/`)
- Kokoros EN TTS HTTP: 10/10 synthesized, first 485 ms, warm mean 269 ms (median 271).
- Cilla FA TTS JSONL (out_dir + long timeout): 10/10, first 3317 ms, warm mean 309 ms.
- faster-whisper large-v3-turbo JSONL ASR: EN 10/10 exact, CER 0.0, warm 168–172 ms
  (first ~4.2 s load); FA 0/10 exact, mean CER ~0.43 (roundtrip intelligibility poor).
- Parakeet HTTP EN candidate: 10/10 exact, CER 0.0, 64–118 ms (English-only).
- cpal capture/playback live smoke passed; all test servers/sidecars stopped (preexisting
  koko PID 2151468 left untouched). Live ignored speech tests passed.
- `eval/speech/*.wav` are byte-identical synthetic clips (not valid for live ASR accuracy).

### Portal / AT-SPI live
- Probe selects `linux-portal`, `portal_backend_available=true`, `atspi_tree_reader=true`;
  portal `CreateSession` handshake pass; AT-SPI focused-window walk + controlled GTK3
  XWayland fixture buttons (`SkyOK`/`SkyCancel`, roles/bounds) pass.
- Portal Screenshot attempt bounded-timeout blocked on interactive consent (closed cleanly,
  no pixels/files left); RemoteDesktop consent/injection skipped; PipeWire frames absent.
- AT-SPI Wayland-native GTK reports window-local `(0,0)` extents; X11/XWayland GTK global.

### Fixture task live attempt (`A-TASK-LOOP`)
- Fixture app/GTK3 X11 launches, stays ready, capture of fixture window drawable works,
  LFM/Qwen produce valid action JSON under constrained object schema.
- **Blocked:** on this COSMIC XWayland session `_NET_ACTIVE_WINDOW=0`; synthetic clicks
  through XTest/XWarpPointer did not reliably reach the fixture window (manual xdotool
  click worked once, then not; root `GetImage` BadMatch; XTest fake motion ignored,
  XWarpPointer works; window drawable capture works). Guarded driver fails closed. Live
  gate remains 0/3; `eval/results/tasks_live.json` records the failed/blocked run.
  Deterministic `tasks` 3/3 passes. Tracked OQ-AGENT-3/OQ-PLAT-5.

## Deterministic harness (`eval/results/`, refreshed Wave 2)

- `commands.json`: parser **33 EN + 28 FA** all expected; fast-path agent **30/30 EN +
  25/25 FA**, zero model calls (only explicit screenshot captures).
- `injection.json`: **10/10**.
- `overlay_label.json`: in-process callback p50 ~0.0034 ms (`measures_gpui_paint=false`).
- `voice_fast_path.json`: synthetic 10 EN+10 FA, **10/10 + 10/10**, p50/p95 **260 ms**,
  early ASR used all, `asr_is_fake=true`.
- `tasks.json`: deterministic scripted **3/3**, approvals recorded,
  `live_fixture_tasks_measured=false`.

## Machine facts & assets (measured 2026-12-16)

- Pop!_OS COSMIC Wayland (`wayland-1`, XWayland `:1`), i7-11800H, 31 GiB RAM, RTX 3080
  Laptop 8 GB, rustc/cargo 1.100.1. Two outputs: HDMI-A-2 2560x1440 at 0,0 and eDP-1
  1920x1080 at +2560+486 (RandR primary eDP); root 4480x1566.
- GPUI deps via `~/.local/sky-sysroot/env.sh` (script `crates/sky-app/scripts/setup-linux-deps.sh`).
- Models cached under `~/.cache/sky/models/{lfm3_vl_2b,qwen3_5_4b,qwen3_vl_2b}` with
  byte sizes + sha256 pinned in `models.toml`; `qwen38-9b-distill` container stopped.
- Speech assets: `~/Apps/hinata-voice` (Kokoros+Kokoro ONNX/voices, Parakeet server/model,
  sample EN wav), `/home/sixpath/Codes/hinata/app/sidecars/{stt-whisper,tts-cilla}` python
  sidecars/models+prompts; `~/hf_access_token` present. UI tooling: PyGObject GTK3,
  `zenity`, `xdotool`, `xprop`, `xwininfo`; no tkinter/PyQt/Xvfb.

## Known gaps / risks

Tracked in `docs/open-questions.md` (OQ-MODEL-1..5, OQ-PLAT-1..5, OQ-UI-1/3/4,
OQ-AGENT-1..3, OQ-EVAL-1/2, OQ-SPEECH-1/2). Wave 3 priorities:
- UX/i18n/RTL + GPUI headless tests (`A-GPUI-QA`), real COSMIC display paint timing.
- Unblock live fixture tasks (XWayland click/focus vs portal input) and record A-TASK-LOOP.
- Wire app `TurnHost` bar-overlap/focus + key/focus takeover; serialize profile switch ops.
- Live app model/mic/TTS smoke; human EN/FA speech clips / FA TTS quality.
- Platform follow-up (portal consent smoke/PipeWire, Wayland GTK extents), macOS hardware
  verification remains external hardware-gated.
- Packaging/full eval/final independent audit (Wave 4).

## Next

Follow `ROADMAP.md` Wave 3/Wave 4. Run:

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true
scripts/verify.sh
scripts/check-docs.sh
```
