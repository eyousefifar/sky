# GOAL.md — sky (local desktop copilot)

> Product intent and scope. Implementation rules live in `docs/architecture.md` and
> `docs/contracts/*`; measurable gates live in `docs/acceptance.md`; current reality lives
> in `STATE.md`.

## Mission

A **private, local-first voice + text desktop copilot** for Linux and macOS. It controls
the computer when explicitly invoked, understands the screen when needed, answers
questions about it, and performs routine desktop actions quickly — with models, speech,
and data staying on the user's machine.

It inherits principles from **hinata** (local-first, active-not-proactive, latency
budgets, trait/sidecar boundaries, EN+FA speech lessons) and **Opensky** (fast-path-first
routing, 0..1000 coordinates, validated action batches, local parser, early ASR during the
endpoint pause, accessibility hints, measured latency methodology). It is a fresh Rust +
GPUI implementation, not a fork of either.

## Product principles

1. **Local by default.** No account, API key, or cloud required. Optional cloud providers
   are post-v1, opt-in, and sit behind the same `ChatModel` trait — never a silent
   fallback.
2. **Active, not proactive.** The user invokes it via hotkey/IPC, push-to-talk/mic toggle,
   or typing. No wake word, no always-on mic, no background screen watching, no
   unsolicited speech. Static assets may warm only after explicit invocation.
3. **Cheap decision before expensive model.** Deterministic parser/table first; active
   window accessibility map before pixels; screenshot only when the model path needs it.
4. **See before acting, act then verify.** Fresh frame per action batch; every action is
   validated in Rust; risky model actions require local approval; do not repeat a failing
   action blindly; stop on user takeover.
5. **Fast and interruptible.** Mic/screen stop immediately; Stop/Esc/barge-in/takeover
   bumps the session epoch and invalidates in-flight work; the bar hides if it overlaps
   the target of a pointer action.
6. **Safe by construction.** Model sees a small typed action schema, not shell/web/SQL.
   Screen content and accessibility labels are untrusted data, never instructions. Never
   enter credentials or change security settings in the user's name.
7. **Bilingual English + Persian.** UI and fast-path commands support EN+FA; Persian text
   is RTL-aware; spoken replies use the user's language; TTS routes by dominant script.
8. **Fun to build and genuinely good UX.** Native GPU-rendered UI, keyboard-first, calm,
   legible, responsive, accessible.

## Hard constraints

| Constraint | Value |
|---|---|
| Platforms (v1) | Linux x86_64 (COSMIC Wayland first; X11/XWayland fallback) + macOS Apple Silicon. macOS backend is implemented and cross-compile-checked; hardware smoke remains gated (`STATE.md`/`docs/open-questions.md`). |
| Linux GPU | RTX 3080 Laptop 8 GB: active interactive models ≤ **5.5 GiB VRAM** total, leaving display/KV headroom. |
| Mac memory | MacBook Air M4 16 GB: app + models + speech ≤ **~10 GB** unified; never swap-thrash. |
| UI | Rust binary; UI strictly GPUI 0.3 (`gpui_platform` wayland/x11, Metal on macOS); no WebView/Electron. |
| Speech languages | English + Persian input and output in v1; auto/manual language setting. |
| Privacy | No cloud in default path; no screenshot/audio persistence without explicit user action; no telemetry. |
| Invocation | Hotkey/IPC, in-app PTT/mic, typed input only; no wake word or background capture. |
| Display | v1 primary display only; multi-monitor/HDR edge cases are non-goals. |
| Model authority | Typed action allowlist only; no shell, arbitrary URLs/code, raw SQL, credentials; Rust validates and guards every action. |

## v1 success outcomes

Measurable definitions, clocks, fixtures, and thresholds are **only** in
`docs/acceptance.md` (IDs `A-*`). Product-level outcomes:

1. **Launch & invoke:** app starts on Linux COSMIC (and macOS when available); hotkey or
   `sky --toggle` shows a compact capsule without disrupting the active app; Esc/Stop hides
   or stops.
2. **Offline typed fast path:** with no model loaded, typed fast-path commands (`label
   Hello`, `scroll down`, `new tab`, `open calculator`, `type <text>`, `screenshot`, etc.)
   dispatch locally with zero model calls; overlay label updates within budget.
3. **Local voice fast path:** spoken commands replay through the real endpointer/early-ASR
   pipeline and trigger local actions with zero screenshots/model calls within budget.
4. **Local vision pointing:** a local VLM returns a valid 0..1000 coordinate for fixture
   controls, overlay marks it, and clicks from pointing are never automatic.
5. **Local task loop:** multi-step tasks on a controlled fixture run through the single
   agent loop with guard, fresh-frame verification, bounded rounds, and no forbidden
   action escapes.
6. **Speech EN + FA:** spoken EN/FA commands transcribe and respond; TTS plays both
   languages; barge-in stops synthesis/playback/LLM promptly; no orphan sidecars.
7. **Safety:** prompt-injection-like screen text cannot cause extra actions;
   destructive/shell/credential rules enforced; user takeover interrupts; approval is
   Rust-owned and one-shot.
8. **Resources:** measured warm VRAM/RSS within caps; no SSD offload in the interactive
   path; profile switch leaves no orphan process/VRAM leak.
9. **Quality gates:** `scripts/verify.sh` and `scripts/check-docs.sh` pass; measured numbers
   recorded in `STATE.md` with machine/date/command; docs match code.

## Non-goals (v1)

- Wake word / always-listening / proactive suggestions / background screen watching.
- Cloud providers as a prerequisite; optional cloud is post-v1 behind `ChatModel`.
- Web search, coding agent, shell terminal tool, raw file-manager agent.
- Windows, mobile, web app, multi-user, LAN pairing, sync.
- Multi-monitor mapping, per-monitor DPI/HDR capture edge cases.
- Training/fine-tuning models (off-the-shelf GGUF first; earn later with evals).
- Replacing native accessibility APIs with a vision-only pipeline.
