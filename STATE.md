# STATE — observed reality

> Short, factual snapshot. Update at the end of every slice. Measured numbers are
> **measured** (date/machine/command); everything else is **claim**/unverified. Work order
> is in `ROADMAP.md`; unresolved items in `docs/open-questions.md`.

Last updated: **2026-12-16** (docs rewrite + strict manifest baseline; code tree was being
edited concurrently earlier on 2026-12-16 — re-run gates before claiming a slice done).

## Phase

Workspace implementation foundation exists and builds/tests with the documented local
GPUI sysroot env; the production app integration and live platform/speech/model slices are
still in progress. Next slice: **S1** in `ROADMAP.md` (after S0 gates below pass).

## Crate status (verified 2026-12-16 unless noted)

| Crate | Evidence | What works | Known gaps |
|---|---|---|---|
| `sky-core` | 27 tests pass | 14-action schema/validator/allowlist/chords, EN+FA parser with 15 s one-shot `"a little more"`, session epoch, strict `models.toml` parsing (single concrete profile ids + sha256), settings JSON. | Schema/validator alignment and answer-only shape tracked in `OQ-EVAL-2`; config file/env I/O is documented exception (`D-009`). |
| `sky-platform` | 50 tests pass, 1 ignored live X11 | Geometry 0..1000 mapping incl. y-flip, `PlatformDriver` + `FakeDriver`, control map redaction/hints/local label match, takeover watchers, Unix socket IPC, Linux X11/XWayland driver (`x11rb` capture/RandR/XTEST, xdotool typing), portal/AT-SPI probe, `sky-probe` example, macOS skeleton. | `control_map()` returns `None` (AT-SPI tree reader not implemented); COSMIC ScreenCast/RemoteDesktop portal capture/input not implemented; active window null on this COSMIC session; macOS driver returns `Unavailable`; no global-hotkey/tray impl. Tracked OQ-PLAT-1..5. |
| `sky-model` | 24 tests pass | `ChatModel` trait + loopback OpenAI-compatible client (streaming/non-stream/vision/JSON schema/cancel/think filter), `FakeChatModel`, `LlamaServer` supervisor (health/log/early-exit/timeout/kill+reap/Drop), single-active `ModelService` swap/unload, `models.toml` args, download helper with size/sha256 verification. | `/props` check, wait-for-VRAM-free swap, crash monitor/restart, graceful stop, app download/load wiring absent (OQ-MODEL-5). |
| `sky-speech` | 100 tests pass, 2 ignored live cpal | 16 kHz/20 ms PCM/WAV/resample, energy VAD + endpointer (4 loud start, 14 prefix, 6 quiet early, 13 quiet end, 1500 cap), `SpeechPipeline` early-ASR/cancel/join, `FakeAsr`/`WhisperCliAsr`/`HttpAsr`, `FakeTts`/`HttpTts`/`JsonLinesTts`, script `TtsRouter` + sentence splitter, barge-in `SpeechQueue`, `CpalCapture`/`CpalPlayback`. | Real ASR/TTS engines not live-measured/baked off; Silero VAD not implemented; app mic/TTS wiring not done; defaults/candidates in OQ-MODEL-3/4 & OQ-SPEECH-1/2. |
| `sky-agent` | 38 tests pass | Single prompt source (`prompt.rs`, untrusted wrapper/stable prefix/token budgets), router Fast/Point/AskAct/Chat, one-shot Rust-owned guard (45 s timeout/window change/cancel), `Agent` loop (fresh frame, hash-unchanged note, one correction retry, max 20 rounds, approval for risky actions, pointing marker only, opt-in hints, pointer takeover during AskAct model wait), `ChatModelAdapter` (skips generic schema for `lfm*` documented). | Takeover only pointer during AskAct wait (not actions/Point or keys/focus); bar-overlap hook not wired in app; app does not route turns through `Agent` yet (OQ-AGENT-1/2). |
| `sky-eval` | 11 tests pass | `commands` (EN+FA parser/fast-path agent), `injection`, `pointing` (7-fixture + corrected checkbox box), `label` (in-process overlay callback), `voice` (synthetic endpointer/early-ASR/FakeAsr + fast-path). Fixtures/results under `eval/`. | Pointing/eval metadata incomplete (`meta.machine` empty, no model/quant/flags/prompt/commit); label measures callback not GPUI paint; voice uses FakeAsr not live ASR; pointing gate checks hits but not p50 latency; no live multi-step fixture tasks (OQ-EVAL-1/2, OQ-AGENT-3). |
| `sky-app` | 37 tests pass (with sysroot env) | GPUI shell modules (bar/overlay/review/settings/onboarding/theme/input), CLI (`--toggle/--stop/--quit/--probe`), Unix socket IPC polling, event queue, workers, pure UI state machines, `AppStore` fast path/overlay/review/settings/onboarding logic, honest offline error. | Production path still uses app-side `LocalModelHttpBackend` raw chat prompt; does not use `sky_agent::Agent`/`ChatModelAdapter`/`ModelService`/speech. Model download/load/stop and mic remain stubs; i18n strings partly hard-coded English; no `#[gpui::test]` tests; GPUI smoke/overlay paint latency not measured. Tracked OQ-AGENT-2/UI-1..4. |

**Quality baseline (measured 2026-12-16):** `scripts/check-docs.sh` OK (3 models, 3
profiles, 32 requirements, 16 acceptance ids, 10 decisions); `scripts/verify.sh` PASS
(fmt check, clippy `-D warnings` all targets, `cargo test --workspace` **287 passed, 0
failed, 3 ignored**, deterministic `commands`/`injection`/`voice`/`label` evals). Requires
sourcing `~/.local/sky-sysroot/env.sh` (verify.sh does this automatically when present);
without it the GPUI app link fails on missing `libxkbcommon-x11`.

**Docs/manifest baseline:** docs rewritten into contracts/acceptance/open-questions/
testing/setup/decisions/reference; `models.toml` strict (single concrete model/speech ID
per profile, sha256 pinned for all active files, experimental entries removed, split
profile removed from active profiles); old planning files and ADR folder archived out of
the normative tree.

## Measured on this machine (2026-12-16, Pop!_OS COSMIC, RTX 3080 Laptop 8 GB, rustc 1.100.1)

### Deterministic harness (`eval/results/`)
- `commands.json`: parser **33 EN + 28 FA** all expected; fast-path agent **30/30 EN +
  25/25 FA**, zero model calls; only explicit `screenshot` captures.
- `injection.json`: **10/10** labels handled (secret redaction/untrusted wrapper/normal kept).
- `overlay_label.json`: 20 warm `label Hello` submits → in-process overlay callback p50
  0.003 ms / p95 0.004 ms (**not** GPUI draw; see OQ-UI-4).
- `voice_fast_path.json`: 20 synthetic 16 kHz clips (10 EN + 10 FA) through real endpointer/
  early-ASR pipeline with `FakeAsr` reference transcript + simulated 120 ms ASR: **10/10 EN
  + 10/10 FA**, p50/p95 **260 ms** end-of-speech → dispatch, early ASR used on all 20, zero
  model calls/captures. Validates pipeline structure, **not** live ASR accuracy.
- `probe.json`: session `wayland`/`COSMIC`, `WAYLAND_DISPLAY=wayland-1`, `DISPLAY=:1`;
  `linux-x11` driver connected, XTEST present; primary monitor `x11-35` 1920×1080 at
  `(2560, 486)`; portals include ScreenCast v5/RemoteDesktop v2/Screenshot v2, no
  GlobalShortcuts; AT-SPI bus reachable 7 apps, tree reader not implemented; active window
  null; tools `xdotool`, `cosmic-screenshot`, `wl-copy`, `gdbus`, `busctl`.

### Live local-model pointing (llama.cpp server-cuda image digest `sha256:758a9690…`, loopback :8099)
Stopped Docker `qwen38-9b-distill` (5.85 GiB) first. Full-resolution PNG input; warm-up
excluded from p50/p95; all attempts counted. See `docs/acceptance.md` `A-VISION-POINTING`.
- **LFM3-VL-2B Q4_K_M + mmproj Q8_0** (`~/.cache/sky/models/lfm3_vl_2b/`, 2,507 MiB GPU
  used): **7/7 hits, p50 341 ms, p95 345 ms** (first request 768 ms). Skip generic
  `response_format` for `lfm*`; parse native `[{"point_2d":[x,y]}]`. 640px JPEG run: 6/7,
  p50 599 ms.
- **Qwen3.5-4B Q4_K_M + mmproj F16** (`~/.cache/sky/models/qwen3_5_4b/`, 4,535 MiB GPU
  used, 14 s start): **4/7**, p50 664 ms / p95 747 ms (640px: 1/7). Below gate; not default
  for pointing (OQ-MODEL-1).
- **Qwen3-VL-2B-Instruct Q4_K_M + mmproj F16** (`~/.cache/sky/models/qwen3_vl_2b/`,
  3,525 MiB, 1.4 s): **5/7** (schema) / 4/7 (Opensky-style prompt no schema), p50 480 ms /
  p95 560 ms. Below gate; evaluation fallback only.
- Server warns `--cache-reuse` unsupported for multimodal (auto-disabled; removed from
  `models.toml` default flags); prompt caching works (repeat prompt 1164→4 tokens observed).
- Raw outputs: `eval/results/pointing_*.json`.

## Machine facts (measured 2026-12-16)

- Linux box: Pop!_OS, kernel 7.2.15, COSMIC Wayland (`XDG_CURRENT_DESKTOP=COSMIC`,
  `WAYLAND_DISPLAY=wayland-1`, XWayland `DISPLAY=:1`), i7-11800H (8c/16t), 31 GiB RAM,
  RTX 3080 Laptop 8 GB (driver 595.104, CUDA 13.2), rustc/cargo 1.100.1.
- GPUI Linux dev packages missing from apt without sudo; local sysroot script
  `crates/sky-app/scripts/setup-linux-deps.sh` writes `~/.local/sky-sysroot/env.sh`;
  `source` it before building/linking `sky-app`.
- Model cache present: `~/.cache/sky/models/{lfm3_vl_2b,qwen3_5_4b,qwen3_vl_2b}/` (hashes
  pinned in `models.toml`). `qwen38-9b-distill` container stopped for local model work;
  restart manually if still needed.
- Local speech assets from prior work untouched: `~/.cache/huggingface/hub` (Cilla,
  faster-whisper), `~/Apps/hinata-voice` (Kokoro ONNX/voices, Kokoros, parakeet).

## Known gaps / risks

Tracked with decision gates in `docs/open-questions.md`: OQ-MODEL-1..5, OQ-PLAT-1..5,
OQ-UI-1..4, OQ-AGENT-1..3, OQ-EVAL-1/2, OQ-SPEECH-1/2. Highest priority for next slice:
- S1: route `sky-app` through `sky_agent::Agent` + adapters; delete raw prompt backend/
  duplicate turn loop; honest disabled states for model/mic actions; add GPUI overlay paint
  timing/tests.
- S2: wire app model download/load/stop + CLI `--download`; supervisor hardening; eval
  metadata/latency gating.
- S3: live speech engines/bake-off/mic/TTS integration; close speech defaults.
- S4: COSMIC portals/AT-SPI/active window and macOS backend (or explicitly defer with
  product decision; current claims are X11-only).

## Next

Follow `ROADMAP.md` from S0 → S1. Run:

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true
scripts/verify.sh
scripts/check-docs.sh
```
