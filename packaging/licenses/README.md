# Third-party notices for sky packages

Informational license notices for components referenced by sky. The app code is
MIT (see `../../Cargo.toml` and `../../NOTICE`). Model weights and optional
sidecar assets are **not bundled** in the repository or default package; they
are downloaded or configured separately by the user.

| File | Component | License / obligation |
|---|---|---|
| `MIT-NOTICES.txt` | sky app, Opensky and Freefall attribution, Whisper, whisper.cpp, llama.cpp | MIT: include copyright + permission notice |
| `freefall-MIT.txt` | Freefall-adapted X11/XInput2 user-input monitor + KillSwitch/InputArbiter | MIT: include copyright + permission notice + changes note |
| `Apache-2.0-NOTICE.txt` | Qwen models, Kokoro-82M, GPUI/gpui_platform | Apache-2.0: include license text + NOTICE/attribution |
| `LFM-Open-License-v1.0-NOTICE.txt` | LFM3-VL-2B (default profile model) | LFM Open License v1.0; verify terms before redistributing weights |
| `Cilla-CC-BY-NC-4.0-WARNING.txt` | Cilla Lite Persian TTS sidecar | CC-BY-NC-4.0: personal/non-commercial only; surface warning in UI |
| `tiny-ava-CC-BY-4.0-NOTE.txt` | tiny-ava v2 candidate TTS (not active) | CC-BY-4.0: attribution if adopted/bundled |

## Packaging obligations

- Ship this directory with the app: macOS `sky.app/Contents/Resources/licenses/`,
  Linux `/usr/share/doc/sky/licenses/` or an equivalent `share/sky/licenses/` path.
- Keep `NOTICE` at the repository root and in distribution archives.
- Do not ship model weights, `llama-server`, or the Cilla sidecar venv/model in
  the default package. If a distributor bundles them, they take on the upstream
  license obligations (including the LFM revenue threshold and Cilla
  non-commercial restriction) and must update `NOTICE`/license screen copy.
- Show license names and the Cilla non-commercial warning in the app's
  Settings → About/Licenses screen (owned by `sky-app`; see `docs/ux.md`).
- These notices are summaries, not legal advice; retain the full upstream
  license texts in release artifacts where required.
