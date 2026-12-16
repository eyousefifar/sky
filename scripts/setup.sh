#!/usr/bin/env bash
# Reproducible sky setup helper (Linux / macOS).
#
# Checks OS + Rust toolchain, prepares GPUI build dependencies (Linux: invokes
# crates/sky-app/scripts/setup-linux-deps.sh; never runs sudo itself), builds
# the release binary, checks `sky --probe`, and prints model download commands.
# It never downloads model weights or starts sidecars/engines on its own.
#
# Usage:
#   scripts/setup.sh              # check deps, build release, probe, print next steps
#   scripts/setup.sh --check      # diagnostics only: no sysroot changes/build/downloads
#   scripts/setup.sh --skip-deps  # do not invoke setup-linux-deps.sh
#   scripts/setup.sh --skip-build # do not run cargo build
#   scripts/setup.sh --help
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

MODE="setup"
SKIP_DEPS=0
SKIP_BUILD=0

usage() {
  cat <<'EOF'
sky setup helper (Linux / macOS)

Usage:
  scripts/setup.sh [options]

Options:
  -h, --help      Show this help and exit.
  --check         Diagnostics only: check OS/toolchain/GPUI deps; do not modify
                  the sysroot, build, or run sky. Prints planned actions.
  --skip-deps     Skip invoking crates/sky-app/scripts/setup-linux-deps.sh.
  --skip-build    Skip `cargo build --release -p sky-app --bin sky`.

What it does:
  1. Verifies Linux or macOS and Rust >= 1.100 (GPUI 0.3 requirement).
  2. Linux: checks pkg-config base dev packages and, if needed, runs
     crates/sky-app/scripts/setup-linux-deps.sh (no sudo; extracts -dev debs
     into ~/.local/sky-sysroot). If base packages are missing it only prints
     the apt command for you to run.
     macOS: checks for full Xcode / Metal toolchain and prints TCC permission
     guidance.
  3. Builds target/release/sky (unless --skip-build/--check).
  4. Runs target/release/sky --probe (unless --check).
  5. Prints explicit `sky --download <model_id>` commands and optional speech
     sidecar/SKY_SPEECH_* notes. This script never downloads models.

Environment:
  SKY_SYSROOT      Linux local sysroot directory (default ~/.local/sky-sysroot)
  SKY_MODEL_DIR    Model cache root (default ~/.cache/sky/models)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --check|--dry-run)
      MODE="check"
      shift
      ;;
    --skip-deps)
      SKIP_DEPS=1
      shift
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    *)
      echo "error: unknown option: $1" >&2
      echo >&2
      usage >&2
      exit 2
      ;;
  esac
done

log() { printf '==> %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

OS="$(uname -s)"
ARCH="$(uname -m)"
log "sky setup ($MODE) on $OS $ARCH"

case "$OS" in
  Linux|Darwin) ;;
  *)
    fail "unsupported OS '$OS'; sky setup supports Linux and macOS"
    ;;
esac

# --- Rust toolchain ---------------------------------------------------------
if ! command -v rustc >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
  fail "rustc/cargo not found. Install Rust via https://rustup.rs and re-run scripts/setup.sh"
fi
RUSTC_VER="$(rustc --version | awk '{print $2}')"
RUSTC_MAJ="$(printf '%s' "$RUSTC_VER" | awk -F. '{print $1+0}')"
RUSTC_MIN="$(printf '%s' "$RUSTC_VER" | awk -F. '{print $2+0}')"
if (( RUSTC_MAJ < 1 || (RUSTC_MAJ == 1 && RUSTC_MIN < 100) )); then
  fail "rustc $RUSTC_VER is too old for gpui 0.3.0 (need >= 1.100.0). Run: rustup update stable"
fi
log "Rust toolchain: $RUSTC_VER"

LLAMA_SERVER=""
if [[ -n "${SKY_LLAMA_SERVER:-}" && -x "${SKY_LLAMA_SERVER}" ]]; then
  LLAMA_SERVER="$SKY_LLAMA_SERVER"
elif command -v llama-server >/dev/null 2>&1; then
  LLAMA_SERVER="$(command -v llama-server)"
elif [[ -x "$HOME/.local/bin/llama-server" ]]; then
  LLAMA_SERVER="$HOME/.local/bin/llama-server"
elif [[ -x "/usr/local/bin/llama-server" ]]; then
  LLAMA_SERVER="/usr/local/bin/llama-server"
fi

# --- Platform dependency checks --------------------------------------------
if [[ "$OS" == "Linux" ]]; then
  SYSROOT="${SKY_SYSROOT:-$HOME/.local/sky-sysroot}"
  ENV_FILE="$SYSROOT/env.sh"
  if [[ -f "$ENV_FILE" ]]; then
    # shellcheck disable=SC1090
    source "$ENV_FILE"
  fi

  if ! command -v pkg-config >/dev/null 2>&1; then
    fail "pkg-config not found. Install with:
  sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libx11-dev libvulkan1 mesa-vulkan-drivers"
  fi

  missing_base=()
  check_base() {
    local module="$1" pkg="$2"
    if ! pkg-config --exists "$module" 2>/dev/null; then
      missing_base+=("$pkg")
    fi
  }
  check_base wayland-client libwayland-dev
  check_base xkbcommon libxkbcommon-dev
  check_base fontconfig libfontconfig-dev
  check_base xcb libxcb1-dev
  check_base x11 libx11-dev

  if (( ${#missing_base[@]} > 0 )); then
    cat >&2 <<EOF
error: missing base GPUI dev packages: ${missing_base[*]}
Install them (sudo is never run by this script):
  sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libx11-dev libvulkan1 mesa-vulkan-drivers
Then re-run scripts/setup.sh
EOF
    exit 1
  fi

  missing_extra=()
  check_extra() {
    local module="$1" pkg="$2"
    if ! pkg-config --exists "$module" 2>/dev/null; then
      missing_extra+=("$pkg")
    fi
  }
  check_extra xkbcommon-x11 libxkbcommon-x11-dev
  check_extra xcb-randr libxcb-randr0-dev
  check_extra xcb-xfixes libxcb-xfixes0-dev
  check_extra x11-xcb libx11-xcb-dev
  check_extra xcb-xkb libxcb-xkb-dev
  check_extra xcb-shape libxcb-shape0-dev

  if (( ${#missing_extra[@]} > 0 )); then
    if [[ "$MODE" == "check" ]]; then
      log "missing extra GPUI -dev modules: ${missing_extra[*]}"
      log "would run: crates/sky-app/scripts/setup-linux-deps.sh (local sysroot: $SYSROOT, no sudo)"
    elif [[ $SKIP_DEPS -eq 1 ]]; then
      warn "extra GPUI -dev modules missing (${missing_extra[*]}); run crates/sky-app/scripts/setup-linux-deps.sh or source $ENV_FILE"
    else
      log "preparing missing GPUI dev modules via crates/sky-app/scripts/setup-linux-deps.sh (no sudo)"
      bash "$REPO_ROOT/crates/sky-app/scripts/setup-linux-deps.sh"
      if [[ -f "$ENV_FILE" ]]; then
        # shellcheck disable=SC1090
        source "$ENV_FILE"
      fi
      still_missing=()
      for pair in \
        "xkbcommon-x11:libxkbcommon-x11-dev" \
        "xcb-randr:libxcb-randr0-dev" \
        "xcb-xfixes:libxcb-xfixes0-dev" \
        "x11-xcb:libx11-xcb-dev" \
        "xcb-xkb:libxcb-xkb-dev" \
        "xcb-shape:libxcb-shape0-dev"; do
        mod="${pair%%:*}"
        pkg="${pair##*:}"
        if ! pkg-config --exists "$mod" 2>/dev/null; then
          still_missing+=("$pkg")
        fi
      done
      if (( ${#still_missing[@]} > 0 )); then
        fail "pkg-config still missing ${still_missing[*]} after sysroot setup; see $ENV_FILE"
      fi
    fi
  else
    log "GPUI Linux dev dependencies present"
  fi

  if command -v xdotool >/dev/null 2>&1; then
    log "xdotool: $(command -v xdotool)"
  else
    warn "xdotool not found (needed for X11/XWayland typing); install e.g. sudo apt install xdotool"
  fi
  if [[ -z "${WAYLAND_DISPLAY:-}" && -z "${DISPLAY:-}" ]]; then
    warn "no WAYLAND_DISPLAY/DISPLAY set; GUI launch and portal probes need a graphical session"
  fi
else
  # macOS checks (runtime verification remains hardware-gated; see STATE.md).
  if ! command -v xcode-select >/dev/null 2>&1 || ! xcode-select -p >/dev/null 2>&1; then
    warn "Xcode not found. Install full Xcode (App Store or developer.apple.com), then:"
    warn "  sudo xcodebuild -license accept"
  elif ! xcrun --find metal >/dev/null 2>&1; then
    warn "Metal toolchain (xcrun metal) not found; install full Xcode, not only Command Line Tools"
  else
    log "Xcode / Metal toolchain present"
  fi
  log "macOS permissions needed at runtime: Microphone, Screen Recording, Accessibility (System Settings -> Privacy & Security)"
fi

# --- Build release binary ---------------------------------------------------
if [[ "$MODE" == "check" ]]; then
  log "would run: cargo build --release -p sky-app --bin sky"
elif [[ $SKIP_BUILD -eq 1 ]]; then
  log "skipping release build (--skip-build)"
else
  log "building release binary: cargo build --release -p sky-app --bin sky"
  cargo build --release -p sky-app --bin sky
fi

SKY_BIN="$REPO_ROOT/target/release/sky"
PROBE_STATUS=0

if [[ "$MODE" == "check" ]]; then
  log "would run: $SKY_BIN --probe"
elif [[ ! -x "$SKY_BIN" ]]; then
  warn "release binary not found at $SKY_BIN"
  PROBE_STATUS=1
else
  log "checking $SKY_BIN --probe"
  PROBE_OUT=""
  if command -v timeout >/dev/null 2>&1; then
    PROBE_OUT="$(timeout 20 "$SKY_BIN" --probe 2>&1)" || PROBE_STATUS=$?
  else
    PROBE_OUT="$("$SKY_BIN" --probe 2>&1)" || PROBE_STATUS=$?
  fi
  if [[ $PROBE_STATUS -eq 0 ]]; then
    log "sky --probe OK"
    printf '%s\n' "$PROBE_OUT" | sed -n '1,8p'
  else
    warn "sky --probe exited with status $PROBE_STATUS (a graphical session/portal may be required):"
    printf '%s\n' "$PROBE_OUT" | sed -n '1,8p' >&2
  fi
fi

# --- Next steps (printed only; no model downloads) -------------------------
SKY_HINT="sky"
if [[ -x "$SKY_BIN" ]]; then
  SKY_HINT="$SKY_BIN"
fi
MODEL_DIR="${SKY_MODEL_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sky/models}"

cat <<EOF

==> Next steps

1) Install / run sky
   - Run directly: $SKY_HINT
   - Linux menu entry: copy packaging/linux/sky.desktop to ~/.local/share/applications/
     and put sky on PATH (e.g. ~/.local/bin/sky); see packaging/README.md.
   - macOS bundle/signing notes: packaging/README.md.
   - Toggle the capsule from a compositor shortcut: sky --toggle

2) Download models explicitly (nothing was downloaded by this script)
   Cache root: $MODEL_DIR
   $SKY_HINT --download lfm3_vl_2b    # default linux_fast/mac profile (~1.2 GB, 2 files)
   $SKY_HINT --download qwen3_5_4b    # optional linux_bilingual profile (~3.2 GB)
   $SKY_HINT --download qwen3_vl_2b   # optional evaluation fallback (~1.8 GB)
   Files are verified against exact size + sha256 in models.toml; weights are never bundled.
EOF

if [[ -n "$LLAMA_SERVER" ]]; then
  echo "   llama-server: $LLAMA_SERVER"
else
  cat <<'EOF'
   llama-server not found: install llama.cpp or set SKY_LLAMA_SERVER=/path/to/llama-server
   (fast commands work without it; model turns/screenshot/point need it).
EOF
fi

cat <<'EOF'

3) Optional speech engines (machine-specific, env-gated, NOT bundled)
   Set SKY_SPEECH_* env vars for ASR/TTS engine programs/endpoints; see docs/setup.md
   and docs/contracts/speech.md (R-SPEECH-7). The setup helper never starts sidecars.
   Cilla Lite Persian TTS is CC-BY-NC-4.0 (personal/non-commercial; separate license for
   commercial use) and must be disclosed in the app's licenses view if configured.

4) On Linux, stop other GPU consumers before local model work (e.g. docker stop qwen38-9b-distill).
   Verify: scripts/check-docs.sh && scripts/verify.sh
EOF

if [[ $PROBE_STATUS -ne 0 ]]; then
  warn "setup finished, but sky --probe did not succeed (status $PROBE_STATUS)"
  exit 1
fi

log "setup check complete"
