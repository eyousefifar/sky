> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Prior art — hinata retrospective + related projects

## 1. Hinata retrospective (retired project, `/home/sixpath/Codes/hinata`)

Hinata was a local, active voice assistant for tasks/events/memories/alarms/focus on
macOS + Linux: **Tauri 2 (Rust) + React 19 + TypeScript + MobX 7 + Vite**, sidecars for
Whisper (faster-whisper), Kokoro (MLX/Kokoros), Cilla Lite (Persian), SQLite day store,
rig agent loop over local llama.cpp (Qwen3.8-9B distil on this box / sixpath). It worked
and was heavily documented (GOAL/STATE/TODO/ADRs/research). The user has decided to toss
the project aside and build this desktop copilot; **do not delete or modify hinata**.
Carry forward the lessons, not the code/product.

### What we learned (keep)

1. **Active, not proactive** (hinata ADR-016). Hotkey/PTT only; no wake word, no always-on
   mic, no unsolicited speech. Wake word attempts failed and were reverted. Alarms/timers
   user-set only. This is a hard constraint in `GOAL.md` / ADR-004.
2. **Latency budgets & measuring**: ≤2.5 s median end-of-speech → first spoken word;
   documented stage timings (selftest 4359 ms total breakdown). Keep measuring each stage.
3. **Engines are traits; tests use fakes**; one turn pipeline; one prompt source; docs synced
   with code; ADRs for choices; stage ladder with acceptance criteria. We reuse this
   documentation/engineering shape (GOAL/STATE/TODO/AGENTS/ADRs).
4. **Sidecar supervision**: warm JSON-line Python sidecars (Kokoro/Cilla/Whisper) with
   timeout, respawn, child kill on timeout, no lock held across waits; for us prefer
   Rust/GGUF/ONNX in-process where possible, but keep the supervised-sidecar pattern for
   Python-only engines (Cilla).
5. **LLM gotchas** (hinata ADR-011/ADR-014):
   - Thinking/reasoning models burn token budgets: require `enable_thinking:false` /
     `think:false` and strip `<think>` tags; cap `max_tokens`; keep prompt rules short.
   - Reasoning models also narrate instead of calling tools; force tool choice (or use
     structured JSON schema/grammar in our action loop) and verify by results.
   - Duplicate sentence streams/loops happen; de-dupe output before TTS.
   - Tool args validation/strict schemas in Rust; structured errors.
6. **Speech details**:
   - Whisper large-v3-turbo int8_float16 on this 3080: EN 614 ms / FA 283 ms, app-warm
     527 ms, VRAM ~1,042 MiB; tinyasr 50/42 ms CPU fallback but poor names/Persian; small/
     medium Whisper break Persian (research `asr-size-en-fa.md`).
   - Kokoro MLX 287–628 ms/sentence (Mac), Kokoros HTTP on Linux :18093 needs
     `response_format: wav` + RIFF size fix; Cilla Lite 100M 24 kHz (CC-BY-NC) gives
     3.8 s FA WAV warm; tiny-ava (CC BY 4.0, EN+FA ONNX) proposed but untested.
   - Script-based TTS routing (Persian script→Cilla, Latin→Kokoro); Cilla drops Latin words;
     sentence-level routing is enough.
   - Mic capture preferences in WebView caused echoCancellation/NS differences; in native
     Rust we control cpal directly.
   - Barge-in via session id; playback error/timeout handling matters (playLoop timeout bug
     was fixed).
7. **Tool/agent lessons**: deterministic intent router before LLM; small per-route toolset;
   snapshot context instead of unnecessary tool round; destructive actions need Rust-owned
   pending confirmation (model cannot self-confirm); validate args; never claim action
   without tool result. We reuse the confirmation/validation philosophy (not the day-store
   tools unless a later feature wants them).
8. **SQLite local day store** (tasks/events/memories/alarms/focus, one active focus
   partial index, `DaySnapshot` render) is good prior art if we later add a day/focus
   feature behind an ADR; not v1 of the desktop copilot.
9. **Frontend layering law** (entry/screen/components/usecases/stores/core; no I/O in
   components, predictable entities, status unions not booleans). Adapted to GPUI entities
   + usecases + services in `docs/architecture.md`.
10. **Packaging/runtime traps**: Tauri/WebKitGTK release build opened a black window on this
    NVIDIA/Wayland box; dev needed `WEBKIT_DISABLE_DMABUF_RENDERER=1`. Linux mic permission
    needed `on_permission_request` allow. Cilla model/venv gitignored + gated → clean error
    when missing. Kokoros paths machine-specific. Our GPUI native app avoids WebKitGTK;
    still test Wayland/GPU carefully (Stage 1).
11. **Measure then decide**: hinata deferred ASR optimization (ADR-019) after a thorough
    size/specialization study rather than chasing model training; focus on the app. Good
    instinct: don't train/finetune models before the app works and eval set exists.

### What we drop

- The product scope (tasks/events/alarms/focus assistant) — replaced by screen-aware
  desktop control/companion. We can keep a subset later as a feature if earned.
- Tauri 2 + React + MobX + WebView stack (black-window risk, web runtime memory, user
  wants Rust + GPUI native).
- Python sidecars wherever Rust/GGUF/ONNX exists (we keep Cilla only if no good ONNX/tiny-ava).
- Per-user machine-specific paths/scripts as defaults (make plugin/sidecar config explicit,
  port-owning, self-contained).
- Its day data model, rig crate prompt, external sixpath dependency (make model endpoint
  local and configurable; existing 9B Docker is optional/non-default).

## 2. Related open-source projects (surveyed 2026-12-16)

| Project / benchmark | What it is | What we learn / borrow | Why not adopt directly |
|---|---|---|---|
| **Opensky** (Saad Kamal, MIT) | Electron voice/text desktop control for Mac/Win/Linux; cloud + local Ollama/Studio/MiniCPM/Whisper; extensive latency tests | Fast path, endpointing/early ASR, 0–1000 coords, action schema, guard/review, control map redaction, session epoch, UI shape, benchmark culture | Electron/JS, cloud-first defaults, no COSMIC Wayland; we rebuild in Rust/GPUI local-first (see `upstream-opensky.md`) |
| **OpenAI Skydive** | Closed ChatGPT desktop agent that streams screen/voice while acting | Product bar: low-latency live reaction, stops when user takes over, keep watching after screen changes | Not public API/self-hostable; our architecture approximates with local models + fast path |
| **UI-TARS-desktop** (ByteDance, ~39.6k★, TypeScript) | Open multimodal AI agent stack + desktop app connecting UI-TARS/GUI models | Agent UI patterns, action spaces, grounding model formats; UI-TARS-1.5-7B model itself (older, heavy for us) | Electron/Node stack; model 7B; not local-first small-model oriented |
| **Self-Operating Computer** (OthersideAI, ~10.3k★, Python) | Framework for multimodal models to operate computer | Simple perceive→decide→act loop; cross-platform driver ideas | Python/cloud-centric; safety/guard/latency less developed |
| **OpenAdapt** (OpenAdaptAI, ~1.9k★, Python, active Dec 2026) | Compile/verify/self-heal GUI workflows + agents; receipts | Recording/replay workflows, deterministic verification of actions; could inspire task fixtures/replay | Workflow automation focus, Python stack |
| **OSWorld** (xlang-ai, ~3.3k★, Python) | Benchmark for multimodal agents on real computer environments | Task suite methodology, state verification, OSWorld-G grounding benchmark; use for evaluating models (vendor cards report OSWorld) | Benchmark infra heavy; not an app foundation |
| **OmniParser** (Microsoft, ~25.7k★, Jupyter) | Screen parsing tool (pure vision GUI understanding → structured elements) | Alternative screen parsing/OCR approach for control extraction if AT-SPI/AX weak; could inspire fallback local detect layer | Python, adds model/runtime; our accessibility map + VLM first |
| **Bytebot** (bytebot-ai, ~11.1k★, TypeScript) | Self-hosted AI desktop agent in containerized Linux desktop | Containerized virtual desktop for safe testing/eval; task UI ideas | Container/remote-desktop product, not local native copilot |
| **Screenpipe** (mediar-ai) | Local screen/audio capture + AI memory | Local capture pipeline patterns (not continuous recording for us — privacy/no always-on) | Always-on recording conflicts with active-not-proactive principle |
| **MurmurAI / local voice desktop agents** (tiny GitHub projects) | Local voice+vision desktop agents (Python/Windows) | Confirms demand for fully local voice+screen; not mature references | Small/unproven; Windows-only often |
| **Whisper.cpp / whisper-rs, llama.cpp, Kokoro, Cilla/tiny-ava, Qwen/LFM/Nanbeige/MiniCPM/Holo** | Local engines/models | Core building blocks behind traits | Model licenses differ (Cilla NC, LFM threshold); see model doc |
| **GPUI / GPUI Kit / Zed / Cap / Delta / Longbridge** | Native Rust UI ecosystem | UI framework + component patterns; Cap (screen recorder) proves GPUI can handle capture/media-ish app surfaces | GPUI pre-1.0; gaps filled as listed in GPUI doc |

Survey method note: GitHub repo stats fetched via API on 2026-12-16; several older
favorites (Open Interpreter, Screenpipe) returned unavailable/moved in API calls, so no
claims are made about their current size/status. The design target is clear enough from
Opensky + Skydive + the model landscape; avoid scope creep from general agent frameworks.

## 3. Position: what "our own" means

We are not trying to out-feature Opensky's cloud provider matrix or OSWorld benchmark
leaderboards. We build the app we actually want daily on **our two machines**:

- local models only by default (no keys/accounts),
- works on **COSMIC Wayland** and macOS,
- **fast path first** with zero model/screenshot for common actions,
- safe, interruptible, bilingual EN/FA,
- built in **Rust + GPUI** as a craft/learning project with clean architecture and
  measured performance.
