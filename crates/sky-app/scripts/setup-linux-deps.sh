#!/usr/bin/env bash
# Reproducible GPUI 0.3 Linux build environment without root.
#
# On Pop!_OS / Ubuntu, GPUI 0.3 needs these dev packages whose runtime libs are
# already present:
#   libxkbcommon-x11-dev libxcb-randr0-dev libxcb-xfixes0-dev libx11-xcb-dev
#   (plus pkg-config transitive requires: libxcb-xkb-dev libxcb-shape0-dev)
#
# This script downloads the .deb files with `apt-get download` (no sudo),
# extracts them into ~/.local/sky-sysroot, repairs the unversioned .so symlinks
# to point at the installed runtime libraries, and writes an env file.
#
# Usage:
#   crates/sky-app/scripts/setup-linux-deps.sh              # set up + print usage
#   crates/sky-app/scripts/setup-linux-deps.sh --print-env  # setup + print exports
#   eval "$(crates/sky-app/scripts/setup-linux-deps.sh --print-env)"
#   source "$HOME/.local/sky-sysroot/env.sh"
#   cargo check -p sky-app
#
# Also requires rustc >= 1.100 for GPUI 0.3.0 (str::trim_prefix_suffix);
# run `rustup update stable` if the active toolchain is older.
set -euo pipefail

SYSROOT="${SKY_SYSROOT:-$HOME/.local/sky-sysroot}"
PRINT_ENV=0
if [[ "${1:-}" == "--print-env" ]]; then
  PRINT_ENV=1
fi

# Debian/Ubuntu multiarch libdir (e.g. x86_64-linux-gnu, aarch64-linux-gnu).
MULTIARCH=""
if command -v dpkg-architecture >/dev/null 2>&1; then
  MULTIARCH="$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || true)"
fi
if [[ -z "$MULTIARCH" ]]; then
  for d in /usr/lib/*-linux-gnu; do
    if [[ -d "$d" ]]; then
      MULTIARCH="$(basename "$d")"
      break
    fi
  done
fi
if [[ -z "$MULTIARCH" ]]; then
  echo "error: could not determine multiarch lib directory" >&2
  exit 1
fi
SYS_LIBDIR="/usr/lib/$MULTIARCH"
SYSROOT_LIBDIR="$SYSROOT/usr/lib/$MULTIARCH"

# 1. Rust toolchain check (GPUI 0.3.0 uses str::trim_prefix_suffix).
if command -v rustc >/dev/null 2>&1; then
  RUSTC_VER="$(rustc --version | awk '{print $2}')"
  if [[ "$(printf '%s\n' "1.100.0" "$RUSTC_VER" | sort -V | head -n1)" != "1.100.0" ]]; then
    echo "error: rustc $RUSTC_VER is too old for gpui 0.3.0 (need >= 1.100)." >&2
    echo "       Run: rustup update stable" >&2
    exit 1
  fi
else
  echo "warning: rustc not found in PATH" >&2
fi

# 2. Base dev packages expected to already be present.
missing_base=()
check_pc() {
  local module="$1" pkg="$2"
  if ! pkg-config --exists "$module" 2>/dev/null && [[ ! -f "$SYSROOT_LIBDIR/pkgconfig/$module.pc" ]]; then
    missing_base+=("$pkg")
  fi
}
check_pc wayland-client libwayland-dev
check_pc xkbcommon libxkbcommon-dev
check_pc fontconfig libfontconfig-dev
check_pc xcb libxcb1-dev
check_pc x11 libx11-dev
if [[ ${#missing_base[@]} -gt 0 ]]; then
  cat >&2 <<EOF
error: missing base dev packages: ${missing_base[*]}
Install them with: sudo apt install build-essential pkg-config ${missing_base[*]} libvulkan1 mesa-vulkan-drivers
EOF
  exit 1
fi

# 3. Download + extract the missing -dev packages into the sysroot.
PACKAGES=(
  libxkbcommon-x11-dev
  libxcb-randr0-dev
  libxcb-xfixes0-dev
  libx11-xcb-dev
  libxcb-xkb-dev
  libxcb-shape0-dev
)

mkdir -p "$SYSROOT_LIBDIR"
DEB_DIR="$SYSROOT/debs"
mkdir -p "$DEB_DIR"

needs_download=0
for pkg in "${PACKAGES[@]}"; do
  if [[ ! -f "$DEB_DIR/.installed-$pkg" ]]; then
    needs_download=1
  fi
done

if [[ $needs_download -eq 1 ]]; then
  if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "error: apt-get and dpkg-deb are required to fetch the -dev packages" >&2
    exit 1
  fi
  tmpdir="$(mktemp -d)"
  trap 'rm -rf "$tmpdir"' EXIT
  (cd "$tmpdir" && apt-get download "${PACKAGES[@]}")
  for pkg in "${PACKAGES[@]}"; do
    if [[ -f "$DEB_DIR/.installed-$pkg" ]]; then
      continue
    fi
    deb="$(ls "$tmpdir"/${pkg}_*.deb 2>/dev/null | head -n1 || true)"
    if [[ -z "$deb" ]]; then
      echo "error: apt-get download did not produce a .deb for $pkg" >&2
      exit 1
    fi
    dpkg-deb -x "$deb" "$SYSROOT"
    cp "$deb" "$DEB_DIR/" 2>/dev/null || true
    touch "$DEB_DIR/.installed-$pkg"
  done
fi

# 4. Repair unversioned .so symlinks: extracted -dev packages link to
#    libfoo.so.1.2.3 relative names that live in the system runtime libdir,
#    not inside the sysroot. Point them at the system libraries.
shopt -s nullglob
for link in "$SYSROOT_LIBDIR"/*.so; do
  if [[ -L "$link" ]]; then
    target="$(readlink "$link")"
    if [[ "$target" != /* ]] && [[ ! -e "$SYSROOT_LIBDIR/$target" && -e "$SYS_LIBDIR/$target" ]]; then
      ln -sfn "$SYS_LIBDIR/$target" "$link"
    fi
  fi
done
shopt -u nullglob

# 5. Verify pkg-config can find everything via the sysroot.
export PKG_CONFIG_PATH="$SYSROOT_LIBDIR/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export LIBRARY_PATH="$SYSROOT_LIBDIR${LIBRARY_PATH:+:$LIBRARY_PATH}"
export C_INCLUDE_PATH="$SYSROOT/usr/include${C_INCLUDE_PATH:+:$C_INCLUDE_PATH}"

for module in xkbcommon-x11 xcb-randr xcb-xfixes x11-xcb xcb-xkb xcb-shape; do
  if ! pkg-config --exists "$module"; then
    echo "error: pkg-config still cannot find $module after sysroot setup" >&2
    exit 1
  fi
done

# 6. Persist env for future shells.
ENV_FILE="$SYSROOT/env.sh"
cat > "$ENV_FILE" <<EOF
# Generated by sky-app/scripts/setup-linux-deps.sh
export PKG_CONFIG_PATH="$SYSROOT_LIBDIR/pkgconfig\${PKG_CONFIG_PATH:+:\$PKG_CONFIG_PATH}"
export LIBRARY_PATH="$SYSROOT_LIBDIR\${LIBRARY_PATH:+:\$LIBRARY_PATH}"
export C_INCLUDE_PATH="$SYSROOT/usr/include\${C_INCLUDE_PATH:+:\$C_INCLUDE_PATH}"
EOF

if [[ $PRINT_ENV -eq 1 ]]; then
  cat "$ENV_FILE"
  exit 0
fi

echo "Linux GPUI build deps are ready in $SYSROOT"
echo "Wrote $ENV_FILE"
echo
echo "Next:"
echo "  source \"$ENV_FILE\""
echo "  cargo check -p sky-app"
echo "  cargo test -p sky-app --features test-support"
