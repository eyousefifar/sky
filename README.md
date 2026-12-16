# sky — local-first desktop copilot

A native **Rust + GPUI** desktop copilot for Linux (COSMIC Wayland / X11 fallback) and
macOS. It is **active, not proactive**: you invoke it (hotkey/CLI/IPC, push-to-talk, or
typed input); it never listens or watches the screen in the background. Everything runs
locally by default, with no account, API key, or cloud dependency.

Working name: **sky** (placeholder). Opensky is a read-only reference; hinata is retired
prior art. Both remain untouched.

## Status

Current verified state and measured numbers live only in [`STATE.md`](STATE.md). Summary
at last update (Wave 3): workspace with 7 crates builds/tests cleanly; production app
routes through one Agent with model download/load/stop + dynamic endpoint, mic/ASR/TTS/
barge-in wiring, EN/FA RTL UI + GPUI headless tests, TurnHost bar overlap, Linux portal +
AT-SPI backends, macOS native backend (compile-checked, hardware runtime pending), live
pointing 7/7 and live fixture task loop 10/10; Wave 4 final corpus/audit/package smoke is
in progress. See `ROADMAP.md`/`STATE.md`.

## Read in this order

1. [`AGENTS.md`](AGENTS.md) — binding working rules, commands, and definition of done.
2. [`GOAL.md`](GOAL.md) — mission, product principles, hard constraints, v1 outcomes.
3. [`STATE.md`](STATE.md) — factual snapshot now (implemented / stubs / measured / gaps).
4. [`ROADMAP.md`](ROADMAP.md) — vertical slices with exact verification commands.
5. [`docs/architecture.md`](docs/architecture.md) — topology, crate boundaries, flow,
   threading/cancellation invariants.
6. Contracts (normative):
   - [`docs/contracts/core.md`](docs/contracts/core.md) — actions, parser, state machine,
     session epoch, settings, fast-path trust.
   - [`docs/contracts/platform.md`](docs/contracts/platform.md) — geometry, driver trait,
     capture/input, control map, takeover, IPC, permissions.
   - [`docs/contracts/model.md`](docs/contracts/model.md) — manifest schema, serving,
     `ChatModel`, supervisor, prompt/observation boundary.
   - [`docs/contracts/speech.md`](docs/contracts/speech.md) — PCM blocks, endpointer, ASR,
     TTS router, barge-in, engine adapters.
   - [`docs/contracts/agent.md`](docs/contracts/agent.md) — single Agent turn pipeline,
     guard/approval, takeover/bar-overlap hooks, production integration rule.
7. [`docs/acceptance.md`](docs/acceptance.md) — canonical metrics, clocks, gates, targets.
8. [`docs/open-questions.md`](docs/open-questions.md) — unresolved/provisional items with
   decision gates.
9. [`docs/ux.md`](docs/ux.md) — observable UI surfaces, states, keyboard, copy, RTL.
10. [`docs/testing.md`](docs/testing.md) — test pyramid, fake contracts, eval/benchmark
    protocol.
11. [`docs/setup.md`](docs/setup.md) — reproducible dev setup, deps, model download.
12. [`docs/decisions.md`](docs/decisions.md) — locked decisions register.
13. [`models.toml`](models.toml) — active machine-readable model/speech profiles.
14. [`docs/reference/`](docs/reference/README.md) — **non-normative** evidence archive.

A fact lives in exactly one document. If two files disagree, the one higher in the
ownership order above (contracts/acceptance > architecture > roadmap/reference) wins, and
the disagreement is a bug to fix.

## Commands

```bash
scripts/verify.sh          # fmt + clippy + tests + evals (writes eval/results/)
scripts/check-docs.sh      # docs links, manifest schema, ID/term checks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -q -p sky-eval -- commands
cargo run -q -p sky-eval -- injection
cargo run -q -p sky-eval -- voice
cargo run -q -p sky-eval -- label --iterations 20
cargo run -q -p sky-eval -- tasks
cargo run -q -p sky-eval -- pointing --server-url http://127.0.0.1:PORT/v1 --model lfm3-vl-2b
cargo run -p sky-app --bin sky   # app (GPUI; Linux deps may need setup)
cargo run -p sky-platform --example sky-probe
```

## Repository layout

```
crates/
  sky-core/       actions, validation, parser, session, models.toml + settings
  sky-platform/   geometry, PlatformDriver, X11/Linux portal+AT-SPI, macOS backend, IPC, control map
  sky-model/      ChatModel, loopback provider, llama-server supervisor, downloads
  sky-speech/     PCM, endpointer, ASR/TTS traits + adapters, pipeline, barge-in queue
  sky-agent/      router, prompt source, guard, agent loop, model adapter
  sky-app/        GPUI binary `sky`, UI state, services, CLI/IPC
  sky-eval/       deterministic benchmark/eval harness
docs/             contracts, acceptance, open questions, UX, testing, reference archive
eval/             command/pointing/speech/injection fixtures + results/
scripts/          verify.sh, check-docs.sh
models.toml       active model/speech profiles (validated by docs check + tests)
upstream-opensky/ read-only MIT reference; do not edit
```

## Ground rules (details in `AGENTS.md`)

- Local-first; active, not proactive; no wake word; no background mic/screen capture.
- Fast path before model: deterministic commands use zero model calls and zero screenshots
  (only the explicit `screenshot`/`copy_region` fast-path command may capture; `record`
  requires `record_enabled`).
- Rust + GPUI only; no WebView/Electron/JS frontend.
- Model gets a typed action schema, never shell/web/SQL/credentials; risky model actions
  require local approval; screen content is untrusted.
- No model weights or secrets in git. Do not edit `upstream-opensky/` or `../hinata/`.
