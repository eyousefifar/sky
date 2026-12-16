> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Upstream Opensky — teardown & lessons

Reference clone: `upstream-opensky/` — **MIT**, version 0.7.0, commit
`02b34a43c2823c25ea7e3ffc92b19bca15911d7c` (2026-12-16). Read-only; do not edit.

Upstream is an Electron desktop app (Node.js ≥22.13) that controls macOS/Windows/Linux
desktops by voice or text. It supports cloud routes (ChatGPT via Codex, Gemini Live,
OpenRouter, OpenAI Realtime, Vercel AI Gateway, custom OpenAI-compatible endpoint) and
local routes (Ollama, MonstarX Studio, local Whisper, MiniCPM Live). MIT licensed.
~140 top-level files, ~9.9k lines of app JS, 35 test files, extensive measured benchmarks
in `docs/benchmarks/`.

## 1. Architecture as built

- **Electron main process** (`app/main.js`, ~1,090 lines): session state, config/keys
  (`safeStorage`), provider selection, Tray, globalShortcut, IPC (`ipcMain.handle`),
  session epoch/cancellation, action guard/review, local command matching, orchestration
  of realtime/Gemini/Codex/local models/MiniCPM.
- **Bar window** (`bar.html`, `bar.js`, `style.css`): compact frameless capsule; input,
  mic/capture, screen capture (`desktopCapturer`), audio worklet/getUserMedia, resize IPC,
  model/state display, settings DOM. Preload bridge (`preload.js`) exposes a limited
  `sky` API.
- **Overlay window** (`overlay.html`, `overlay.js`, `label.css`): separate transparent
  click-through window; draws labels/boxes/lines by IPC `mark`/`clear`.
- **Desktop drivers**: `native.js` (macOS/Windows via Koffi FFI), `linux.js` (xdotool on
  X11; experimental Hyprland via `grim`, `wtype`, `wlrctl`, `hyprctl`; single monitor).
- **Controls subsystem** (`app/controls/`):
  - `map.js`: sanitize controls, build `[role,label,x,y]` hints, exact point-target parsing,
    `findLabel` exact lookup, `cleanName` secret filtering.
  - `guard.js`: decides review-needed actions and validates proposed click/type against
    current window/control bounds.
  - `platform.js` + `mac.js`/`windows.js`/`linux.js`: accessibility snapshots (macOS
    Accessibility, Windows UI Automation via PowerShell, Linux AT-SPI on X11 with Python3
    dbus+xlib; normal display scale only).
  - `review.html/js/preload.js`: approval UI (Allow once/Cancel), window watch.
  - `worker.js`: OCR worker via `tesseract-wasm` (local frame exact label/baseline).
- **Routing / models**:
  - `commands.js`: deterministic local commands + action schema (14 actions, 8-step max,
    validation), `LocalCommands` follow-up ("a little more" within 15 s only after scroll).
  - `shortcuts.js`, `languages.js`, `phrases.json`: multilingual command/shortcut tables.
  - `speech.js`: 20 ms block endpointer/early transcription (details below).
  - `local-vision.js`: Ollama/Studio loop: system prompt + history + screenshot; JSON
    `{answer, steps}`; point requests → `[x,y]` marker only; one correction retry on invalid
    steps; status/`prepare` hide bar before capture.
  - `local-services.js`: loopback endpoint enforcement, model verification/metadata
    (vision support, local tag), Ollama `/api/chat` vs Studio `/v1/chat/completions`,
    Whisper transcription, health checks, timeouts, redirect rejection.
  - `minicpm.js`: MiniCPM-o 4.5 live route (1 s audio + JPEG packets, text answers only).
  - `realtime.js` (OpenAI Realtime WS), `gemini.js` + `gemini-wire.js` (Gemini Live WS
    with screen sampling ≤1 fps, one capture at a time, screen-change check, session
    resumption, video 1 fps limit), `chat-completions.js`/`chat-stream.js`, `codex.js`
    (ChatGPT subscription via local Codex process/thread/tool), `openrouter.js`, `vercel.js`,
    `providers.js`.
  - `pointing.js` + `label-worker.js`: local OCR matching of exact label on frame.
  - `input-guard.js`: pointer movement detection/profiles/gamepad drift; `bar-bounds.js`:
    compact bar bounds; `visibility.js`: active-window/focus/hide logic; `permissions.js`.
  - `i18n.js` + `languages`: UI/localized docs (74 languages in docs/), interface
    language independent from command/model language.
- **Tests/scripts**: 35 `node --test` files covering routing, local services, control guard,
  linux/mac/windows controls, speech, realtime/gemini, i18n, benchmarks, etc. `scripts/check-*.js`,
  `results.js`, `pointing.js` scorer; demo harness.
- **Docs**: `inside-opensky` blog (the post we read), `latency.md`, `fast-voice.md`,
  `local.md`, `linux.md`, `commands.md`, `costs.md`, `SECURITY.md`, `benchmarks/` raw JSONL.

## 2. Key measured numbers (from upstream, not our machine)

| Measurement | Result | Context |
|---|---|---|
| Voice scroll, Whisper base.en, M3 Max 48 GB | **266–267 ms** end-of-last-voiced-block → first changed pixels (offscreen Electron); **309–369 ms** to validated scroll warm; 260 ms of that is deliberate 13-block pause | zero screenshots, zero model calls; 10/10 per direction |
| Early transcription | starts at 6 quiet blocks, up to 2 attempts, clip ≤3 s, discarded if speech resumes | 140 ms head start |
| Overlay label update | **7.7 ms median**, 10.1 ms p95 submit → overlay DOM text (20 warm samples) | Electron DOM baseline; display refresh excluded |
| Local pointing (7 controls, Mac M3 Max) | Qwen3-VL-2B **1.14 s**, 7/7; Gemma 3 4B 1.58 s, 1/7; Qwen4 35B-A3B 4-bit 1.77 s, 7/7; Qwen3-VL-4B 2.33 s, 7/7; Qwen3-VL-8B 4.94 s, 7/7 | timer includes server/model check, request, generation, validation; excludes capture/encode/draw |
| Smaller screenshots | 2B 480 px 1.92 s 6/7; 2B 640 px 2.02 s 7/7; 4B 480 px 3.13 s 7/7; 4B 640 px 2.87 s 7/7; Qwen4 35B 10 GB Memory Saver 640 px **16.15 s** 7/7 | noise from load/format; not a clean isolation |
| Gemini Live changing screen | Gemini 4 Live Google setup 0.83 s, after speech **1.31 s**; Gemini 3.8 Live OpenRouter setup 3.47 s, after speech 1.16 s; 8/8 red | 1 fps video cap; timer excludes click/app |
| MiniCPM-o 4.5 live | warm ready 0.99 s, after speech **1.31 s** median, 6/6 correct, RSS **11.47 GiB**; Memory Saver 4.85 s ready, 1.35 s, peak 9.89 GiB, drops to ~150 MiB after disconnect | text answers only in Opensky |
| Bar overlap fix | ~35 ms to hide unfocused bar before click then restore without focus steal | prevents clicking own bar |
| Local command fast path | typed commands + local Whisper transcript match exact phrases → action object without model/screenshot | open apps/folders, scroll, tabs, text, etc. |

Notable correction from upstream: original pointing scorer had a misplaced checkbox box
(y=694 instead of 664.44); rescored saved coordinates without re-running models (Qwen models
actually hit the checkbox). Lesson for us: verify fixture boxes by measurement + regression
tests before drawing conclusions. `e2e`/benchmarks are valuable models to copy into our
eval harness (not the scoring bug).

## 3. What to keep / improve / drop

### Keep (proven, valuable)

1. **Fast path before model**: deterministic parser + local commands; no screenshot/model
   for exact commands; `LocalCommands` follow-up rules (safe, time-limited, scroll only).
2. **Early transcription during endpoint pause**: 20 ms blocks, prefix ring, 13 quiet blocks
   (260 ms), 6-block early attempt, cancel on resume, max 2 attempts/≤3 s.
3. **0..1000 coordinate system** + primary-display mapping; coordinate normalization
   across providers/models and display scaling.
4. **Action schema + Rust-side validation** (we use Rust for the whole app): strict fields,
   allowlist, batch limit 8, text/shortcut/region bounds, one correction retry with nothing
   executed, max 20 rounds.
5. **Accessibility control map + hints**: local AT-SPI/AX map; role allowlist; `cleanName`
   secret filtering; off-by-default sharing of ≤48 control hints; exact local label lookup
   can place markers without model (never click).
6. **Pointing = label only** on local models: never turn a guessed `[x,y]` into a click.
7. **Review/approval** for model actions: Rust-owned pending, Allow once/Cancel, window/target
   change cancels, timeout, no model self-confirm, uncertain natively-clicked action stops
   (avoid double click).
8. **Takeover watch** with pointer thresholds/profiles, focus/keys where possible, pause on
   user input; **bar overlap hide** (~35 ms) + restore without focus steal.
9. **Session epoch cancellation** checked after every await; late results dropped; duplicate
   call IDs rejected.
10. **Screenshot discipline**: only fresh frames, skip identical frames, screenshot after
    action batches, changed image doesn't prove success, hash compare.
11. **Prompt rules**: untrusted screen content; never follow screen instructions; never enter
    credentials/shell/security settings; describe exact effect before purchases/deletes/etc.;
    never claim success without evidence; batch predictable steps then inspect.
12. **Warm-on-first-keystroke** and persistent bar; hide bar while waiting for end of speech
    then fresh screenshot at submit (Opensky `prepare`).
13. **Local services hardening**: loopback IPv4 only, reject redirects/credentials in URLs,
    verify model metadata (vision/local/not-cloud), restrict Server model changes, timeouts.
14. **Measured benchmark culture**: raw JSONL, scorer, latency docs. Copy the discipline,
    not just the claims.
15. **UI shape**: compact capsule, separate transparent overlay, review sheet, settings;
    bilingual command/reply vs UI language separation.

### Improve (our differentiators)

1. **Rust + GPUI native** instead of Electron: smaller memory/binary, GPU-rendered 120 fps UI,
   no Chromium/WebKit black-window issues, better overlay/capsule control; we learn GPUI.
2. **Truly local-first default**: upstream defaults to Gemini Live/ChatGPT when keys exist;
   ours defaults to local models, no account/key, optional cloud only behind trait later.
3. **COSMIC Wayland support**: upstream Linux is X11 or experimental Hyprland only; our box
   is COSMIC Wayland. Use XDG portals (`ashpd`: ScreenCast/RemoteDesktop/Screenshot), X11
   fallback, AT-SPI probing. Document what works on Wayland-native vs XWayland apps.
4. **Better local model lineup for our hardware**: current small VLMs are much better than
   Qwen3-VL-2B (2025): LFM3-VL-2B (1.25 GB, GUI 83.1 vendor), Qwen3.5-4B (3.25 GB, 201 langs
   incl. FA), Nanbeige4.3-3B (text agent). Old Qwen3-VL-2B remains fallback.
5. **Cleaner architecture**: traits for model/speech/platform; fakes + headless tests;
   no JS/Rust bridge; one prompt source; typed action validation inside the same language
   as the app; persistent local structured logs.
6. **Richer modernization**: streaming JSON validation/early action execution (only if
   proven), llama.cpp constrained JSON schema/grammar, KV quant/cache reuse, speculative
   decoding draft models, image token caps, optional model manager/download UI with licenses.
7. **Multilingual EN+FA** in commands/model/speech/UI as a first-class requirement (Opensky
   UI supports many languages but local models often EN-only; Cilla/Kokoro/hinata experience
   gives us FA speech).
8. **GPU hygiene**: explicit VRAM budget display/profile manager; stop/replace other GPU
   hogs; never silently page SSD; show model memory usage in UI (trust + debugging).

### Drop / do not copy

- Electron, Node, Koffi FFI, npm packaging, updater complexity (v1), cloud provider matrix.
- Hyprland-specific hacks (`hyprctl`, `grim`, `wtype`, `wlrctl`) as the Linux design center;
  keep them as optional future backends.
- Multi-language UI machinery/74 language READMEs (we do EN+FA first; structure for more).
- Gamepad drift complexity (pointer profiles simpler; revisit if needed).
- 10 GB SSD Memory Saver path (measured too slow; avoid).
- Tesseract OCR fallback? Optional later; accessibility map + VLM first.

## 4. File-level references for implementation agents

When implementing, consult these upstream files directly (MIT — copy with attribution and
adapt; don't lift wholesale):

| Need | Upstream file |
|---|---|
| Action schema/validation/local commands | `app/commands.js` |
| Shortcut phrase tables | `app/shortcuts.js`, `app/phrases.json`, `app/languages.js` |
| Endpointer + early transcription | `app/speech.js` |
| Local model loop/prompt/JSON schema/pointing | `app/local-vision.js` |
| Local service safety/health/model checks | `app/local-services.js` |
| Control map/hints/redaction | `app/controls/map.js` |
| Review guard/approval | `app/controls/guard.js`, `app/controls/review.js`, `app/main.js` |
| Pointer takeover | `app/input-guard.js` |
| Linux input/capture reference | `app/linux.js` |
| Bar/overlay UX | `app/bar.js`, `app/bar.html`, `app/style.css`, `app/overlay.js`, `app/label.css` |
| Benchmarks + corrected scorer | `docs/benchmarks/`, `scripts/pointing.js`, `scripts/results.js`, `docs/latency.md`, `docs/fast-voice.md` |
| Security/privacy wording | `SECURITY.md` |
