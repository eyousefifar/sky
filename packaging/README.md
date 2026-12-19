# Packaging sky

Assets and packaging notes for the `sky` desktop app (working name). The repo has no
bundled model weights, no bundled `llama-server`, and no bundled speech sidecars.

| Path | Purpose |
|---|---|
| `linux/sky.desktop` | XDG desktop entry (`Exec=sky`, `Icon=sky`, Utility/Accessibility) |
| `linux/sky.svg` | Scalable app icon (`hicolor/scalable/apps/sky.svg`; matches in-app reticle mark) |
| `macos/Info.plist` | macOS `.app` bundle metadata + TCC usage strings |
| `licenses/` | Third-party model/sidecar notices and packaging obligations |
| `../scripts/setup.sh` | Reproducible dev setup helper (deps check, release build, probe, download commands) |
| `../NOTICE` | Repository-level attribution summary |

See `../docs/setup.md` for prerequisites/environment variables and
`../docs/contracts/model.md` for manifest/download/cache rules.

## Linux

Build and stage:

```bash
scripts/setup.sh                          # checks deps, builds release, probe, prints downloads
cargo build --release -p sky-app --bin sky
install -Dm755 target/release/sky "$HOME/.local/bin/sky"
install -Dm644 packaging/linux/sky.desktop "$HOME/.local/share/applications/sky.desktop"
install -Dm644 packaging/linux/sky.svg "$HOME/.local/share/icons/hicolor/scalable/apps/sky.svg"
install -Dm644 packaging/licenses/*.txt "$HOME/.local/share/doc/sky/licenses/"
```

- `sky.desktop` expects `sky` on `PATH` and an icon named `sky` in the active icon theme.
  `packaging/linux/sky.svg` installs to `hicolor/scalable/apps/sky.svg`; add raster
  PNG/ICNS exports when producing a packaged release. Optionally run
  `update-desktop-database ~/.local/share/applications` and
  `gtk-update-icon-cache ~/.local/share/icons/hicolor`.
- System packages put the binary in `/usr/bin/sky`, the desktop file in
  `/usr/share/applications/sky.desktop`, and notices in `/usr/share/doc/sky/licenses/`.
- Python sidecars and `llama-server` are **not** part of the default package.
- Model weights are never bundled; users download explicitly via
  `sky --download <model_id>` into `${SKY_MODEL_DIR:-~/.cache/sky/models}`.

## macOS

Build on a Mac with full Xcode (Metal toolchain `xcrun metal`/`metallib`):

```bash
cargo build --release -p sky-app --bin sky
APP="dist/sky.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/licenses"
cp target/release/sky "$APP/Contents/MacOS/sky"
cp packaging/macos/Info.plist "$APP/Contents/Info.plist"
cp packaging/licenses/* "$APP/Contents/Resources/licenses/"
# Optional icon: cp sky.icns "$APP/Contents/Resources/sky.icns" and add
# CFBundleIconFile/CFBundleIconName keys to Info.plist.
```

`Info.plist` details:

- `CFBundleExecutable=sky` must match `Contents/MacOS/sky`; bundle id is
  `dev.sky.copilot`, minimum macOS 14.0, `LSUIElement=true` (menu-bar/agent style, no
  Dock icon expected).
- TCC usage strings are included for Microphone, Screen Recording, Accessibility, and
  Apple Events. macOS still prompts at runtime; never bypass OS consent prompts.
  Backend runtime verification on Mac hardware is tracked in `../STATE.md`
  (`OQ-PLAT-3`).

Codesign (hardened runtime; Developer ID certificate required for distribution):

```bash
codesign --force --options runtime --timestamp \
  --sign "Developer ID Application: <Team Name> (<TEAMID>)" "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"
```

- If notarizing, submit a zip/dmg of the signed app with
  `xcrun notarytool submit sky.zip --keychain-profile <profile> --wait`, then
  `xcrun stapler staple "$APP"` and verify with `spctl --assess --type execute "$APP"`.
- Entitlements are not committed. Add an `.entitlements` file only if you enable the
  App Sandbox (microphone requires `com.apple.security.device.audio-input`;
  Accessibility/ScreenCaptureKit input control is restricted under sandboxing — test
  before choosing it). Document any entitlements used in `docs/decisions.md` via the
  shared docs owner.
- `NSScreenCaptureUsageDescription` and `NSScreenCaptureDescription` are both present
  for compatibility; confirm the key macOS reads on your deployment target.

## Sidecar discovery and license obligations

- `llama-server` discovery: `SKY_LLAMA_SERVER` env path, then `~/.local/bin`,
  `/usr/local/bin`, `PATH` (see `sky-model` supervisor; loopback only). Package does
  not ship llama.cpp binaries.
- Speech engines: configured only through `SKY_SPEECH_*` env vars (all-or-nothing
  factory; see `../docs/setup.md` and `../docs/contracts/speech.md`). Never bundled,
  never auto-started by the app without an explicit user turn.
- Model/sidecar licenses (`../packaging/licenses/`):
  - LFM3-VL-2B: LFM Open License v1.0 (free commercial use under US$10M annual
    revenue; read upstream LICENSE before redistributing weights).
  - Qwen3.5-4B / Qwen3-VL-2B / Qwen3-ASR-0.6B, Kokoro-82M, GPUI: Apache-2.0.
  - Whisper / whisper.cpp / llama.cpp / sky / Opensky attribution: MIT.
  - Cilla Lite Persian TTS: CC-BY-NC-4.0 — personal/non-commercial only; commercial
    use requires a separate license; machine-specific supervised Python sidecar; never
    bundled in the default package; must be surfaced in the app licenses view when
    configured.
  - tiny-ava v2 candidate: CC-BY-4.0 (not active; attribution required if adopted).
- Keep `../NOTICE` and `licenses/` in every distribution archive; surface license
  names and the Cilla warning in the app's Settings → About/Licenses view.
- No weights, secrets, `hf_access_token`, or sidecar venvs belong in git or release
  packages. Release binaries/packages must not hardcode user/machine paths; docs/setup and
  eval command references may show observed local paths as provenance examples, with
  environment variables/config as the portable interface.

## Validation

```bash
bash -n scripts/setup.sh crates/sky-app/scripts/setup-linux-deps.sh
python3 -c "import plistlib; plistlib.load(open('packaging/macos/Info.plist','rb')); print('plist ok')"
command -v desktop-file-validate >/dev/null && desktop-file-validate packaging/linux/sky.desktop
scripts/setup.sh --help
scripts/setup.sh --check
```
