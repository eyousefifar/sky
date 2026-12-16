# Architecture

Normative topology and invariants. Field-level contracts live in `docs/contracts/*`;
measurable gates live in `docs/acceptance.md`; observed implementation status lives in
`STATE.md`.

## System shape

One native Rust + GPUI process (`sky`) hosts the UI and orchestration; supervised local
model and speech engines sit behind traits (in-process adapters or loopback/sidecar
processes). There is no web frontend, no cloud call in the default path, and no background
listening/screen capture.

```mermaid
flowchart TB
    subgraph UI["sky-app — GPUI 0.3 (bar, overlay, review, settings, onboarding)"]
        STORE["AppStore: view state + intent forwarding"]
        ADAPTERS["adapters: AgentModel, Approver, OverlaySink, TurnHost, PlatformDriver"]
    end
    subgraph AGENT["sky-agent — one production turn pipeline"]
        ROUTER["route: Fast / Point / AskAct / Chat"]
        PROMPT["prompt.rs — only model-facing words"]
        LOOP["Agent loop: validate → guard → act → verify, max 20 rounds"]
        GUARD["Rust-owned one-shot approval"]
    end
    subgraph CORE["sky-core — pure domain types/validation; config persistence exception"]
        ACT["Action schema + validator"]
        PARSER["EN+FA deterministic parser"]
        SESSION["Session epoch"]
        CFG["models.toml + settings types"]
    end
    subgraph MODEL["sky-model"]
        MS["ModelService / LlamaServer supervisor"]
        CM["ChatModel: LocalChatModel + ChatModelAdapter"]
    end
    subgraph SPEECH["sky-speech"]
        SP["SpeechPipeline: endpointer + early ASR"]
        TQ["SpeechQueue + TtsRouter (barge-in)"]
    end
    subgraph PLAT["sky-platform"]
        DRV["PlatformDriver: geometry, capture, input, control map, takeover"]
        IPC["Unix socket IPC + probe"]
    end

    STORE --> ADAPTERS --> ROUTER
    ROUTER --> PARSER
    ROUTER --> PROMPT --> LOOP
    LOOP --> GUARD
    LOOP --> ACT
    LOOP --> CM --> MS
    LOOP --> DRV
    SP --> AGENT
    LOOP --> TQ
    SESSION --> LOOP
    STORE --> TQ
    STORE <--> IPC
```

## Crates and dependency direction

```
sky-core        no network/GUI/OS side effects; pure types, validation, parser, session.
                Exception: config.rs owns settings/models.toml file+env persistence.
sky-platform    depends on sky-core. Geometry, PlatformDriver + Linux/macOS impls/fakes,
                 control map/redaction, takeover watchers, IPC, probe.
sky-model       depends on sky-core. ChatModel trait + loopback OpenAI-compatible client,
                 llama-server supervisor/ModelService, manifest/download verification.
sky-speech      depends on sky-core. PCM/audio, endpointer/early ASR pipeline, ASR/TTS
                 traits + adapters, TtsRouter, barge-in SpeechQueue, capture/playback.
sky-agent       depends on sky-core, sky-platform, sky-model. Router, prompt, guard,
                 single Agent turn loop, ChatModelAdapter; no direct HTTP or process spawn.
sky-eval        depends on core/platform/model/speech/agent. Deterministic eval harness.
sky-app         depends on all above. Binary `sky`: GPUI views/state, adapters, CLI/IPC.
```

Rules:
- No cycles; `sky-core` never imports UI/model/speech/platform crates.
- Trait boundaries for every external dependency; deterministic fakes for tests.
- One action validator (`sky-core/src/action.rs`), one prompt source
  (`sky-agent/src/prompt.rs`), one production turn pipeline (`sky-agent::Agent`).
- `sky-app` does not reimplement routing/guard/model loops or send raw chat prompts to a
  model. It constructs an `Agent` with adapters and renders outcomes.

## Production turn flow

1. **Invoke:** hotkey/CLI `sky --toggle` over Unix socket IPC, in-app input, or PTT/mic.
   No wake word; mic/screen start only for an invoked turn/session.
2. **Route** (`sky_agent::route`, `R-CORE-3`): `Fast(LocalCommand)` → deterministic
   action, zero model calls (screenshot/record only for explicit commands). Else
   `Point(target)` → marker only. Else `AskAct` if screen/UI-related, else `Chat`.
3. **Fast:** validate action, check fast-path trusted list (`R-CORE-5`), execute via
   `PlatformDriver`/`OverlaySink`, record `parser.completed` for the one-shot scroll
   follow-up. Only explicit `screenshot`/`copy_region`/`record` fast-path actions capture;
   `record` requires `record_enabled`.
4. **Point:** exact local control-map label match first (no capture/model); otherwise
   capture one frame, ask model `[x, y]` with one corrective retry, draw marker only.
   Never click from a point request.
5. **AskAct / Chat:** single prompt source; AskAct captures a fresh frame and optionally
   includes opted-in redacted control hints. Model output is parsed/validated against the
   action schema before any execution. Risky model actions go through Rust-owned
   `Allow once` review. Batches execute in order; mutating batches capture a fresh frame
   and feed observation + `screen_changed` into the next round. Max 20 rounds; at most one
   correction retry for malformed/invalid output with nothing executed.
6. **Speak:** sentence-streamed TTS routed by dominant script; barge-in/Stop clears
   synthesis/playback queue and aborts LLM stream.
7. **Stop/Esc/takeover:** bump `Session` epoch (`R-CORE-4`); every awaited step
   re-checks its guard before side effects; late frames/results are dropped.

## Threading, async and cancellation

- GPUI owns the UI foreground thread. Blocking model/network/audio/driver/disk work runs
  on dedicated OS threads or background executors and reports back via events/entities;
  never block the GPUI foreground thread.
- Sidecars (llama-server, JSON-lines TTS) are supervised child processes: spawn, health/
  ready wait, log to file, kill + wait on swap/stop/Drop; no orphans.
- One monotonic `session_id: u64` bumps on Stop, Esc, barge-in, new submission, user
  takeover, app hide, profile/model switch. Async work captures `EpochGuard`; checks
  before and after awaits and immediately before side effects. Late results are dropped.
- Pointer takeover watcher samples during model waits (`A-TAKEOVER`); action-time
  `moved_during_action` is part of the platform contract. Bar overlap hide/restore is a
  `TurnHost` responsibility.

## State, persistence, IPC

- App settings JSON: `${SKY_CONFIG_DIR:-${XDG_CONFIG_HOME:-~/.config}/sky}/settings.json`,
  atomic temp-write + rename. Schema in `docs/contracts/core.md`.
- Model cache: `${SKY_MODEL_DIR:-${XDG_CACHE_HOME:-~/.cache}/sky/models}/<model_id>/<file>`.
  Weights are never committed.
- `sky` CLI/IPC: commands `toggle|show|hide|stop|quit|ping` over
  `$XDG_RUNTIME_DIR/sky.sock` when set, else `${TMPDIR:-/tmp}/sky-<uid>.sock` (Unix only);
  single-instance check; response line `pong`/`ok`/error. Exact protocol in
  `docs/contracts/platform.md`.
- Structured local logs (stderr/JSON events): route/turn/approval/action/verify/latency
  fields; never pixels, audio, secrets, or typed text content by default.

## Failure isolation

| Failure | Required behavior |
|---|---|
| Model server down/crashes/GPU OOM | Fast path still works; model route shows honest local-offline/error with retry/start; no silent cloud or SSD-paging fallback; supervisor leaves no orphan. |
| ASR/TTS engine missing/down | Typed input still works; mic/TTS shows explicit error; respawn next invoked attempt; missing model instructions for gated Cilla assets. |
| Capture/input denied or unavailable | Permission/error state with OS guidance; never send blank/stale frame to model; never auto-approve. |
| Portal/session ended | Stop active turn, clear state, require user re-invoke. |
| User takeover / Stop / Esc | Epoch bump; abort in-flight model/ASR/TTS; drop stale results; no side effect. |
| App exit/panic | Supervised children killed/reaped via Drop/exit handling; stale socket removed on next bind. |

## Non-negotiable invariants

1. Fast path never touches model code and never captures except explicit
   `screenshot`/`copy_region`/`record` actions; model path never bypasses validation/guard.
2. Model never gets raw shell, arbitrary code, URLs/web fetch, SQL, or credentials.
3. No lock held across awaits/HTTP/audio/blocking work.
4. One active local model process by default; loopback-only URLs; reject redirects,
   credentials, query strings on loopback endpoints.
5. Docs and code change together in the same slice; do not claim unmeasured numbers.
