> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Research 01 — Hardware & environment

Measured/probed **2026-12-16** on the Linux box. Mac facts are from the user and Apple's
published M4 specs; they were not probed from this session.

## Linux box ("sixpath" / pop-os)

| Item | Value | Implication |
|---|---|---|
| OS / kernel | Pop!_OS, Linux 7.2.15, x86_64 | Ubuntu 24.04 base (apt) |
| Session | **COSMIC Wayland** (`XDG_CURRENT_DESKTOP=COSMIC`, `WAYLAND_DISPLAY=wayland-1`, `cosmic-comp`), XWayland `DISPLAY=:1` | GPUI `wayland` backend; capture/input via portals or XWayland |
| CPU | Intel i7-11800H, 8C/16T, 2.3–4.6 GHz, AVX-512/VNNI, 24 MiB L3 | good CPU inference; use 4–8 threads (benchmark) |
| RAM | 31 GiB total; probe: 24 GiB used, 6.6 GiB available, 10 GiB shared, 23 GiB swap | keep app + CPU model memory modest; don't keep multiple 5 GB LLMs |
| GPU | **NVIDIA RTX 3080 Laptop, 8,192 MiB**, compute 8.6, driver 595.104, CUDA 13.2 | hard cap: all active models ≤ 5.5 GiB VRAM |
| GPU at probe | `qwen38-9b-distill` (Docker `ghcr.io/ggml-org/llama.cpp:server-cuda`, alias `qwen3.8-9b-distill-q4km`) **5,850 MiB**; `sd-server` 430 MiB; cosmic-comp 43 MiB; **1,410 MiB free** | **stop `qwen38-9b-distill` before local-model work** (`docker stop qwen38-9b-distill`); sd-server can stay off during tests |
| Disk | 178 GiB free on `/home` (703G partition) | plenty for GGUF models |
| Toolchain | rustc/cargo **1.99.0**, cmake `~/.local/bin/cmake`, docker, nvidia-ctk, gcc, pkg-config | GPUI 0.3 tracks latest stable Rust |
| Ollama | binary at `/usr/local/bin/ollama`; daemon not serving; `~/.ollama/models` has old blobs (~unused) | keep Ollama out of default path; use llama.cpp directly |
| Cached weights | `~/.cache/huggingface/hub`: Cilla Lite, faster-whisper large-v3-turbo/medium/small; `~/Apps/hinata-voice`: Kokoro ONNX/voices, Kokoros binary, Parakeet gguf | can reuse for Stage 3 speech spikes but clean up machine-specific paths |
| Input tools | `/usr/bin/xdotool`, `wl-copy`; **no** `grim`, `wtype`, `wlrctl`, `ydotool`, `hyprctl` | Opensky's Hyprland path does not apply here |
| Screenshot CLI | `/usr/bin/cosmic-screenshot` | portal Screenshot/ScreenCast available in-process |
| Portals | `xdg-desktop-portal 1.18.4`, `xdg-desktop-portal-cosmic 1.12.0`, gnome/gtk backends installed. COSMIC portal implements **Access, FileChooser, RemoteDesktop, Screenshot, Settings, ScreenCast**; **no GlobalShortcuts** | RemoteDesktop + ScreenCast are the Wayland-native capture/input path; global hotkey via compositor shortcut + CLI IPC (or in-app PTT) |
| Accessibility | `at-spi2-core` 2.58.1, `python3-dbus`, `gi` Atspi 2.0 importable | AT-SPI prototype possible; COSMIC app coverage must be measured |

### GPUI Linux build dependencies check

Required by `gpui_platform` (`wayland`, `x11`) / GPUI CI:

| Package | Status |
|---|---|
| build-essential, pkg-config, libfontconfig-dev | ok |
| libwayland-dev, libxkbcommon-dev, libxkbcommon-x11-dev | wayland/xkb ok; **xkbcommon-x11-dev missing** |
| libxcb1-dev, libxcb-randr0-dev, libxcb-xfixes0-dev, libx11-xcb-dev | libxcb1 ok; **other 3 missing** |
| libvulkan1, mesa-vulkan-drivers | ok |

Install before Stage 1:

```sh
sudo apt install libxkbcommon-x11-dev libxcb-randr0-dev libxcb-xfixes0-dev libx11-xcb-dev
# CI also installs libx11-xcb-dev libxcb-randr0-dev libxcb-xfixes0-dev etc.
```

## MacBook Air M4 16 GB

| Item | Value | Implication |
|---|---|---|
| SoC | Apple M4, 10-core CPU (4P+6E), 10-core GPU, 16-core Neural Engine | Metal GPU for llama.cpp/MLX; fast CPU/NEON |
| Memory | 16 GB unified (~120 GB/s LPDDR5X class) | all models/speech share memory; keep total ≤ ~10 GB |
| Storage | not probed | weights ~2–6 GB; tokenizer/curated cache |
| UI renderer | GPUI Metal (`gpui_platform` feature `font-kit`) | needs full Xcode (`xcrun metal`, `metallib`) |
| Permissions | TCC: Microphone, Screen Recording, Accessibility | onboarding must guide + detect; CGEvent/AX need Accessibility |
| Serving options | llama.cpp Metal (GGUF) baseline; MLX 4-bit conversions (Python MLX-VLM/MLX-LM) optional/faster on Apple Silicon | keep llama.cpp path portable; MLX behind a sidecar engine if measured win |
| Model cap | Qwen3.5-4B Q4 (3.25 GB files) or LFM3-VL-2B Q4 (1.25 GB) + speech (0.5–1.5 GB) + context fits comfortably in ~10 GB | avoid Qwen4-35B-A3B (huge), MiniCPM-o 4.5 (9B, 10–11.5 GiB RSS measured in Opensky) alongside speech |
| Battery/thermals | unified memory tight; avoid keeping large models warm when idle if not needed | idle unload policy / model sleep option in Stage 7 |

## Memory math for the 8 GB Linux GPU

Current free VRAM at probe: 1,410 MiB (with 9B llama.cpp + sd-server resident).
After stopping `qwen38-9b-distill` (~5.85 GiB) and sd-server (~0.43 GiB): ~7.7 GiB
usable (NVIDIA/driver/display take a bit).

| Component | Choice | VRAM / RAM estimate |
|---|---|---|
| VLM option A | LFM3-VL-2B Q4_K_M 1.02 GiB + mmproj Q8 0.19 GiB | ~1.2 GiB + KV |
| VLM option B | Qwen3.5-4B Q4_K_M 2.55 GiB + mmproj F16 0.63 GiB | ~3.2 GiB + KV |
| VLM option C | Qwen3.5-2B Q4_K_M 1.19 GiB + mmproj F16 0.62 GiB | ~1.8 GiB + KV |
| VLM option D | Gemma 4 E2B Q4 2.65 GiB + mmproj Q8 0.52 GiB | ~3.2 GiB + KV |
| Text brain | Nanbeige4.3-3B Q4_K_M 2.60 GiB (+ KV) | ~2.6–3.2 GiB |
| ASR | Qwen3-ASR-0.6B (~0.4–0.8 GiB) or Whisper large-v3-turbo int8_float16 (1.04 GiB measured hinata) | ~0.5–1.1 GiB |
| TTS | Kokoro ONNX / Cilla sidecar on **CPU** | ~0.1–0.5 GiB system RAM |
| KV cache | 8K ctx, q8_0 K/V; image tokens add context | ~0.2–0.8 GiB depending on model |
| Display/desktop | cosmic-comp ~43 MiB | ~0.1 GiB |

**Safe profiles:** `linux_fast` (VLM A + ASR + KV ≈ 2.5 GiB), `linux_bilingual` (VLM B +
ASR + KV ≈ 4.6 GiB), `linux_split` (A + Nanbeige + ASR + KV ≈ 5.2–5.6 GiB, tight but
should fit; test and if OOM drop Nanbeige to Q4 with q5_1 KV or use Qwen3.5-2B as the
single model). See `models.toml`.

## What we already learned on this exact hardware from hinata

From `/home/sixpath/Codes/hinata/STATE.md` (measured 2026-12-13, same GPU/RAM/CPU):

- Whisper `large-v3-turbo` faster-whisper CUDA `int8_float16`: 2.9 s EN clip **614 ms**,
  3.8 s FA clip **283 ms**, app-warm **527 ms**; model load ~3 s; VRAM ~1,042 MiB; disk
  1,618 MB. tinyasr 60M fallback: warm 50/42 ms, 29 MiB, GPL-3.0.
- Chat `Qwen3.8-9B distil` on 3080: first token 0.03–0.05 s warm (prompt cache),
  86–90 tok/s; chat + embedding ≈ 5,967 MiB of 8,192 MiB.
- Kokoro/Cilla TTS: Kokoro MLX (Mac) 287–628 ms/sentence; Linux Kokoros HTTP on :18093;
  Cilla Lite (100M, 24 kHz) produced 3.8 s FA WAV on warm sidecar.
- WebKitGTK/Tauri needed `WEBKIT_DISABLE_DMABUF_RENDERER=1` and release builds opened a
  black window on this NVIDIA/Wayland box → one strong reason to leave Tauri/WebKit and
  use native GPUI.
- Release app binary 5.25 MB (Tauri Rust binary, excluding WebView). GPUI should be
  similarly small and avoid a web runtime entirely.

## Probes the implementation agent should run in Stage 1

1. `gpui_platform` hello window on COSMIC Wayland: confirm window renders, focus behavior,
   transparent overlay layer-shell, `window.appearance()` reports dark/light.
2. Portals via `ashpd`: Screenshot one-shot (prompt/URI?), ScreenCast session + PipeWire
   frame capture, RemoteDesktop pointer/keyboard injection; measure consent UX and latency.
3. XWayland: `xdotool` scroll/click/type in an X11 app vs a Wayland app; AT-SPI control map
   on COSMIC-native, GTK, Firefox/Chrome windows.
4. `cpal` device list + 20 ms block timestamps on PipeWire/Pulse; playback latency with
   `rodio`; whether echo cancellation is available or we need UI barge-in only.
5. `nvidia-smi` after stopping the 9B container; measure VRAM of LFM3-VL-2B / Qwen3.5-4B
   with llama.cpp CUDA vs Vulkan if both available.
