# STATE — observed reality

> Short, factual snapshot. Update at the end of every slice. Measured numbers are
> **measured** (date/machine/command); everything else is **claim**/unverified. Work order
> is in `ROADMAP.md`; unresolved items in `docs/open-questions.md`.

Last updated: **2026-12-19** (Freefall input monitor slice + brand visual refresh + approval
window-change polling + owner-only IPC + model-lab scaffold + AT-SPI privacy/walk hardening;
full gate re-run; counts 417 default / 96 test-support, 13 ignored).

## Phase

Waves 1–4 implementation and verification complete for this machine's available hardware/
services; remaining items are explicitly external/hardware/quality-gated in
`docs/open-questions.md` (macOS runtime, portal consent/PipeWire, human-mic speech clips,
real COSMIC GPUI screenshots/paint/focus, live app mic/TTS/barge-in, cloud optional/backlog).
Added 2026-12-19: Freefall (MIT) research evaluated both `walidboulanouar/freefall` and
`colonelpanic8/freefall`; adopted slices: X11/XInput2 global user-input monitor and
KillSwitch/InputArbiter with attribution (`D-017`), brand visual identity from the README
banner (`D-018`), approval window-change polling + owner-only IPC (`D-019`), and a
model-lab scaffold (`scripts/model_lab/`, `OQ-MODEL-6`) plus AT-SPI privacy/walk hardening. Other Freefall patterns (portal
PipeWire ScreenCast, full shell/typed-text safety gate, early-audio/stream-guard details)
remain reference material, not imported.

## Crate status (verified 2026-12-19)

| Crate | Evidence | What works | Known gaps |
|---|---|---|---|
| `sky-core` | 30 tests pass | Closed 14-action schema aligned with validator; canonical reply shapes; EN+FA parser + platform parser; session epoch; strict `models.toml` profile/file validation (exact `size_bytes`+sha256); settings JSON; pointer default Sensitive 5 action/6 wait. | Region-sum/chord validation Rust-only; config file/env I/O documented exception (`D-009`); legacy `models` profile field parsed but rejected by check-docs. |
| `sky-platform` | 77 pass, 7 ignored live | Geometry; driver/fake; control map redaction/hints/match + `TextField` role (AT-SPI text/entry+AXTextField/AXTextArea labels only, values never read; matching id 79); AT-SPI hardening: numeric `GetRole` fallback for localized names, secure/password (role 40/`password text`) subtree skip before name/extents/children, non-SHOWING pruning below depth 0, disabled not listed, fake-node walk tests; takeover; global input monitor (`input_monitor`: `KillSwitch` Esc-twice within 1 s, `InputArbiter` busy key/button/scroll/3-move interrupt, XTest `EVENT_TAG` ignore, fail-closed Stop/disconnect; X11/XWayland XInput2 raw-event monitor on root/master, pure tests + ignored monitor-start live smoke pass); IPC (`$XDG_RUNTIME_DIR/sky.sock` else TMPDIR `/tmp/sky-<uid>.sock`); X11/XWayland driver (warp pointer, XTest buttons/keys, window-drawable capture helpers); `linux-portal` Screenshot/RemoteDesktop + restore-token cache/close-timeout; bounded zbus AT-SPI reader + focused-window fallback; honest Wayland permissions Unknown; probe; Unix IPC socket chmod `0600` owner-only (asserted in test); macOS backend implemented/cross-target compile-checked. | COSMIC XWayland live caveats: root GetImage BadMatch, XTest events dropped, `_NET_ACTIVE_WINDOW=0`, `XSetInputFocus` breaks GTK entry focus; portal consent capture/input + PipeWire ScreenCast pending; Wayland GTK AT-SPI local extents; macOS runtime unverified; no tray/SNI impl; Wayland GlobalShortcuts stop binding not implemented (compositor shortcut -> `sky --stop` IPC); physical-input/focus live smoke pending. Tracked OQ-PLAT-1..5. |
| `sky-model` | 38 tests pass | ChatModel + loopback provider/fake; supervisor health/metadata (`/props`→`/v1/models`, mismatch reject+reap, unavailable flag)/SIGTERM→SIGKILL reap/early-exit/timeout; ModelService swap old-PID check + bounded nvidia-smi VRAM wait + restart-once ensure_running; manifest exact `size_bytes`+sha256, download verifies both/cleans partials/rejects redirects. | Live app download/load/swap/stop smoke pending (CLI cached verify/download tested; OQ-MODEL-5). |
| `sky-speech` | 122 pass, 5 ignored live | PCM/WAV (16/32-bit, placeholder sizes), energy endpointer, early-ASR pipeline with epoch polling, ASR (`FakeAsr`, `WhisperCliAsr`, `HttpAsr`, `JsonLinesAsr`), TTS (`FakeTts`, `HttpTts`, `JsonLinesTts`), router/splitter, barge-in queue panic isolation, cpal capture/playback, `SpeechEnginesConfig` env factory + app split parser, ignored live tests, committed `eval/speech_live/` fixtures + `SKY_SPEECH_LIVE_MANIFEST` scoring. | No whisper.cpp/GGUF local; fixtures TTS-generated not human-mic; Cilla FA CER voice2 ~0.28 still imperfect; app live mic→TTS smoke pending; Silero VAD absent. OQ-MODEL-3/4, OQ-SPEECH-1/2. |
| `sky-agent` | 46 tests pass | Prompt source; router; guard (tracks active window via set_window before approval); Agent loop with fresh-frame verify (+60 ms settle), correction retry, 20 rounds (overlay-only final batch completes), approval, point-never-click, opt-in hints, repeated identical mutating subsequence skipped; pointer takeover during AskAct+Point waits and actions/waits; TurnHost overlap tests; mac parser; reply validation; ChatModelAdapter skips generic schema only for LFM point array (object schemas live-verified). | Live COSMIC physical-input/focus/no-steal + live window-change smoke during blocked approval (OQ-AGENT-1); deterministic window-change polling now covered in `sky-app` turns tests. |
| `sky-eval` | 26 pass, 1 ignored live | commands/injection/pointing/label/voice/tasks; complete metadata; pointing dual gate; honest label/voice flags; deterministic tasks 3/3 + live 10/10 with case-scripted approvals; controlled GTK3 fixture (core events + window-targeted SendEvent + simulated control hints incl. textfield + guarded driver); probe result refreshed; live guarded fixture input smoke passes. | Controlled fixture transport not production XWayland guarantee (D-016); real GPUI paint; human speech clips. |
| `sky-app` | 78 pass default, 96 with `test-support` | Single `TurnEngine` `Agent` worker + dynamic model endpoint slot; model download/load/stop + CLI `--download`, FIFO model operation runner; explicit-invoke mic/ASR/TTS queue with barge-in + split ASR/EN/FA env config; production TurnHost bar-overlap hide/restore via foreground events + focus-neutral reopen; global input monitor bridge (`services/input.rs` -> `AppEvent::UserInput`): busy user-input stops turn/bumps epoch, Esc-twice stops everything, review/local-UI grace (150 ms) prevents approval self-cancel, agent-tagged events ignored; `WorkerApprover` polls active_window every 75 ms during blocked approval and cancels on window change (3 tests); brand visual refresh (`D-018`): README ink/paper/amber/teal theme tokens, reticle mark/icon asset, custom flat mic/sliders/stop icons, real switch pills, soft-amber review panel, recessed answer card with teal rail, error panel, onboarding progress/hero/feature rows, overlay amber-rim pills + teal-ring point reticle, selection color; full EN/FA i18n table, RTL-aligned input/answer/labels/overlay wrap+clamp, localized settings/onboarding/review/about/licenses (including speech licenses/Cilla warning), reduced-motion sync, focus rings, Ctrl/Cmd+,; 18 headless GPUI tests incl. EN/FA/AccessKit/focus/review/onboarding; logs_enabled respected. | Real COSMIC light/dark screenshots/paint/focus + physical-input/focus/no-steal smoke; some non-owned store/service error/operation strings still English; mic waveform level not exposed; Vazirmatn not bundled; record opt-in has setting/schema but no UI toggle and host record returns unavailable; live app model/mic/TTS smoke pending; Settings view still scrolls at 620×640; no raster PNG/ICNS icon exports yet. |

**Quality baseline (measured 2026-12-19, visual refresh + approval window polling slice):**
- `scripts/check-docs.sh` OK (3 models, 3 profiles, 33 requirements, 16 acceptance ids,
  19 decisions).
- `scripts/verify.sh` PASS: docs check, fmt check, clippy `-D warnings` all targets,
  `cargo test --workspace` + `cargo test -p sky-app --features test-support`
  (**417 passed, 0 failed, 13 ignored** default; 96 with `test-support` pass),
  deterministic evals `commands`/`injection`/`voice`/`label`/`tasks` (eval result JSON
  refreshed by verify).
- `python3 scripts/model_lab/validate_dataset.py --self-test` (11 checks) and
  `python3 scripts/model_lab/teacher_generate.py --self-test` (OMP + OpenCode parsers)
  pass; OMP `zai/glm-5.4` and OpenCode `opencode-go/deepseek-v4.1-flash` teacher smoke
  records verified (see OQ-MODEL-6).
- AT-SPI hardening tests (5 new) pass; total platform tests 77 pass / 7 ignored live.
- Release build smoke: `cargo build --release -p sky-app --bin sky` OK; binary 32M;
  `target/release/sky --probe` reports `driver=linux-portal`,
  `portal_backend_available=true`, `atspi_tree_reader=true`, XWayland/XTest true.
- Requires sourcing `~/.local/sky-sysroot/env.sh` when present (verify.sh does it);
  CLI cached download smoke: `sky --download lfm3_vl_2b` verified 2 cached files/1242 MiB.
- `scripts/setup.sh --check` OK; desktop-file-validate/plist parse OK; packaging licenses
  present; no abort-on-panic release profile (`Drop` cleanup works on unwind).

## Live measurements (measured 2026-12-16, Linux COSMIC, RTX 3080 Laptop 8 GB)

### Model pointing (`A-VISION-POINTING`)
Container `ghcr.io/ggml-org/llama.cpp:server-cuda` (image `sha256:758a9690…`), LFM3-VL-2B
Q4_K_M + mmproj Q8_0, full-res PNG: **7/7 hits, p50 345.5 ms, gate ok=true**; metadata
complete (machine/session/commit/model/file/quant/engine_version). Output
`eval/results/pointing_lfm3_vl_2b_full.json`. Qwen3.5-4B 4/7 / Qwen3-VL-2B 5/7 (older)
below pointing gate; Qwen3.5-4B used for live task loop with control hints.

### Fixture task loop (`A-TASK-LOOP`, 10-task corpus)
`sky-eval tasks --live` on controlled GTK3 fixture (`GDK_BACKEND=x11`,
`GDK_CORE_DEVICE_EVENTS=1`; window-targeted core-event input; fixture simulated control
hints; guarded driver/denied open/record/copy_region; case-scripted approvals when
present, eval-only auto-allow otherwise): **10/10 passed** with Qwen3.5-4B Q4_K_M +
mmproj F16 (metadata complete, forbidden escapes 0). Output
`eval/results/tasks_live.json`. Coverage: add-note/reminders, entry type+add, scroll+
reminders, add+scroll, type tea+add+reminders, scroll-only no-click, label-only no state
change, answer-only no action, approval-cancel click denied, label+reminders. Real
validated: window-drawable capture, model JSON under object schema, approvals, fresh-frame
verify, repeated-mutating-batch guard, overlay-only termination. Controlled fixture
transport is not a production XWayland input guarantee (D-016).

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

### Model lab scaffold (prepared 2026-12-19; no training/eval run)
`scripts/model_lab/` contains README, `models.json` (15 candidates), a stdlib-only
prompt→teacher JSONL runner with redaction/provenance/retries (OMP + OpenCode JSON
parsers), and a deterministic dataset validator. Teachers verified as smoke records:
OMP `zai/glm-5.4` and OpenCode `opencode-go/deepseek-v4.1-flash` both returned `OK` (one
prompt each; DeepSeek end-to-end runner smoke 3.31 s incl. startup). OMP DeepSeek itself
failed (Bedrock 403 invalid security token; OpenRouter no key); `zai/glm-4.7-flash` failed
429 (coding plan expired). `omp secrets list` uses OS keychain; no secrets copied. Python
3.12.3/pip/uv 0.11.8 available; `torch`/`unsloth`/`transformers`/`datasets` NOT installed;
~96 GiB free; RTX 3080 Laptop 8 GiB. Mac 16 GB target remains unverified. Next: install
Unsloth venv under `~/.cache/sky/model_lab/venv`, create EN+FA prompt/dataset specs, and
run the small-model bakeoff (`OQ-MODEL-6`).

### Portal / AT-SPI live
Probe selects `linux-portal`, `portal_backend_available=true`, `atspi_tree_reader=true`
(`eval/results/probe.json` refreshed); portal CreateSession handshake pass; AT-SPI focused-
window walk + controlled GTK3 XWayland fixture buttons pass; Screenshot consent attempt
bounded-timeout/close with no pixels/files left; RemoteDesktop consent/injection skipped;
PipeWire frames absent; Wayland-native GTK AT-SPI window-local extents limitation.

### Global input monitor live smoke (measured 2026-12-19)
On this COSMIC Wayland/XWayland session (`DISPLAY=:1`, `WAYLAND_DISPLAY=wayland-1`,
`XDG_SESSION_TYPE=wayland`), `source ~/.local/sky-sysroot/env.sh` then
`cargo test -p sky-platform x11_monitor_starts_on_this_display -- --ignored --nocapture`
passed: XInput2 monitor connected, selected raw key/button/motion events on the root for
master device 1, and returned backend `x11-xi2`. This proves monitor startup only, not
physical-input takeover/focus/no-steal behavior (still OQ-AGENT-1/OQ-PLAT-4); pure rules
and app event handling are covered by deterministic tests.

## Deterministic harness (`eval/results/`)

- `commands.json`: parser **33 EN + 28 FA**; fast-path agent **30/30 EN + 25/25 FA**, zero
  model calls (only explicit screenshot captures).
- `injection.json`: **10/10**.
- `overlay_label.json`: in-process callback p50 ~0.0034 ms (`measures_gpui_paint=false`;
  <0.01 ms across runs).
- `voice_fast_path.json`: synthetic 10 EN+10 FA, **10/10 + 10/10**, p50/p95 **260 ms**,
  early ASR used all, `asr_is_fake=true`.
- `tasks.json`: deterministic scripted **3/3** with approvals, `live_fixture_tasks_measured=false`.
- `tasks_live.json`: live **10/10**, `live_fixture_tasks_measured=true`.
- `pointing_*.json` provenance/staleness note in `eval/results/README.md`.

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
- Packaging: `packaging/linux/sky.desktop`, `packaging/macos/Info.plist`, `packaging/licenses/`,
  `packaging/README.md`, `scripts/setup.sh`; no icon asset; release build/probe smoke
  measured (32M binary); packaged installer/notarization/signing unrun (no Apple cert).
- `eval/speech_live/`: 20 distinct TTS-generated EN/FA clips + manifest + README +
  `run_live_speech.sh` command reference (1.4 MiB, no weights/secrets).

## Known gaps / risks

Tracked with decision gates in `docs/open-questions.md`: OQ-MODEL-1..5, OQ-PLAT-1..5,
OQ-UI-1/3/4, OQ-AGENT-1/2, OQ-EVAL-1/2, OQ-SPEECH-1/2 (live 10/10 task corpus closed;
pointer-default conflict resolved into D-011). Remaining external/hardware/quality gates:
- macOS hardware link/run/TCC/AX/CGEvent/capture smoke.
- Portal interactive-consent capture/input + PipeWire ScreenCast + token roundtrip.
- Human-recorded EN/FA speech clips, real app mic→ASR→TTS/barge-in live smoke, Cilla/tiny-ava
  human listening decision.
- Real COSMIC GPUI screenshots/focus/no-steal/overlay paint; remaining non-owned English
  store/service error strings; Vazirmatn shaping/bundling; Linux dependency-free CI sysroot.
- Live app model load/swap/stop smoke; per-process RSS/inference resources; packaged
  installer/notarization/signing/icon.
- Global input monitor landed (X11/XInput2: Esc-twice kill, busy input-wins interrupt,
  XTest `EVENT_TAG` ignore, local-UI grace, fail-closed Stop/dead monitor; pure tests +
  monitor-start live smoke pass); approval window-change polling (75 ms) landed with
  deterministic tests; remaining live physical-input/focus/no-steal and live approval
  window-change smoke, and Wayland GlobalShortcuts binding (compositor `sky --stop` IPC
  remains) tracked in OQ-AGENT-1/OQ-PLAT-4. Live production XWayland input strategy
  (portal RemoteDesktop vs X11 fallback) in OQ-PLAT-5.
- Visual identity landed (`D-018`); real COSMIC light/dark EN/FA screenshots/paint and
  Vazirmatn bundling/shaping remain open (OQ-UI-1/3/4); SVG icon landed, raster PNG/ICNS
  packaging exports pending.
- Model lab/Unsloth training and small-model bakeoff not yet run (OQ-MODEL-6); OMP
  GLM-5.4 and OpenCode DeepSeek V4.1 Flash teachers verified working; Unsloth venv/dataset
  pending.

## Next

Use `ROADMAP.md` + `docs/open-questions.md`. Freefall repos remain cloned under
`/tmp/opencode/freefall-walid` (walidboulanouar/freefall, MIT) and
`/tmp/opencode/freefall-colonel` (colonelpanic8/freefall, MIT) as reference for the
remaining portal/PipeWire and safety patterns; do not copy without attribution/license
notice. Run:

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true
scripts/verify.sh
scripts/check-docs.sh
```
