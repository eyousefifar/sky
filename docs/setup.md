# Setup

Reproducible environment steps for developing and running sky. Machine-specific observed
facts (what is installed/downloaded on this box) live in `STATE.md`.

## Prerequisites

- Rust stable (workspace edition 2021; `Cargo.lock` pins gpui/gpui_platform 0.3.0).
- Linux build deps for GPUI:
  `build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev
  libvulkan1 mesa-vulkan-drivers` plus one-time X11 dev packages
  `libxkbcommon-x11-dev libxcb-randr0-dev libxcb-xfixes0-dev libx11-xcb-dev`.
  If apt/sudo is unavailable, `crates/sky-app/scripts/setup-linux-deps.sh` extracts debs
  into a local sysroot (see script; machine-specific workaround).
- macOS: full Xcode (Metal toolchain `xcrun metal`/`metallib`); TCC permissions for
  Accessibility, Screen Recording, Microphone when those backends are implemented.
- A local `llama-server` (llama.cpp) binary: set `SKY_LLAMA_SERVER=/path/to/llama-server`
  or install at `~/.local/bin/llama-server` / PATH. Pin/record the tested build version
  when running live model benchmarks.
- X11/XWayland tools used by current Linux driver: `xdotool`; optional probes `gdbus`,
  `busctl`. COSMIC portal/AT-SPI backends are roadmap work (`ROADMAP.md` S4).
- GPU memory: on the Linux box stop the resident Docker container before local model work:
  `docker stop qwen38-9b-distill` (restart manually if still needed).

## Environment variables

| Variable | Purpose | Default |
|---|---|---|
| `SKY_CONFIG_DIR` | Settings dir | `${XDG_CONFIG_HOME:-~/.config}/sky` |
| `SKY_MODEL_DIR` | Model cache root | `${XDG_CACHE_HOME:-~/.cache}/sky/models` |
| `SKY_MODEL_PORT` | Loopback llama-server port used by `LocalChatModel`/`ChatModelAdapter` | unset |
| `SKY_LLAMA_SERVER` | llama-server binary path | `~/.local/bin`, `/usr/local/bin`, PATH |
| `XDG_RUNTIME_DIR` | IPC socket dir (`sky.sock`) | `/tmp` fallback |
| `SKY_SPEECH_*` | ASR/TTS engine config/factory keys (see `docs/contracts/speech.md` R-SPEECH-7) | unset (explicit config required) |
| `SKY_LIVE` | Gate live tests | unset |

## Build & verify

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true  # local GPUI deps workaround
scripts/check-docs.sh          # fast docs/manifest validation
scripts/verify.sh              # fmt + clippy + tests + deterministic evals
cargo run -p sky-platform --example sky-probe   # capability JSON
cargo run -p sky-app --bin sky   # GPUI app (graphical session required)
```

## Model cache layout & checksum

Active profiles in `models.toml` list exact files/sha256. Expected layout:

```
${SKY_MODEL_DIR:-~/.cache/sky/models}/<model_id>/<file-name>
```

Example Linux default (`linux_fast`): `lfm3_vl_2b/LFM3-VL-2B-Q4_K_M.gguf` +
`lfm3_vl_2b/mmproj-LFM3-VL-2B-Q8_0.gguf`. Verify any downloaded file with `sha256sum`
against `models.toml` before loading. Do not commit weights. App download/load wiring is a
roadmap slice (S2); until then download manually from the pinned `hf_repo` and verify hash.
Start llama-server with `sky-model::server_args` flags (loopback only, `--host 127.0.0.1`,
model + mmproj if vision, port).

## Speech engines (machine-specific)

Default plan: Whisper large-v3-turbo CLI/HTTP ASR behind `AsrEngine`; Kokoro-82M HTTP/ONNX
EN TTS behind `TtsEngine`; Cilla Lite Persian TTS behind supervised JSON-lines sidecar
(Python sidecar allowed only for this machine-specific gated model; license CC-BY-NC).
Adapters are tested with fakes; real engine paths/binaries are environment config and
live-gated. See `docs/open-questions.md` for the bake-off/selection gates.

## Permissions

- Linux COSMIC: no root. Bind a compositor custom shortcut to `sky --toggle` (portal has
  no GlobalShortcuts); X11/XWayland path currently uses XTEST/xdotool. Portal ScreenCast/
  RemoteDesktop consent flow is implemented in roadmap S4.
- macOS (when backend implemented): Screen Recording, Accessibility, Microphone in
  System Settings → Privacy & Security. Never bypass OS consent prompts.
