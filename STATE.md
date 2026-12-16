# STATE — observed reality

> Short, factual snapshot. Update at the end of every slice. Measured numbers are
> **measured** (date/machine/command); everything else is **claim**/unverified. Work order
> is in `ROADMAP.md`; unresolved items in `docs/open-questions.md`.

Last updated: **2026-12-16** (Wave 1 complete: S1 production app path, S2 model
supervisor/manifest, S4 Linux portal/AT-SPI, schema/agent/speech/eval hardening).

## Phase

Wave 1 integrated and green. Next: **Wave 2** — app model download/load/stop + CLI
`--download` wiring, app speech/mic/TTS path, macOS backend code, live speech bakeoff
prep, fixture-task eval scaffolding/live checks, platform live consent/PipeWire follow-up.

## Crate status (verified 2026-12-16 unless noted)

| Crate | Evidence | What works | Known gaps |
|---|---|---|---|
| `sky-core` | 30 tests pass | 14-action schema/validator/allowlist/chords with closed per-action JSON schema matching validator; canonical reply shapes (answer and/or steps/bare array; unknown fields rejected); EN+FA parser with 15 s one-shot `"a little more"` and platform-aware parser (`mac`); session epoch; strict `models.toml` parsing (single concrete profile ids, `size_bytes` + sha256); settings JSON; pointer default Sensitive 6/5. | Region-sum/chord checks remain Rust-validator-only; config file/env I/O is documented exception (`D-009`); live LFM reliability tracked `OQ-EVAL-2`. |
| `sky-platform` | 62 pass, 3 ignored live; fmt/clippy clean | Geometry 0..1000 mapping incl. y-flip; `PlatformDriver` + `FakeDriver`; control map redaction/hints/local label match; takeover watchers; Unix socket IPC; X11/XWayland driver (`x11rb` capture/RandR/XTEST, xdotool typing); `linux-portal` (`zbus`/tokio) Screenshot capture + RemoteDesktop session/input with request-close/timeout lifecycle and X11 fallback, selected on Wayland when usable with `SKY_PLATFORM_BACKEND=portal|x11`; bounded AT-SPI tree reader via zbus wired into `control_map()` + focused-window active-window fallback; probe reports backend/AT-SPI status; macOS skeleton. | No PipeWire ScreenCast frame stream (capture via Screenshot portal); live consent capture/input injection smoke pending; restore tokens in-memory only; AT-SPI toolkit coverage/multi-monitor primary geometry mismatch; no hotkey/tray impl; macOS returns `Unavailable`. Live tests: portal `CreateSession` handshake + AT-SPI focused-window walk passed. Tracked OQ-PLAT-1..5. |
| `sky-model` | 38 tests pass | `ChatModel` + loopback OpenAI-compatible client (streaming/non-stream/vision/schema/cancel/think filter) + fake; `LlamaServer` supervisor: health, `/props`→`/v1/models` metadata verification (mismatch rejects/reaps; unavailable flagged), SIGTERM→SIGKILL cleanup/reap, early-exit/timeout; `ModelService` one-active swap verifies old PID gone + bounded Linux `nvidia-smi` VRAM-release wait, `check_running` + restart-once `ensure_running`; strict manifest requires exact `size_bytes`+sha256, download verifies both, rejects redirects/credentials, cleans partials. | App download/load/stop + CLI `--download` wiring and live smoke still open (`OQ-MODEL-5`). |
| `sky-speech` | 113 pass, 4 ignored live | 16 kHz/20 ms PCM/WAV (16-bit + float32/placeholder sizes)/resample; energy VAD + endpointer (4/14/6/13/1500); `SpeechPipeline` early-ASR/cancel/await with epoch polling; ASR engines/fakes (`WhisperCliAsr`, `HttpAsr`, `FakeAsr`); TTS engines/fakes (`HttpTts` OpenAI fields, `JsonLinesTts` inline/path/out_dir/`ok:false`, `FakeTts`); script `TtsRouter`/sentence splitter; barge-in `SpeechQueue` with panic isolation; `CpalCapture`/`CpalPlayback`; `SpeechEnginesConfig` env factory (`SKY_SPEECH_*`, no hardcoded paths) + 2 ignored live tests. | Live engines not measured: no whisper.cpp/GGUF locally (cached faster-whisper Python), `eval/speech/*.wav` are identical synthetic clips invalid for accuracy bakeoff; Cilla needs token/long timeout; Silero VAD not implemented; app mic/TTS wiring not done. Tracked OQ-MODEL-3/4, OQ-SPEECH-1/2. |
| `sky-agent` | 46 tests pass | Single prompt source (`prompt.rs`, untrusted wrapper/stable prefix/token budgets; answer-only/steps wording aligned); router Fast/Point/AskAct/Chat; one-shot Rust-owned guard (45 s timeout/window change/cancel); `Agent` loop (fresh frame, hash-unchanged note, one correction retry, max 20 rounds, approval for risky actions, pointing marker only, opt-in hints); pointer takeover monitor during AskAct+Point waits and action execution/wait; `TurnHost` overlap hide/restore incl. error tests; `AgentSettings.mac` parser wiring; `ChatModelAdapter` skips generic schema for `lfm*` documented; reply shape/unknown-field/answer-length validation. | Key/focus takeover where platform allows; app `TurnHost` bar-overlap still no-op; live multi-step fixture tasks pending. Tracked OQ-AGENT-1/3. |
| `sky-eval` | 19 tests pass | `commands` (parser/fast-path agent), `injection`, `pointing` (7-fixture + corrected checkbox; metadata overrides; gate checks hits ≥6/7 AND p50 ≤2.5 s + target), `label` (in-process callback, honest `measures_gpui_paint=false`), `voice` (synthetic endpointer/early-ASR/FakeAsr; `asr_is_fake=true`, `measures_live_asr=false`), `tasks` (schema/loader/scorer + 3 deterministic scripted cases); metadata complete non-empty machine/session/commit/prompt fingerprint. | Live pointing rerun with new gate/metadata; real ASR/TTS eval; real GPUI paint; live fixture-app/VLM task run (`OQ-EVAL-1/2`, `OQ-AGENT-3`). |
| `sky-app` | 44 tests pass (52 with `test-support`) | Production `TurnEngine`: one `sky_agent::Agent` on worker thread with `ChatModelAdapter`/`LocalChatModel`, adapters for Approver/OverlaySink/TurnHost, foreground wake; all typed turns (fast + model) route through it; app-side raw HTTP backend/duplicate dispatch removed; review UI forwards decisions to Rust guard; fast path/zero-model tests; epoch/turn-id stale drop; honest offline/disabled model+mic states; GPUI shell modules; CLI/IPC/probe; overlay callback/render/next-frame timing hooks + headless GPUI tests. | Model download/load/stop + CLI `--download` still stubs (explicit unavailable); mic/speech path not wired; `TurnHost` bar-overlap no-op; i18n strings partly hard-coded English; real COSMIC display `A-OVERLAY-PAINT` manual smoke pending; settings profile switch resets Agent one-shot parser state (optional `set_settings` improvement). The binary package is `sky-app` (`cargo run -p sky-app --bin sky`). |

**Quality baseline (measured 2026-12-16 after Wave 1 integration):**
- `scripts/check-docs.sh` OK (3 models, 3 profiles, 33 requirements, 16 acceptance ids, 11 decisions)
- `scripts/verify.sh` PASS: fmt check, clippy `-D warnings` all targets, `cargo test
  --workspace` **352 passed, 0 failed, 7 ignored**, deterministic evals
  `commands`/`injection`/`voice`/`label`/`tasks`.
- Requires sourcing `~/.local/sky-sysroot/env.sh` (verify.sh does this when present);
  without it the GPUI app link fails on missing `libxkbcommon-x11`.
- Flaky test fix applied: `LlamaServer::start` retries transient `ETXTBSY` spawn races
  (parallel test fork/exec); metadata test accepts path/alias identity.

**Docs/manifest baseline:** docs rewritten into contracts/acceptance/open-questions/
testing/setup/decisions/reference; `models.toml` strict (single concrete model/speech ID
per profile, exact `size_bytes` + sha256 pinned for all active files, experimental entries
removed, split profile removed from active profiles); old planning files and ADR folder
archived out of the normative tree.

## Deterministic harness (`eval/results/`, refreshed Wave 1)

- `commands.json`: parser **33 EN + 28 FA** all expected; fast-path agent **30/30 EN +
  25/25 FA**, zero model calls; only explicit `screenshot` captures.
- `injection.json`: **10/10** labels handled.
- `overlay_label.json`: 20 warm `label Hello` submits → in-process overlay callback p50
  ~0.0035 ms (not GPUI paint; see OQ-UI-4).
- `voice_fast_path.json`: 20 synthetic clips (10 EN + 10 FA) through real endpointer/
  early-ASR pipeline with `FakeAsr` reference transcript + simulated 120 ms ASR: **10/10 EN
  + 10/10 FA**, p50/p95 **260 ms**, early ASR used on all 20, zero model calls/captures;
  `asr_is_fake=true` (not live ASR accuracy).
- `tasks.json`: **3/3** deterministic scripted AgentModel tasks,
  `live_fixture_tasks_measured=false`.
- `probe.json`: after Wave 1 probe selects `driver="linux-portal"`,
  `portal_backend_available=true`, Screenshot v2/RemoteDesktop v2/ScreenCast v5, X11
  fallback connected (`x11_connected=true`, XTEST present), `atspi_tree_reader` active;
  active window resolved via AT-SPI (`Brave Browser`, 7 top-level apps); no GlobalShortcuts
  portal; no pixels/base64.

## Live local-model pointing (measured 2026-12-16, `A-VISION-POINTING`)

Stopped Docker `qwen38-9b-distill` (5.85 GiB) first. Full-resolution PNG input; warm-up
excluded from p50/p95; all attempts counted.
- **LFM3-VL-2B Q4_K_M + mmproj Q8_0** (`~/.cache/sky/models/lfm3_vl_2b/`, 2,507 MiB GPU
  used): **7/7 hits, p50 341 ms, p95 345 ms** (first request 768 ms). Skip generic
  `response_format` for `lfm*`; parse native `[{"point_2d":[x,y]}]`. 640px JPEG run: 6/7,
  p50 599 ms.
- **Qwen3.5-4B Q4_K_M + mmproj F16** (`~/.cache/sky/models/qwen3_5_4b/`, 4,535 MiB GPU
  used, 14 s start): **4/7**, p50 664 ms / p95 747 ms (640px: 1/7). Below gate; not default
  for pointing (OQ-MODEL-1).
- **Qwen3-VL-2B-Instruct Q4_K_M + mmproj F16** (`~/.cache/sky/models/qwen3_vl_2b/`,
  3,525 MiB, 1.4 s): **5/7** (schema) / 4/7 (no schema), p50 480 ms / p95 560 ms. Below
  gate; evaluation fallback only.
- Raw outputs: `eval/results/pointing_*.json` (need rerun with Wave 1 metadata/gate).

## Machine facts & assets (measured 2026-12-16)

- Linux box: Pop!_OS, COSMIC Wayland (`WAYLAND_DISPLAY=wayland-1`, XWayland `DISPLAY=:1`),
  i7-11800H, 31 GiB RAM, RTX 3080 Laptop 8 GB, rustc/cargo 1.100.1.
- GPUI Linux dev packages missing from apt without sudo; local sysroot script
  `crates/sky-app/scripts/setup-linux-deps.sh` writes `~/.local/sky-sysroot/env.sh`.
- Model cache present: `~/.cache/sky/models/{lfm3_vl_2b,qwen3_5_4b,qwen3_vl_2b}/` (byte
  sizes + sha256 pinned in `models.toml`). `qwen38-9b-distill` stopped.
- Speech assets found (read-only): `~/Apps/hinata-voice` has Kokoros binary + Kokoro ONNX/
  voices, Parakeet CLI/server + English model, sample EN wav; Cilla sidecar venv/model at
  `/home/sixpath/Codes/hinata/app/sidecars/tts-cilla` with FA prompts; faster-whisper models
  in `~/.cache/huggingface/hub` (Python sidecar, no whisper.cpp/GGUF). `eval/speech/*.wav`
  are byte-identical synthetic clips (not valid for live ASR accuracy).

## Known gaps / risks

Tracked with decision gates in `docs/open-questions.md`: OQ-MODEL-1..5, OQ-PLAT-1..5,
OQ-UI-1/4 (OQ-UI-2 resolved), OQ-AGENT-1..3, OQ-EVAL-1/2, OQ-SPEECH-1/2. Wave 2 targets:
- S2: wire app model download/load/stop + CLI `--download`; live swap/download smoke.
- S3: app speech/mic/TTS wiring through production path; live bakeoff using discovered
  assets (add real clips; ASR adapter/assets gap).
- S4: macOS backend implementation; portal live consent capture/input smoke + PipeWire/
  restore-token decision.
- S5: app bar-overlap TurnHost + key/focus takeover; live fixture tasks; S6 UX/i18n/GPUI.

## Next

Follow `ROADMAP.md` Wave 2. Run:

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true
scripts/verify.sh
scripts/check-docs.sh
```
