# Roadmap — vertical slices

Work top-down. One slice = a small shippable vertical path leaving the workspace healthier;
do not start a slice whose predecessor's verify command fails unless the failure is recorded
in `STATE.md` as an explicit blocker. Every slice names contract IDs (`R-*`) and acceptance
IDs (`A-*`); thresholds/clocks live only in `docs/acceptance.md`.

## Current status (2026-12-16)

Waves 1–3 landed; **current truth is `STATE.md`**. Summary: `S0` complete; `S1` production
Agent path + GPUI timing hooks + headless tests landed (real COSMIC paint screenshot smoke
pending); `S2` manifest/supervisor/app download-load-stop/CLI + live pointing 7/7 landed
(live app load/swap/stop smoke pending); `S3` speech adapters/factory/live bakeoff/
`eval/speech_live`/app wiring landed (human-mic clips + app mic/TTS/barge-in live smoke
pending); `S4` Linux portal/AT-SPI/restore token + macOS backend implemented/compile-
checked (consent capture/input, PipeWire, macOS runtime pending); `S5` pointer takeover,
TurnHost overlap, Freefall-derived X11/XInput2 global input monitor (Esc-twice kill,
busy input-wins interrupt, XTest tagging, local-UI grace, fail-closed disconnect; live
monitor-start smoke pass), safety tests, and live 10/10 fixture corpus landed (physical
input/focus smoke + Wayland GlobalShortcuts pending); `S6` EN/FA/RTL UI + 18 GPUI
headless tests + brand visual refresh landed (real screenshots/shaping/paint +
non-owned English error strings + Vazirmatn pending); `S7` packaging/licenses/setup
helper + 10-task/speech-live fixtures + SVG icon landed (release packaged smoke, human
speech/ASR quality, final independent audits pending); `S8` model lab scaffold
(`scripts/model_lab/`, GLM + DeepSeek teachers verified) landed (Unsloth env, dataset,
small-model bakeoff/training, Mac verification pending); AT-SPI privacy/walk hardening
(numeric role fallback, secure/password + hidden-subtree pruning) landed.

## Already landed foundation (do not rewrite from scratch)

Verified deterministic pieces in `STATE.md`: `sky-core` action/parser/session/settings
(closed schema aligned with validator, Sensitive default), `sky-platform` geometry/fakes/
X11 driver/IPC/control-map logic + portal (Screenshot+RemoteDesktop) + AT-SPI tree reader,
`sky-model` provider/supervisor/download/fakes (metadata/VRAM/restart/checksum hardening),
`sky-speech` PCM/endpointer/early-ASR pipeline/TTS queue/fakes + engine config factory,
`sky-agent` router/prompt/guard/loop (point/action takeover monitoring), `sky-eval`
commands/injection/pointing/label/voice/tasks harnesses with metadata+gates, `sky-app`
production `TurnEngine`/single `Agent` path + GPUI shell/overlay timing hooks. Remaining
gaps are tracked in `docs/open-questions.md`, `STATE.md`, and the slice notes below.

---

## S0 — Baseline, strict docs, workspace hygiene

**Covers:** `R-CORE-1/5/6`, `D-009`, `A-QUALITY`.
**Build:**
- Rewritten doc set in this repo (`GOAL/AGENTS/README/ROADMAP/STATE`, contracts,
  acceptance, open questions, testing, setup, UX, decisions, reference archive).
- `scripts/check-docs.sh` validates links, strict `models.toml`, banned stale terms/IDs.
- `scripts/verify.sh` runs docs check, fmt, clippy `-D warnings`, workspace tests,
  `sky-app` test-support tests, deterministic evals (`commands`, `injection`, `voice`,
  `label`, `tasks`).
- Resolve unused-dependency warnings; fix `models.toml` profiles/hashes and any test
  expectations changed by strict manifest (single model per profile; experimental
  profiles removed; candidate catalog entries labelled and linked to OQs).
- Align `PointerMode` default and schema/validator mismatches enough to document or fix
  (landed in Wave 1; live-model reliability tracking remains in `OQ-EVAL-2`).

**Verify:**
```bash
scripts/check-docs.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
scripts/verify.sh
```
**Done when:** all commands pass; `STATE.md` records exact results/remaining blockers;
no stale references to removed planning/ADR files remain.

---

## S1 — One production app path + typed fast path/overlay

**Covers:** `R-AGENT-7`, `R-AGENT-2/3`, `R-CORE-2/3`, `docs/ux.md` bar/overlay,
`A-FAST-CMD`, `A-OVERLAY-SUBMIT`, `A-OVERLAY-PAINT`, `A-GPUI-QA`. **Status:** production
Agent path, timing hooks, headless tests landed; live COSMIC overlay paint measurement
pending.
**Build:**
- `sky-app` constructs `sky_agent::Agent` with adapters (`ChatModelAdapter`/
  `LocalChatModel`, `PlatformDriver`, `Approver`, `OverlaySink`, `TurnHost`) and sends
  every typed/voice/IPC turn through it. Delete/stop using the parallel
  `LocalModelHttpBackend` raw-prompt path and duplicated app-side turn/guard logic.
- `label Hello` fast path reaches real GPUI overlay through the production path with zero
  model/screenshot; stop/Esc/review state transitions work through the same path.
- Replace model/mic UI actions that are stubs with honest disabled/error states until
  S2/S3 (no fake success).
- Add `#[gpui::test]` headless tests where buildable + overlay paint timing instrumentation.

**Verify:**
```bash
cargo test -p sky-agent -p sky-app
cargo run -q -p sky-eval -- commands
cargo run -q -p sky-eval -- label --iterations 20
cargo run -p sky -- --probe
# manual on COSMIC: sky --toggle; type `label Hello`; verify mark, Esc/Stop/hide
```
**Done when:** production path uses `Agent` only; fast path/overlay tests pass; real GPUI
paint latency recorded for `A-OVERLAY-PAINT`; `STATE.md` updated.

---

## S2 — Model manifest/service & app download/load integration

**Covers:** `R-MODEL-1/2/3/4`, `A-VISION-POINTING`, `A-RESOURCES`, `OQ-MODEL-5`,
`OQ-EVAL-1` pointing metadata.
**Build:**
- Strict `models.toml` parsing/tests: profiles resolve one concrete `model`, speech IDs
  known; every active file has exact size+sha256. Add tests for checksum mismatch abort,
  missing file errors, unknown profile/model rejection.
- Wire app `download()` to `sky_model::download_file`/manifest verification and
  `load_profile()`/stop to `ModelService`/`LlamaServer`; add CLI `--download <model>`.
- Harden supervisor: `/props`/model metadata check, wait-for-VRAM-free before swap
  (poll/metric), crash monitor/restart policy, graceful stop then kill fallback, log path.
- Pointing eval captures required metadata (machine/model/file/quant/flags/prompt/commit)
  and checks both hit-rate and p50 latency gates. **Status:** implemented; live LFM3
  rerun/record done (7/7, p50 345.5 ms, gate ok). App download/load/stop + CLI `--download`
  wired; live app load/swap/stop smoke remains.

**Verify:**
```bash
cargo test -p sky-core -p sky-model -p sky-app
# with local model server:
cargo run -q -p sky-eval -- pointing --server-url http://127.0.0.1:PORT/v1 --model lfm3-vl-2b
# app smoke: download/load/status/stop profile, confirm no orphan PIDs and VRAM freed
```
**Done when:** tests cover manifest/hashes/lifecycle; app download/load/stop works; live
pointing meets `A-VISION-POINTING` on LFM3; `OQ-MODEL-5` closed or narrowed with evidence.

---

## S3 — Speech end-to-end + live engines + defaults

**Covers:** `R-SPEECH-1..6`, `R-AGENT-7`, `A-VOICE-FAST`, `A-ASR-LIVE`, `A-BARGE-IN`,
`A-SPEECH-LIVE`, `OQ-MODEL-3/4`, `OQ-SPEECH-1/2`.
**Build:**
- Wire app PTT/mic + `SpeechPipeline` + `TtsRouter`/`SpeechQueue` through production
  `Agent`; Stop/barge-in stops capture/model/playback; honest errors when engines missing.
- Implement/configure real engine adapters for chosen defaults (Whisper ASR, Kokoro EN,
  Cilla FA sidecar; preserve loopback/supervision policy); record machine-specific setup.
- Run EN/FA live clip bake-off (same 10+10 clips) including latency/accuracy/VRAM; close
  OQ-MODEL-3/4 with measured choice; run live mic/TTS/barge-in smoke.
- Keep synthetic `sky-eval voice` gate green for pipeline structure. **Status:** engine
  factory/adapters + `eval/speech_live` fixtures + live bakeoff + app mic/ASR/TTS/TTS-queue
  wiring landed; human-mic clips, live app mic→TTS/barge-in smoke, and TTS quality decision
  remain.

**Verify:**
```bash
cargo test -p sky-speech -p sky-app -p sky-agent
cargo run -q -p sky-eval -- voice
# live (SKY_LIVE=1 / #[ignore]): real clips, mic capture, TTS playback, barge-in, orphan check
```
**Done when:** `A-ASR-LIVE`/`A-SPEECH-LIVE`/`A-BARGE-IN` measured and recorded or exact
blocker updated in STATE; app voice path wired to Agent with no stubs.

---

## S4 — Platform completion (COSMIC portals/AT-SPI, active window, macOS)

**Covers:** `R-PLAT-2/3/4/6/7`, `A-TAKEOVER` platform prerequisites, `OQ-PLAT-1..5`,
`OQ-MODEL-2` Mac build prerequisites.
**Build:**
- Linux COSMIC Wayland: implement ScreenCast + RemoteDesktop capture/input via portals
  behind `PlatformDriver` (session consent, restore token, PipeWire frames, pointer/key
  injection) with X11/XWayland fallback selection documented/tested.
- AT-SPI control-map tree reader in Rust with role filter, bounds normalization, redaction;
  probe real apps, opt-in hints end-to-end.
- Active-window detection on COSMIC/Wayland fallback; overlay click-through/layer-shell
  check; hotkey/tray decision (compositor shortcut IPC + documented tray defer or SNI).
- macOS: implement ScreenCaptureKit capture, CGEvent input, AXUIElement control map, TCC
  permission checks; compile + smoke on Mac hardware. **Status:** Linux portals/AT-SPI/
  restore token + macOS backend implemented and Apple-target compile-checked; live consent
  capture/input, PipeWire ScreenCast, and Mac hardware runtime smoke remain.

**Verify:**
```bash
cargo test -p sky-platform
cargo run -p sky-platform --example sky-probe > /tmp/sky-probe.json
# live smoke matrix on COSMIC/XWayland and X11: label/screenshot/type/scroll/point/click
# live on Mac: capture/input/control map/permissions smoke
```
**Done when:** implemented backend(s) and limitations match `docs/contracts/platform.md`
matrix + `A-TAKEOVER` platform bits; probe/STATE updated honestly; macOS claims only if
measured on Mac.

---

## S5 — Agent safety/loop completeness + live fixture tasks

**Covers:** `R-AGENT-2..6`, `R-CORE-1/4/5`, `A-TASK-LOOP`, `A-SAFETY-INJECTION`,
`A-CANCEL`, `A-APPROVAL`, `A-TAKEOVER`, `OQ-AGENT-1`, `OQ-EVAL-2`.
**Build:**
- Tighten JSON schema/validator alignment and answer-only/tool behavior (`OQ-EVAL-2`);
  keep LFM schema-skip exception documented/tested.
- Extend takeover monitoring to actions/Point and key/focus where platform allows; wire
  `TurnHost` bar-overlap hide/restore/focus in app; test cancellation races. **Landing
  2026-12-19:** `sky-platform::input_monitor` (Freefall MIT attribution) + app foreground
  wiring: X11/XInput2 raw monitor, `KillSwitch`/`InputArbiter`, XTest `EVENT_TAG` ignore,
  Esc-twice kill, busy user-input interrupt, local-UI grace, fail-closed monitor death;
  pure tests + ignored live monitor-start smoke on COSMIC XWayland pass. Physical-input/
  focus live smoke and Wayland GlobalShortcuts binding remain open.
- Ensure fast-path trust/approval lists match `R-CORE-5`; review sheet uses Rust guard.
- Build controlled fixture app window + scripted multi-step tasks; run with local VLM;
  injection/cancellation/approval tests green. **Status:** GTK3 fixture app, simulated
  control hints, guarded runner, 10-task live corpus, deterministic 3/3 and live **10/10**
  with Qwen3.5-4B landed; duplicate reverse-batch/overlay-only termination and bar-overlap
  TurnHost landed; key/focus takeover + live COSMIC focus/no-steal smoke remain.

**Verify:**
```bash
cargo test -p sky-core -p sky-agent -p sky-app
cargo run -q -p sky-eval -- injection
scripts/verify.sh
# live fixture tasks with local VLM on controlled desktop
```
**Done when:** `A-TASK-LOOP` 10/10 live + all deterministic safety/cancel/approval/takeover
tests pass; `STATE.md` records numbers/gaps.

---

## S6 — UX completion, i18n/RTL, GPUI tests, onboarding/settings

**Covers:** `docs/ux.md`, `R-AGENT-7` adapters, `A-GPUI-QA`, `OQ-UI-1/3/4`.
**Build:**
- Complete bar states/listening/waveform/thinking/answer/review/error/paused; overlay
  marks/expiry/clamping/click-through; settings rows (profile/download/load/status,
  speech language/status, permissions, pointer sensitivity, hints toggle default off,
  privacy, logs, appearance, reduced motion, licenses); onboarding skippable offline.
- Localize EN+FA strings and RTL-aware text/input/labels; Persian font fallback; verify
  shaping on COSMIC/macOS.
- Add GPUI headless tests for state transitions, focus/escape, review approve/cancel,
  overlay marks, settings/profile save, onboarding; accessibility roles/labels; keyboard
  only; screenshots light/dark EN/FA; reduced motion.
- Fix focus policy per `docs/ux.md`; bar overlap without focus steal; window position
  persistence. **Status:** EN/FA/RTL UI + 18 headless GPUI tests + focus rings/AccessKit +
  reduced-motion sync + bar-overlap TurnHost landed; brand visual refresh (`D-018`:
  README ink/paper/amber/teal tokens, reticle mark + SVG icon, custom flat icons, toggle
  pills, review/answer/error cards, onboarding/overlay polish) landed 2026-12-19; real
  COSMIC screenshots/shaping/paint, remaining store/service English errors, and Vazirmatn
  decision remain.

**Verify:**
```bash
cargo test -p sky-app --features test-support
cargo test --workspace
# manual visual QA checklist in docs/ux.md on COSMIC (+ Mac when available)
```
**Done when:** `A-GPUI-QA` checklist/tests/screenshots pass; no hard-coded untranslated
user-facing UI strings; `OQ-UI-*` closed or narrowed with evidence.

---

## S7 — Eval corpus, packaging, docs sync

**Covers:** `A-*` full suite, `R-MODEL-1` licensing/packaging, docs hygiene.
**Build:**
- Expand eval corpus: 7 fixture + own 20 screenshots/controls, 20 EN/20 FA commands,
  10 EN/10 FA real clips, 10 multi-step tasks, injection/takeover fixtures; full metadata
  + gates in `sky-eval`; record p50/p95 memory/binary/startup numbers.
- Optimization pass only with measured wins (from reference evidence): quant/profile
  choice, KV/image-token settings, prompt cache, screenshot hash skip/region crop, thread
  tuning, idle unload; update `models.toml`/`STATE.md` with measurements.
- Packaging: app bundle + model manager/one setup helper; Linux desktop entry; macOS .app
  Info.plist usage strings/signing notes; sidecar discovery/bundling; license/NOTICE
  screen (Cilla CC-BY-NC, LFM license, Apache/MIT). **Status:** desktop/Info.plist,
  `packaging/licenses/`, `packaging/README.md`, `scripts/setup.sh` validated; release
  packaged build/probe smoke and icon asset remain.
- Docs sync: update contracts/decisions/open questions/STATE/ROADMAP; delete stale notes;
  ensure every `R-*`/`A-*` gate has evidence or an open-question entry.

**Verify:**
```bash
scripts/verify.sh
scripts/check-docs.sh
# packaged build smoke on fresh-ish config; full eval benchmark run recorded in STATE
```
**Done when:** fresh checkout + one setup command reaches working local demo on Linux;
all v1 gates met or documented with reasons; no warnings/orphans; docs match code.

---

## S8 — Model lab & sub-second small-model optimization

**Covers:** `OQ-MODEL-1/2/3/6`, `A-VISION-POINTING`, `A-TASK-LOOP`, `A-SPEECH-LIVE`, future
sub-second decision/action acceptance gates (add to `docs/acceptance.md` before claiming).
**Build:**
- Install Unsloth/torch venv under `~/.cache/sky/model_lab/venv`; keep weights/datasets out
  of git. Prepare EN+FA prompt/dataset specs and generate/validate teacher data with
  configured GLM/DeepSeek providers (OMP `zai/glm-5.4` verified; OMP DeepSeek unavailable).
- Benchmark candidate small VLMs/decision models/ASR on Linux RTX 3080 8GB (and Mac 16GB
  when hardware available): pointing, routing/risk/done/stale, multi-step tasks, schema
  validity, latency p50/p95, VRAM/RSS, licenses.
- QLoRA/fine-tune best permissive 2–4B VLM / decision model via Unsloth; export GGUF, pin
  exact manifest hash/size only after gates pass; update profiles/docs.
**Status (2026-12-19):** `scripts/model_lab/` scaffold, candidate inventory, redacting
teacher runner, validator self-tests, and GLM teacher smoke landed; training/evaluation
pending.
**Verify:**
```bash
python3 scripts/model_lab/validate_dataset.py --self-test
python3 scripts/model_lab/teacher_generate.py --self-test
# model bakeoff + Unsloth training/eval commands documented in scripts/model_lab/README.md
```
**Done when:** a measured small-model profile beats current baseline on Linux/Mac gates
(or remaining gaps documented in `STATE.md`), weights hashed in `models.toml`, and no
regressions in local-first/privacy/licensing rules.

---

## Backlog (post-v1, requires new decision entry)

Optional cloud providers behind `ChatModel` (opt-in); multi-monitor/DPI/HDR; macOS tray/
launch-at-login polish; Windows backend; streaming omni model experiments; split VLM+text
planner profile (requires two-model supervisor contract); day/task SQLite integration;
fine-tuning/LoRA grounding; speculative decoding only if measured win.
