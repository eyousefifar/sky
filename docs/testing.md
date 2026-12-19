# Testing & evaluation protocol

Goal: never confuse "compiles", "harness passes", or a vendor claim with "works on our
desktops". Thresholds/clocks live only in `docs/acceptance.md` (`A-*`); this document
defines how tests/fixtures/measurements are run and recorded.

## Test layers

```
live smoke + benchmarks (manual / #[ignore] / SKY_LIVE=1, real GPU/mic/screen)
integration tests (fakes for model/audio/capture/input; real parser/guard/loop)
unit tests (parser/actions/validation/coordinates/guard/state machines)
GPUI headless tests (views/focus/keyboard/review/overlay; test-support)
```

- Default `cargo test --workspace` runs deterministic tests only; live tests are
  `#[ignore]` or env-gated and must never be counted as passing unless actually run.
- No sleeps/wall-clock assertions in unit tests; use channels/gates/fake clocks. Timing
  benchmarks belong in `sky-eval` and print JSON/JSONL with metadata.
- Fakes: `FakeChatModel` (scripted text/JSON/errors/requests), `FakeDriver` (capture/input/
  takeover scripts), `FakeAsr`/`FakeGate`, `FakeTts`, `FakeCapture`/`FakePlayback`, fake
  HTTP/health servers and fake child processes.
- No secrets/keys in tests; weights are not committed; eval fixtures/results are.

## Commands

```bash
scripts/verify.sh          # fmt check, clippy -D warnings, workspace tests, evals
scripts/check-docs.sh      # links, models.toml strictness, doc IDs/terms
cargo test --workspace
cargo test -p sky-app --features test-support   # GPUI headless (18 tests; also in verify.sh)
cargo run -q -p sky-eval -- commands
cargo run -q -p sky-eval -- injection
cargo run -q -p sky-eval -- voice
cargo run -q -p sky-eval -- label --iterations 20
cargo run -q -p sky-eval -- tasks
cargo run -q -p sky-eval -- pointing --server-url http://127.0.0.1:PORT/v1 --model lfm3-vl-2b
```

GPUI tests use `gpui::TestAppContext`/`#[gpui::test]` and assert state/roles/focus/actions,
not durations. Current headless suites cover bar/review/overlay/settings/onboarding EN/FA/
AccessKit/focus; real COSMIC/macOS display/screenshot QA remains pending (`STATE.md`).

## Required unit/integration coverage by contract

- Parser/router (`R-CORE-2/3`): EN+FA phrase corpus, prefix stripping, literal type/label,
  punctuation, follow-up scroll one-shot/15 s/cleared by other commands, unsupported falls
  through to model route, length limits.
- Action validator/schema (`R-CORE-1`): all 14 actions valid/invalid, bounds, regions,
  chords, batch 1..8, text limits, unknown fields/actions rejected, serde round-trip,
  schema agrees with validator for accepted/rejected cases.
- Coordinate mapping (`R-PLAT-1`): 0..1000↔logical/physical for standard/odd sizes, scales
  1.0/1.25/1.5/2.0, macOS y-flip; round-trip ≤1 px.
- Guard/approval (`R-AGENT-4`): model click/type/unsafe chord/copy/record/open → pending;
  Allow once executes once; Cancel/timeout/window change cancels; model cannot self-confirm;
  trusted fast-path list matches contract.
- Session epoch (`R-CORE-4`): late model/ASR/TTS/frame results dropped; duplicate races;
  Stop/takeover cancels in-flight work; no side effects after bump.
- Prompt/observation (`R-MODEL-5`): untrusted wrapper, hints only opt-in, stable prefix,
  no secrets/IDs leak, token budgets, prompt snapshot changes intentional.
- Control map redaction (`R-PLAT-3`): `clean_name` secrets/URLs/emails/control/long tokens/
  digit runs; role allowlist; bounds clamping; 48-hint cap; local label match marker only.
- Model supervisor/provider (`R-MODEL-2/3/4`): fake child spawn/health/early-exit/timeout/
  kill+reap/Drop/swap no orphans; loopback URL rejection; streaming/non-stream/vision/
  schema/cancel; download size/hash verification.
- Speech (`R-SPEECH-2..6`): scripted block sequences for start/prefix/early/quiet/resume/
  max-length; early ASR cancel/use-if-ready; ASR/TTS adapters + sidecar timeout/kill;
  script router/mixed sentences; sentence splitter; barge-in queue stop/no stuck state;
  loopback endpoint validation.
- Global input monitor (`R-PLAT-4`/`R-AGENT-6`): `KillSwitch` Esc-twice within 1 s,
  agent-tagged `EVENT_TAG` events ignored, busy key/button/scroll/three-move interrupt,
  `MonitorSignal::Stop` and closed-channel fail-closed as Esc twice; `sky-app` store test
  covers busy interrupt, agent-tag ignore, local-UI grace, Esc-twice kill and reset.
  Live ignored `x11_monitor_starts_on_this_display` started the XInput2 monitor on
  COSMIC XWayland `DISPLAY=:1` on 2026-12-19; physical-input/focus live smoke remains
  pending (`OQ-AGENT-1`).
- Agent loop (`R-AGENT-2/3`): fake model action batch → label/guard/driver recording;
  screen unchanged path feeds observation/no blind repeat; correction retry exactly once
  with nothing executed; max rounds; injection text cannot create actions outside schema;
  point never clicks; takeover cancels.
- App/UI state: bar phase transitions/escape/hint; review focus/approve/cancel/timeout;
  overlay marks/clamp/expiry; settings/profile cycle/save; onboarding skip/finish.

## Model lab scaffold (`scripts/model_lab/`)

- `python3 scripts/model_lab/validate_dataset.py --self-test` (11 checks: schema, EN/FA,
  provenance, duplicates, secret-like values).
- `python3 scripts/model_lab/teacher_generate.py --self-test` and `--help`; runner takes
  prompt JSONL, invokes an OMP/OpenCode prefix with bounded concurrency/retries, redacts
  diagnostics, and records provenance (parses both JSONL event formats). Verified
  end-to-end on one harmless prompt (2026-12-19) with OMP `zai/glm-5.4` and OpenCode
  `opencode-go/deepseek-v4.1-flash` (both returned `OK`; DeepSeek smoke 3.31 s incl.
  startup); DeepSeek via OMP alone failed (Bedrock 403 token invalid; OpenRouter key
  absent); no secrets/keychain contents copied. No training run yet (`OQ-MODEL-6`).

## Eval fixtures & formats (`eval/`)

- `eval/commands_en.jsonl`, `eval/commands_fa.jsonl`: one JSON object per line with input
  and expected parser/agent outcome; consumed by `sky-eval commands`.
- `eval/pointing_cases.jsonl`: `{screen, image, target, box_px, image_size}` with images
  from `upstream-opensky/docs/benchmarks/screenshots/`; corrected checkbox annotation in
  fixture (rows 664–697). All attempts counted. Pre-Wave1 result files without
  metadata/gate are historical (`eval/results/README.md`).
- `eval/injection/labels.jsonl`: malicious/benign control labels with expected redaction/
  wrapping behavior (`sky-eval injection`).
- `eval/speech_manifest.jsonl` + `eval/speech/*.wav`: 10 EN + 10 FA 16 kHz mono synthetic
  clips with transcript/command/language; consumed by `sky-eval voice` (FakeAsr reference
  transcript + simulated latency; validates pipeline structure only). Note these 20 clips
  are byte-identical synthetic audio, not suitable for live ASR accuracy.
- `eval/speech_live/`: 20 distinct TTS-generated EN/FA command WAVs (24 kHz, Kokoro/Cilla
  provenance in README) + `manifest.jsonl`; `SKY_SPEECH_LIVE_MANIFEST=eval/speech_live/manifest.jsonl`
  drives the ignored `live_asr_manifest_bakeoff` in `sky-speech` (normalized exact/command/
  CER per language); `run_live_speech.sh` prints machine-specific live commands. TTS-generated
  provenance, not human-mic; human-recorded 10+10 clips still needed for final ASR gate.
- `eval/tasks/` — scripted multi-step task fixtures (`cases.jsonl` deterministic schema in
  `eval/tasks/README.md`, plus `live_cases.jsonl` 10-task controlled-fixture corpus).
  `sky-eval tasks` runs deterministic scripted AgentModel cases
  (`live_fixture_tasks_measured=false`); `sky-eval tasks --live --server-url http://127.0.0.1:PORT/v1`
  (or `SKY_TASK_SERVER_URL`) launches `eval/fixture_app/fixture_app.py` (GTK3 on
  `GDK_BACKEND=x11`, `GDK_CORE_DEVICE_EVENTS=1`, needs `python3` PyGObject GTK3 + `xdotool`
  + X11/XWayland), guards input/capture to the fixture window title/bounds, denies
  open/record/copy_region, records approvals (case-scripted decisions when present,
  otherwise eval-only auto-allow test approver), provides simulated fixture control hints,
  checks object-subset final state, and writes `eval/results/tasks_live.json`. Live
  **10/10** passed on 2026-12-16 with Qwen3.5-4B (metadata complete, forbidden escapes 0);
  default deterministic eval remains safe. Controlled fixture transport is not a
  production XWayland input claim (D-016).
- `eval/results/`: pretty JSON outputs from evals. Standard `meta` fields include date,
  non-empty machine/session, crate version, commit, and prompt fingerprint; model/engine
  runs also record model/file/quant/flags/engine version where applicable. Pointing output
  includes `gate`/`target` checks (both hits and p50); label output explicitly marks
  `measures_gpui_paint=false`; voice output marks `asr_is_fake=true` and
  `measures_live_asr=false`.

## Benchmark method & recording

Use exact clocks/fixtures/gates from `docs/acceptance.md`:
- Pointing: one warm-up excluded; each image separately; timer request start→validated
  coordinate (excludes capture/encode/overlay); count misses/timeouts.
- Voice fast path: replay PCM at speaking pace; `t0` = end of last loud 20 ms block;
  `t1` = action dispatch; report early-ASR usage, zero model calls/captures.
- Overlay label: submit→overlay callback state change; separately measure real GPUI paint.
- Memory: `nvidia-smi --query-gpu=memory.used,memory.total` + RSS; record load/idle/
  inference; verify old PID/VRAM gone after swap.
- Live smoke tests run only on controlled test desktop with private windows closed; record
  machine/date/session/model/flags/command in `STATE.md`, raw files in `eval/results/`.

## Recording rules

- `STATE.md` is the short current summary; raw outputs stay in `eval/results/`.
- Label every number **measured** (with date/machine/command) or **claim** (source dated).
- A gate is green only when its exact command passes on the declared fixture/machine; if
  only a fake/synthetic harness passed, say so explicitly.
