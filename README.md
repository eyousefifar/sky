<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/light.svg">
    <img alt="sky — A local-first desktop copilot that acts when asked and never watches." src="docs/assets/readme/dark.svg" width="100%">
  </picture>
</p>

**A native Rust + GPUI desktop copilot for Linux (COSMIC Wayland, X11 fallback) and macOS.** It is **active, not proactive**: you invoke it by hotkey, push-to-talk, CLI, or typed input. It never listens or captures the screen in the background.

Everything runs locally by default — no account, no API key, no cloud dependency. Working name: **sky** (placeholder). Opensky was a read-only reference; Hinata is retired prior art.

## What makes it different

- **Active, never proactive.** No wake word, no ambient listening, no unsolicited suggestions.
- **Fast path first.** Deterministic commands (open, click, type, scroll, focus, media, record) run with zero model calls and zero screenshots. Only the explicit `screenshot` / `copy_region` commands capture.
- **Typed actions, never shell.** The model receives a closed 14-action schema. It never gets shell, web, SQL, or credentials. Risky actions wait for local approval.
- **Screen content is untrusted.** A fresh-frame verify pass runs after actions; repeated mutating sequences are guarded.
- **Human interrupt wins.** A global input monitor (X11/XInput2 or macOS) preempts with real user input; Esc twice within one second is the KillSwitch.
- **Plain Rust + GPUI.** No WebView, no Electron, no JS frontend. English and Persian (RTL) UI out of the box.
- **Local models with pinned identity.** Model downloads verify exact size and SHA-256, serve over loopback, and swap cleanly.

## Status

Current verified state and measured numbers live in [`STATE.md`](STATE.md). At the last update (2026-12-19):

- Workspace of 7 crates builds and tests cleanly: **412 tests pass, 0 fail, 13 ignored** (default); **96** pass with `test-support`.
- Waves 1–4 implementation and verification are complete for the reference machine's available hardware and services: agent pipeline, speech/barge-in, EN/FA RTL UI, brand visual refresh (README ink/amber/teal palette, reticle mark/icon, custom icons), Linux X11/AT-SPI + portal backends, macOS backend (compile-checked), global input monitor and KillSwitch, approval window-change polling, owner-only IPC, model supervisor, model-lab scaffold (GLM + DeepSeek teachers verified), and deterministic eval harness.
- Remaining items are external/hardware/quality gates tracked in [`docs/open-questions.md`](docs/open-questions.md). Work order: [`ROADMAP.md`](ROADMAP.md).

## Crates

| Crate | Owns |
| --- | --- |
| `sky-core` | Action schema + validation, EN/FA input parser, session epoch, `models.toml`, settings |
| `sky-platform` | Geometry, `PlatformDriver`, Linux X11/AT-SPI/portal, macOS backend, IPC, control map, takeover, global input monitor |
| `sky-model` | `ChatModel`, loopback provider, llama-server supervisor, manifest checks, model downloads |
| `sky-speech` | PCM/WAV, endpointer, ASR/TTS adapters and router, barge-in queue, mic/playback |
| `sky-agent` | Router, prompt source, guard/approval, single-turn agent loop, model adapter |
| `sky-app` | GPUI binary `sky`, UI state, services, CLI/IPC, i18n/RTL, headless UI tests |
| `sky-eval` | Deterministic eval harness: commands, injection, pointing, voice, tasks |

## Quickstart

```bash
scripts/setup.sh --check      # validate toolchain + Linux build deps (see docs/setup.md)
scripts/verify.sh             # fmt + clippy + tests + evals (writes eval/results/)
scripts/check-docs.sh         # docs links, manifest schema, ID/term checks

cargo run -p sky-app --bin sky    # launch the app (GPUI)
cargo run -q -p sky-eval -- commands
cargo run -p sky-platform --example sky-probe
```

Full setup, model download, and environment details are in [`docs/setup.md`](docs/setup.md).

## Repository layout

```
crates/           workspace crates (see table above)
docs/             contracts, acceptance gates, UX, testing, setup, decisions
eval/             command/pointing/speech/injection fixtures + results
scripts/          verify.sh, check-docs.sh, setup-linux-deps.sh
models.toml       active model/speech profiles (validated by tests)
packaging/        licenses and packaging notes
STATE.md          factual snapshot: works / stubs / measured / gaps
ROADMAP.md        vertical slices and exact verification commands
GOAL.md           mission, principles, hard constraints
```

## Ground rules

- Local-first; active, not proactive; no wake word; no background mic or screen capture.
- Fast path before model; Rust + GPUI only.
- No model weights or secrets in git; `upstream-opensky/` is reference only and never edited.
- Every fact lives in one document. Contracts and acceptance outrank architecture, which outranks roadmap and reference notes.

Read [`AGENTS.md`](AGENTS.md) for the binding working rules, then [`GOAL.md`](GOAL.md), [`STATE.md`](STATE.md), and [`docs/architecture.md`](docs/architecture.md).

## License

MIT. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE) for third-party components and model licenses. Weights are never bundled or committed.
