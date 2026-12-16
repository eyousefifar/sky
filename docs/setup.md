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
  `busctl`. COSMIC portal Screenshot/RemoteDesktop + zbus AT-SPI backends are implemented;
  live consent capture/input smoke and PipeWire frame streaming remain open (STATE/OQ).
- GPU memory: on the Linux box stop the resident Docker container before local model work:
  `docker stop qwen38-9b-distill` (restart manually if still needed).

## Environment variables

| Variable | Purpose | Default |
|---|---|---|
| `SKY_CONFIG_DIR` | Settings dir | `${XDG_CONFIG_HOME:-~/.config}/sky` |
| `SKY_MODEL_DIR` | Model cache root | `${XDG_CACHE_HOME:-~/.cache}/sky/models` |
| `SKY_MODEL_PORT` | Loopback llama-server port used by `LocalChatModel`/`ChatModelAdapter` | unset |
| `SKY_LLAMA_SERVER` | llama-server binary path | `~/.local/bin`, `/usr/local/bin`, PATH |
| `XDG_RUNTIME_DIR` | IPC socket dir (`sky.sock`) | `${TMPDIR:-/tmp}/sky-<uid>.sock` fallback |
| `SKY_SPEECH_*` | ASR/TTS engine config keys (see `docs/contracts/speech.md` R-SPEECH-7); engine selectors have defaults, required URLs/programs/models must be set explicitly | engine-specific; missing required vars fail with named error |
| `SKY_LIVE` | Gate live tests | unset |

## Setup helper & packaging

`scripts/setup.sh --help` / `scripts/setup.sh --check` validates toolchain/dev packages,
uses the local sysroot workaround when needed, builds, checks probe, and prints explicit
model-download commands (never downloads silently). Packaging/install/license notes are in
`packaging/README.md` and `packaging/licenses/`; live speech command references are in
`eval/speech_live/run_live_speech.sh`.

## Build & verify

```bash
source "$HOME/.local/sky-sysroot/env.sh" 2>/dev/null || true  # local GPUI deps workaround
scripts/check-docs.sh          # fast docs/manifest validation
scripts/verify.sh              # fmt + clippy + tests + deterministic evals
cargo run -p sky-platform --example sky-probe   # capability JSON
cargo run -p sky-app --bin sky   # GPUI app (graphical session required)
cargo run -p sky-app --bin sky -- --download lfm3_vl_2b  # verify/download model into cache
```

`sky-app` settings Load/Stop call `sky-model` `ModelService`/`LlamaServer`
(`SKY_LLAMA_SERVER`, `SKY_MODEL_DIR`); the production `Agent` adapter resolves the loaded
loopback endpoint dynamically (falling back to `SKY_MODEL_PORT` only when set). Current
App speech config parses ASR, EN TTS, and FA TTS independently (split in
`sky-app::services::speech` using `sky-speech` config types): a missing language TTS yields
an explicit per-language `UnavailableTts` error while the other language and mic/ASR still
work; missing required engine variables fail with the variable name.

## Model cache layout & checksum

Active profiles in `models.toml` list exact files/sha256. Expected layout:

```
${SKY_MODEL_DIR:-~/.cache/sky/models}/<model_id>/<file-name>
```

Example Linux default (`linux_fast`): `lfm3_vl_2b/LFM3-VL-2B-Q4_K_M.gguf` +
`lfm3_vl_2b/mmproj-LFM3-VL-2B-Q8_0.gguf`. `sky --download <model_id>` verifies/downloads
exact `size_bytes`+sha256 from `models.toml` into this layout; files can also be placed
manually and checked with `sha256sum`. Do not commit weights. Start llama-server with
`sky-model::server_args` flags (loopback only, `--host 127.0.0.1`, model + mmproj if
vision, port); settings Load/Stop manage it through `ModelService`.

## Speech engines (machine-specific)

Default plan: Whisper large-v3-turbo ASR behind `AsrEngine` (`WhisperCliAsr`, `HttpAsr`,
or `JsonLinesAsr` for the local faster-whisper Python sidecar); Kokoro-82M HTTP/ONNX EN TTS
behind `TtsEngine`; Cilla Lite Persian TTS behind supervised JSON-lines sidecar (Python
allowed only as machine-specific gated sidecar; CC-BY-NC). `SKY_SPEECH_*` env config is in
`docs/contracts/speech.md` R-SPEECH-7. Live-discovered local assets on this machine
(2026-12-16 provenance examples, not defaults or required hardcoded paths; configure via
`SKY_SPEECH_*`):
- Kokoros EN HTTP: binary `~/Apps/hinata-voice/Kokoros/target/release/koko`, model
  `.../checkpoints/kokoro-v1.0.onnx`, data `.../data/voices-v1.0.bin`, `source
  ~/Apps/hinata-voice/koko-env.sh`, `openai --ip 127.0.0.1 --port 3010`.
- Cilla FA JSONL: program `/home/sixpath/Codes/hinata/app/sidecars/tts-cilla/.venv/bin/python`,
  args `speak_cilla.py --serve --model-dir /home/sixpath/Codes/hinata/app/sidecars/tts-cilla/model --voice prompts/voice1.wav`,
  cwd `.../tts-cilla`, `SKY_SPEECH_TTS_FA_OUT_DIR=/tmp/sky-cilla-out`, timeout ~180000 ms.
- faster-whisper JSONL ASR: program
  `/home/sixpath/Codes/hinata/app/sidecars/stt-whisper/.venv/bin/python`, args
  `transcribe_whisper.py --serve --model large-v3-turbo`, cwd `.../stt-whisper`.
- Parakeet EN HTTP candidate: `~/Apps/hinata-voice/parakeet.cpp/build/examples/server/parakeet-server --model ~/Apps/hinata-voice/tdt-0.6b-v2-q8_0.gguf --host 127.0.0.1 --port 8097`.

Adapters are tested with fakes; real engine paths/binaries are env config and live-gated.
See `docs/open-questions.md` for bake-off/selection gates.

## Permissions

- Linux COSMIC: no root. Bind a compositor custom shortcut to `sky --toggle` (portal has
  no GlobalShortcuts). Portal Screenshot capture + RemoteDesktop input and AT-SPI reader
  are implemented behind `linux-portal` with X11/XWayland fallback; interactive consent
  capture/input smoke and PipeWire ScreenCast streaming remain open (`STATE.md`/OQ-PLAT-1).
  On COSMIC XWayland the X11 driver can still use XWarpPointer/window-drawable capture,
  but synthetic XTest input is dropped by the compositor (OQ-PLAT-5).
- macOS native backend is implemented/compile-checked; once built/run on Mac hardware,
  grant Screen Recording, Accessibility, Microphone in System Settings → Privacy &
  Security. Never bypass OS consent prompts (`OQ-PLAT-3` runtime verification pending).
