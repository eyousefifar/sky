# UX & UI contract

Observable behavior for the GPUI app. Visual direction is a guide; state, keyboard,
focus, clipboard/copy, and accessibility rules are normative. Latency gates live in
`docs/acceptance.md`; implementation status in `STATE.md`.

## Surfaces

1. **Capsule bar** (`ViewMode::Bar`, ~380 px compact / expands for answer/review):
   - **Idle/Text:** drag handle/logo, text input with localized placeholder, mic button,
     send/run button; quiet model chip ("Local · <profile>" / offline). History Up/Down
     when input empty.
   - **Listening:** waveform/mic level + "Listening…" + Stop; Esc stops capture.
   - **Thinking/Working:** honest status ("Transcribing…", "Looking at your screen…",
     "Thinking locally…", "Opening…"); Stop always reachable.
   - **Answer:** 1–3 lines/scrollable answer, read-aloud state, dismiss; returns to input.
   - **Review/approval:** focused sheet/expanded bar shows action summary (e.g. Click
     **Save** in <window/app>?, Type "…", Copy region), **Allow once** and **Cancel**;
     Enter activates focused choice, Esc cancels; timeout 45 s cancels; model cannot
     bypass. Keyboard focus trap; accessible names/roles.
   - **Error/offline:** inline actionable message ("Local model offline — fast commands
     still work", permission needed); never fake success or block the bar.
   - **Paused:** "Paused · you took control" (re-invoke/Stop; no silent resume).
2. **Overlay:** separate transparent, click-through window on primary display; renders
   labels/boxes/lines/point markers, RTL-aware text, edge-clamped pills; never accepts
   mouse/keyboard; marks dismiss on timeout (`OVERLAY_TTL = 4 s`), next command, Stop, or turn reset;
   overlay itself excluded from model screenshots where possible (capture before draw).
3. **Settings view** (`ViewMode::Settings`): profile picker from `models.toml` with
   license/size/status, download/load/stop actions; speech language Auto/EN/FA + engine/TTS
   status; permissions checklist; pointer sensitivity; share-control-names toggle (default
   off); privacy table/who sees what; logs toggle/clear; appearance system/light/dark;
   reduced motion; about/licenses. Keyboard navigable rows, Esc back.
4. **Onboarding** (`ViewMode::Onboarding`, first run, skippable offline): welcome/privacy
   ("Local by default, no account"), permissions checklist with OS-specific guidance,
   model setup (recommended profile/download or skip to local commands only), finish with
   test commands (`label Hello`, `scroll down`, `point to …`).

## State rules

- Capture/mic state and UI phase are explicit enums; no boolean soup.
  - `BarPhase`: `Idle | Listening | Thinking | Answer | Error | Paused`.
  - `ViewMode`: `Bar | Settings | Onboarding`.
  - Review is a separate pending-approval state (`ReviewState`) over the bar.
  - "Acting/Speaking" details are status text/substates, not required separate phases.
- Every state has a deterministic exit: Stop/Esc cancels current turn and clears pending
  review/overlay; second Esc within `DOUBLE_ESC_WINDOW = 1 s` hides the capsule; new turn
  resets stale errors.
- Fast-path `label`/draw commands update overlay even with no model loaded; model route
  failures never erase an already-shown honest error or execute stale actions.
- No background indicator when idle; no badge nagging; no unsolicited speech.

## Focus & window behavior

- Explicit invocation (hotkey/CLI/PTT/click) may show and focus the capsule input so the
  user can type/approve immediately; it must not flicker or leave the previous app in a
  broken state. On hide/submit/complete, restore focus to the prior app when safe.
- Pointer-only/overlap hide/restore must not steal keyboard focus; bar hides if it covers
  the target of a pointer action and restores without focus flicker.
- Drag by handle moves window; position persisted (`window_x/y`). Window is frameless,
  transparent-capable, not always-on-top above lock/security prompts.
- Overlay is always click-through; bar never intercepts keys meant for a focused review
  sheet outside it.

## Keyboard map

| Input | Action |
|---|---|
| Global hotkey/compositor shortcut → `sky --toggle` | Show/hide capsule (does not start mic) |
| In-app PTT/mic button | Start/stop voice capture (mic stops on release/Stop/Esc) |
| Type + Enter | Submit text turn (fast path/model) |
| Esc | Cancel/stop current turn/pending review; when idle/clear, second Esc within ~1 s hides |
| Enter on review (Allow once focused) | Approve once |
| Esc on review | Cancel pending action |
| Up/Down in empty input | Local history recall |
| Cmd/Ctrl+, (where GPUI action available) | Open settings |
| Stop button (bar/tray/CLI `--stop`) | Bump session epoch, stop capture/model/TTS, clear pending |

## Bilingual, RTL, accessibility

- UI strings support EN+FA; user-facing text localized (no hard-coded English-only
  controls); Persian text RTL-aware in input/answer/label; layout flips sensibly; ZWNJ
  preserved; script-aware TTS routing (Persian→FA engine, Latin/English→EN).
- Every control has AccessKit role/label, tab stop, visible focus ring; keyboard-only
  operation for all surfaces; reduced-motion setting respected; contrast/high contrast.
- Voice: language setting Auto/EN/FA controls ASR lock, prompt reply language, TTS routing.

## Copy & tone

Short, concrete, calm, no anthropomorphic fluff/exclamation marks. Examples:
- Placeholder: "Ask or command…" / "بپرسید یا فرمان دهید…"
- States: "Listening…", "Transcribing…", "Looking at your screen…", "Thinking locally…",
  "Waiting for your approval…", "Done", "Stopped", "Paused · you took control"
- Review: "Click **Save** in Writer?" + window/app subline; buttons "Allow once"/"Cancel"
- Errors: "Local model is offline. Start it in Settings, or use keyboard commands like
  \"scroll down\"."; "Screen capture permission is off — open System Settings → Privacy &
  Security → Screen Recording."
- Privacy: "Everything runs on this computer by default. We don't send your screen, voice,
  or requests anywhere. Downloads fetch model files from Hugging Face only when you click
  Download."

## Visual direction

Calm native utility anchored to sky's own reticle identity (matching
`docs/assets/readme/{dark,light}.svg`; `D-018`), not "AI neon": warm ink grounds in dark
mode, warm paper in light mode; flat surfaces separated by tone steps + 1px borders (no
blue gradients, glows or blur panels); solar-amber primary accent with deep-ink text and
tidal-teal secondary for listening/online/focus/overlay reticle; coral-red reserved for
Stop/destructive and error panels; warning amber for paused/offline/approval emphasis.
Capsule radius 20 px, inner controls 8–12 px, width 380 px (compact 64 px, expanded 132 px);
brand mark is a squircle tile with a teal ring + amber center dot; custom flat primitives
for mic/sliders/stop/arrow (no platform-dependent gear/emoji glyphs); switches render real
toggle pills; review is a soft-amber bordered panel with Allow once/Cancel buttons; answer
is a recessed card with a teal side rail; overlay labels are dark pills with an amber rim
and a teal-ring/amber-dot point reticle. System UI typography 14 px body, 10.5–13 px meta,
18–20 px headings; Vazirmatn fallback for Persian when bundled. Motion <150 ms ease-out,
waveform from RMS, thinking subtle dots/pulse, respects reduced motion. 4/8 px spacing grid;
readable over bright/dark backgrounds.

## Visual QA checklist

- Light/dark screenshots on COSMIC (and macOS when available), no clipped text; Persian
  sample text in input/answer/label/settings looks correctly shaped/RTL.
- Captured states: idle, listening, thinking, answer, review, error, paused; settings and
  onboarding screens.
- Overlay labels edge-clamp, wrap, remain readable on light/dark content, click through.
- Focus ring visible on every interactive control; keyboard-only path works; AccessKit
  roles/labels present; reduced motion doesn't break status/waveform.
- Stop hit target ≥28×28 px; bar overlap hides/restores without focus flicker; no black
  window/focus steal regressions.
