# AGENTS.md — working rules

Binding rules for any implementation agent in this repository. If a change conflicts
with `GOAL.md` or `docs/contracts/*`, stop and fix the plan first.

## Read order

1. `GOAL.md` — mission, constraints, v1 outcomes.
2. `STATE.md` — what is actually implemented/stubbed/measured right now.
3. `ROADMAP.md` — the next vertical slice and its exact verify commands.
4. `docs/architecture.md` — crate boundaries, flow, threading/cancellation invariants.
5. The relevant contract:
   - actions/parser/state/session/settings → `docs/contracts/core.md`
   - platform/geometry/capture/input/IPC → `docs/contracts/platform.md`
   - models/provider/supervisor/prompt → `docs/contracts/model.md`
   - audio/endpointer/ASR/TTS → `docs/contracts/speech.md`
   - agent router/guard/loop/production boundary → `docs/contracts/agent.md`
6. `docs/acceptance.md` — metric IDs/clocks/gates; `docs/testing.md` — test protocol.
7. `docs/ux.md` for UI work; `docs/decisions.md` for locked choices.
8. `docs/reference/` is **non-normative evidence only** — never treat its
   recommendations/options as requirements.

## Commands

```bash
scripts/verify.sh            # canonical gate: fmt, clippy, tests, evals
scripts/check-docs.sh        # docs links, models.toml strictness, ID/term checks
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Run the narrowest useful test while iterating, but run `scripts/verify.sh` and
`scripts/check-docs.sh` before claiming a slice done. Live tests (`#[ignore]`/`SKY_LIVE=1`)
are explicit and must never be counted as passing unless actually run.

## Non-negotiable rules

1. **Local-first:** no cloud key is required for any v1 feature; any optional cloud
   provider implements `sky_model::ChatModel` and is opt-in, never a silent fallback.
2. **Active, not proactive:** mic/screen start only for an invoked turn/session and stop on
   Stop/Esc/takeover; no background capture/listening.
3. **Fast path before model:** exact local commands execute with zero model calls and zero
   screenshots except the explicit `screenshot`/`copy_region` fast-path command (and
   `record` when `record_enabled`). Model calls happen only on the model path.
4. **Memory caps:** follow `GOAL.md` hard constraints; stop the resident
   `qwen38-9b-distill` Docker container before loading local models on the Linux box; never
   rely on SSD offload for interactive use.
5. **Safety:** model never gets shell, arbitrary code, web/URL fetch, SQL, or credentials.
   Every action is validated in Rust against the allowlist before execution. Risky model
   actions require local `Allow once`; approval is Rust-owned/one-shot and cannot be
   forged by model output. Screen/control labels are untrusted data. Stop/takeover/new
   turn bumps the session epoch and invalidates in-flight work.
6. **UI = Rust + GPUI.** No Tauri/Electron/WebView/JS frontend. Never block the GPUI
   foreground thread with model/network/audio/filesystem/blocking work.
7. **No Python in the default path where a Rust/GGUF binary exists.** Supervised Python
   sidecars (e.g. Cilla Persian TTS) are allowed only behind a trait with fakes/tests and
   must be documented as machine-specific.
8. **Do not edit `upstream-opensky/` or `../hinata/`.** Opensky is read-only reference;
   hinata is retired prior art. Copy ideas only with attribution/license compliance.
9. **No model weights or secrets in git.** Weights live in `~/.cache/sky/models/` (or
   `SKY_MODEL_DIR`); downloads verify size/sha256.
10. **One source of truth per fact.** Contracts/acceptance own numbers and rules; `STATE.md`
    owns observed reality; `ROADMAP.md` owns work order; `docs/reference/` is evidence only.
    Do not restate a threshold in another normative file — link its ID.
11. **No alternatives in normative files.** No unresolved alternatives, placeholder marks,
    or provisional default without an entry in `docs/open-questions.md` and a roadmap slice.

## Engineering conventions

- Workspace crates and dependency direction are in `docs/architecture.md`. Traits own
  external boundaries; tests use deterministic fakes; live tests are `#[ignore]`/env-gated.
- One production turn pipeline: `sky_agent::Agent` owns routing, guard, loop, epoch checks,
  and model/screen interactions. `sky-app` owns UI state/intent/windowing and adapters;
  it must not reimplement the turn loop or send raw prompts to a model.
- One prompt source: `sky-agent/src/prompt.rs`. One action validator: `sky-core/src/action.rs`.
- Logs are structured local JSONL/events (`turn`, `route`, `approval`, `action`, `verify`,
  latency fields). Never log screenshot pixels, audio, secrets, or typed text content by
  default.
- Keep docs in sync in the same change. Delete stale docs/sections instead of leaving rot.
- Every measured claim says **measured** with date/machine/command; untested claims say
  **claim** or **unverified** and belong in `docs/reference/` or `docs/open-questions.md`.

## Testing rules

- Unit tests for parser/validator/router/guard/coordinate mapping/session cancellation.
- Integration tests with fake model/audio/capture/input drivers using real parser/guard/
  loop logic. Timing tests belong in `sky-eval`, not wall-clock assertions in unit tests.
- Real smoke tests are `#[ignore]`/env-gated and recorded in `STATE.md` with exact commands.
- `eval/` fixtures and `eval/results/` are repository artifacts; do not claim eval gains
  without running the harness on the same machine/fixtures.

## Definition of done for a slice

- Slice deliverables and acceptance IDs in `ROADMAP.md` are met.
- `scripts/verify.sh` and `scripts/check-docs.sh` pass (or `STATE.md` states the exact
  remaining failure honestly — never tick done with a failing gate).
- `STATE.md` updated with factual changes, measured numbers, known gaps, and next slice.
- Any new/changed decision recorded in `docs/decisions.md`; any unresolved decision added
  to `docs/open-questions.md`.
- No orphan sidecars, no secrets/weights committed, no stale references to removed docs.
