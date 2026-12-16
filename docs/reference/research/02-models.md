> **Non-normative evidence archive.** This file is historical research/reference only.
> It contains vendor claims, alternatives, and possibly stale recommendations. Do not
> implement from it or treat anything here as a requirement. Normative docs: `GOAL.md`,
> `docs/contracts/*`, `docs/acceptance.md`, `docs/decisions.md`, `models.toml`.

# Research 02 — Local models for a desktop copilot

Snapshot date: **2026-12-16**. All model cards/repos were fetched live. Distinguish:
- **measured** = our own machine/test (Opensky M3 Max numbers, hinata Linux 3080 numbers)
- **vendor claim** = numbers printed on model cards/benchmarks (not independently verified)
- **estimate** = our arithmetic from file sizes (MiB/GiB) and architecture

Machine constraints: **Linux RTX 3080 Laptop 8 GB VRAM / 31 GB RAM / i7-11800H**, and
**MacBook Air M4 16 GB unified**. See `01-hardware.md`.

Models move fast (this snapshot already has Qwen3.5/3.6/3.8/4, LFM3, Nanbeige4.3,
Gemma 4, MiniCPM5, Holo3.1). Treat the links and sizes as a starting point; re-check
repo files and llama.cpp support before Stage 2 pins a version.

---

## 0. TL;DR recommendations

| Need | Linux 8 GB (default) | Mac 16 GB | Why |
|---|---|---|---|
| **One fast local VLM (screen grounding + short answers)** | **`LiquidAI/LFM3-VL-2B` Q4_K_M + mmproj Q8** (~1.25 GB) | same, or `LFM3-VL-2B-MLX-4bit` | Best vendor-reported GUI/grounding at ~2B; tiny VRAM; 128K ctx. License: LFM Open (free commercial < $10M). No Persian listed. |
| **One all-in-one bilingual EN/FA VLM + agent** | **`Qwen3.5-4B` Q4_K_M + mmproj F16** (~3.25 GB) | same / MLX 4-bit | Apache-2.0, 201 languages incl. Persian, unified VLM, strong GUI (81.1) and agentic/tool; fits 8 GB with ASR. |
| **Lightweight all-in-one** | `Qwen3.5-2B` Q4 + mmproj (~1.86 GB) | same | ~half the VRAM; weaker GUI (67.2)/agent but faster. Good fallback. |
| **Best text/agent brain (no screen)** | **`Nanbeige4.3-3B` Q4_K_M** (2.66 GB) | same, Q6_K if plenty | Apache-2.0, 3B non-embedding, agentic/tool SOTA at ≤4B per card, fast non-thinking mode, 512K ctx. **Text-only** — pair with a vision grounder. |
| **Bilingual + agent with a split** | LFM3-VL-2B (grounder) + Nanbeige4.3-3B (planner) | same | Best capability if English-only model text is acceptable; ~5.2–5.6 GB VRAM (tight). For Persian prompts prefer Qwen3.5-4B single model. |
| **Omni experiment (audio + vision + speech out)** | LFM3-Omni-2B Q4 (~1.5 GB) or Gemma 4 E2B Q4 (~3.2 GB) | same | One model does STT+TTS+vision; LFM3-Omni has **no Persian**, Gemma 4 E2B needs Persian verification. |
| **Do NOT use for interactive** | Qwen4-35B-A3B (4-bit ~20 GB; 10 GB SSD offload measured 16.1 s), MiniCPM-o 4.5 (9B, 10–11.5 GiB RSS), Gemma 4 E4B if tight | same | Too big for 8 GB; SSD paging kills latency; Opensky measured Qwen4 10 GB Memory Saver at **16.15 s median**. |

**Hard first step on the Linux box:** the resident `qwen38-9b-distill` container holds
**5,850 MiB** of the 8,192 MiB. Stop it (`docker stop qwen38-9b-distill`) before loading
any local model. With it running only ~1.4 GiB is free — not enough for a usable VLM +
speech stack.

---

## 1. The role split: "brain" vs "eyes" vs "ears/mouth"

A desktop copilot needs up to four abilities. One small model can cover several, but
each has different accuracy/latency needs:

1. **Eyes / grounder** — given a screenshot + target description, return coordinates
   (pointing) or UI elements/action. Needs **vision**, fast prefill, strong UI grounding.
2. **Planner / actor** — read transcript + screenshot description/control hints + history,
   emit JSON actions or text answer. Needs **agentic/tool** ability, instruction following,
   compact output, low TTFT. May be the same VLM or a separate text model.
3. **Omni/live** — continuous audio+video understanding with text/speech output
   (MiniCPM-o, LFM3-Omni, Gemma 4 E2B audio). Nice for "what's on my screen now?" but
   no v1 desktop action integration; heavier / less proven for control.
4. **Speech** — ASR (ears) and TTS (mouth). Covered in `03-speech.md`.

Opensky's local route uses **one VLM for pointing/acting** with JSON steps + a strict
prompt, plus **Whisper** for speech. MiniCPM-o is a separate text-only Q&A route.
Our default plan mirrors that: one small VLM (or VLM + text brain split), one ASR, one TTS
router. Cloud/omni stay optional.

---

## 2. Landscape table (models relevant to us)

Sizes are MiB from HF repo file listings on 2026-12-16 unless noted. `mmproj` = multimodal
projector needed for images in llama.cpp. "Persian?" = explicitly listed by vendor.

### Vision / VLM (and unified VLM)

| Model | Params / ctx | Files (Q4 + mmproj) | License | Persian? | Vendor claims / notes |
|---|---|---|---|---|---|
| **LiquidAI/LFM3-VL-2B** | 1.92B (1.73B LM + 164M ViT + 25M proj), 128K | Q4_K_M **1,048.7** + mmproj Q8 **193.6** = 1.22 GiB | LFM Open License v1.0 (free commercial < $10M rev; see LICENSE) | No (17 langs: en, ar, zh, fr, de, it, ja, ko, pt, es, vi, th, id, hi, ru, pl) | Visual grounding **77.3**, GUI understanding **83.1**, doc/OCR 83.9, math 68.8, agentic **42.5**, avg 71.4. Video in (2 fps). Thinking-capable; no-think best for latency. GGUF/MLX/ONNX/OpenVINO. |
| **Qwen/Qwen3.5-4B** | 4B hybrid GDN+attention unified VLM, 262K (ext. 1M) | Q4_K_M **2,614.0** + mmproj F16 **641.3** = 3.18 GiB (Q4_K_S 2470.4) | Apache-2.0 | **Yes** (201 languages/dialects) | GUI understanding **81.1**, grounding 67.0, VLM avg 73.4; ScreenSpot-Pro 60.3; strong agent/tool & reasoning. Hybrid architecture = efficient long context. |
| **Qwen/Qwen3.5-2B** | 2B, 262K | Q4_K_M **1,221.5** + mmproj F16 **637.3** = 1.82 GiB | Apache-2.0 | **Yes** | GUI 67.2, grounding 61.2, avg 64.0; ScreenSpot-Pro 54.5 (card table). Fast lightweight bilingual. |
| **Qwen3-VL-2B/4B/8B-Instruct** (Opensky default `qwen3-vl:2b-instruct`) | 2/4/8B, 256K | Qwen3-VL-2B: Q4 1056 + mmproj Q8 424 | Apache-2.0 | Multilingual (broad) | **Measured by Opensky on M3 Max**: 2B **1.14 s**, 7/7 controls; 4B 2.33 s 7/7; 8B 4.94 s 7/7; Gemma 3 4B 1.58 s 1/7. Older generation; vendor comparison shows Qwen3.5-2B/4B better. Still a proven fallback. |
| **google/gemma-4-E2B-it** | 2.3B effective (5.1B w/ embeddings), 128K | Q4_0 2709.8 + mmproj Q8 531.5 = 3.17 GiB (or Q4_K_M 2962.8 + F16 940) | Apache-2.0 (Gemma 4 license) | 35+ out of box / 140+ pretrained (**verify FA**) | Any-to-any: text+image+audio in → text; native function calling; MMLU Pro 60.0, MMMU Pro 44.2, Tau2 24.5; audio FLEURS 0.09. Official llama.cpp support (`ggml-org/gemma-4-E2B-it-GGUF`); has MTP draft (93.3 MiB Q8). E4B: 4.5B eff/8B total, Q4 ~5+ GB tight on 8 GB. |
| **google/gemma-4-E4B-it** | 4.5B eff (8B w/ emb), 128K | Q4 files ~5 GB + mmproj (~0.94) | Apache-2.0 | 35+ | Stronger (MMLU Pro 69.4, MMMU Pro 52.6, Tau2 42.2) but tight on 8 GB; comfortable on M4 16 GB with MLX/llama.cpp Q4. |
| **LiquidAI/LFM2.5-VL-1.6B** | 1.6B + SigLIP2 NaFlex 400M, 32K | Q4_K_M 697.0 + mmproj Q8 556.1 = 1.22 GiB | LFM Open v1.0 | No (8 langs) | ScreenSpot-v2 80.7 (card); older; prefer LFM3-VL-2B unless you need smallest/OCR. |
| **LiquidAI/LFM2.5-VL-3B** | 3.1B + SigLIP2, 32K | Q4 ~2.0 GB + mmproj | LFM Open v1.0 | No (16 langs) | ScreenSpot-v2 80.7, <3.3 GB memory, 228 tok/s M5 Max; LFM3-VL-2B beats it in GUI (83.1 vs 66.0) per LFM table. |
| **openbmb/MiniCPM-V-4.7-1B** | ~1B, 32K | Q4_K_M 640.9 + mmproj F16 1058.7 = 1.66 GiB | Apache-2.0 | EN/ZH primary | Efficient on-device VLM (intra-ViT compression, 4x/16x tokens), OCR/doc strength, DSpark draft 417.8 MiB; weaker GUI (LFM table: 45.3 GUI, 51.1 grounding). |
| **Hcompany/Holo-3.1-{0.8B,4B,9B,35B-A3B}** | 0.8B–35B-A3B, based on Qwen3.5 | 0.8B no official GGUF; 4B community GGUF | Apache-2.0 | English | Purpose-built computer-use/GUI agent family (web/desktop/mobile, native function calling). Evaluate 0.8B/4B as specialist grounder if general VLMs miss controls. |
| **Hcompany/Holo2-4B / 8B** | Qwen3-VL-4B-Thinking base | ~4B Q4 + mmproj | Apache-2.0 | English | UI localization avg **77.77** (4B) vs Qwen3-VL-4B 70.72; OSWorld 37.7, WebVoyager 80.2. Proven computer-use specialist but based on Qwen3-VL (older). |
| **ByteDance/UI-TARS-1.5-7B** | 7B Qwen2.5-VL base, 32K | Q4 ~5 GB | Apache-2.0? (check repo) | English/multi | Older open GUI-agent baseline (UI loc avg 70.35 in Holo2 table); heavy vs 2B/4B; skip unless needed. |
| **Qwen/Qwen4-35B-A3B** | 35B total / 3B active + 20B n-gram emb + 2B MTP, 1M ctx | 4-bit ~20 GB (too big) | Apache-2.0 | Yes (201-like) | Opensky measured 1.77 s on M3 Max **48 GB** (4-bit Studio); 10 GB Memory Saver **16.15 s**. Not for 8 GB/16 GB realtime. |
| **Qwen/Qwen3.8-27B**, Qwen3.6-35B-A3B, etc. | 27B / MoE 35B | >8 GB Q4 | Apache-2.0? | Yes | Not local-real-time on 8 GB. Existing `Qwen3.8-9B distil` on box is 5.78 GB Q4 and **text/agent focused**, takes most of the GPU; keep only as optional non-local endpoint. |

### Text-only agent / brain models

| Model | Params / ctx | Quant files | License | Langs | Claims / notes |
|---|---|---|---|---|---|
| **Nanbeige/Nanbeige4.3-3B** | 3B non-embedding (HF lists 4B total), Looped Transformer, 512K | Q4_K_M **2,664.3**; Q6_K 3,550.4; Q8_0 4,229.3; BF16 7,957.3; FP8/INT8/INT4 | Apache-2.0 | English, Chinese (**no FA**) | 41-benchmark avg **50.67**, beats all ≤4B and leads 9B–15B per card; Terminal-Bench 2.1 68.57, Toolathlon 64.80, SWE-bench Pro 67.85. Non-thinking mode: avg 32.96 vs ≤4B thinking 13.54/17.33/31.89 — fast mode still strong. |
| **Nanbeige/Nanbeige4.3-3B-Dflash2** | 0.9B draft | ~0.6–0.9 GB | Apache-2.0 | EN/ZH | Speculative-decoding drafter for Nanbeige (llama.cpp `draft-dflash2` exists in flag list `--spec-type`; verify acceptance with target). |
| **LiquidAI/LFM3-1.7B** | 1.73B, 24 layers (13 gated short conv, 5 SWA, 6 global attn), 256K | Q4_K_M **1,048.7** (4-bit ~1 GB) | LFM Open v1.0 | 17 langs (**no FA**) | Post-trained for local agents, Hermes/Pi/OpenClaw harnesses, tool calling, structured outputs; vendor says not for agentic coding/multi-step reasoning. Nice ultra-light planner. |
| **openbmb/MiniCPM5-2B** | 2B dense, long ctx, tool calling | GGUF/MLX available | Apache-2.0 | EN/ZH | 2B-class SOTA per card; competitive with 4B; agentic/tool dimensions. Less desktop evidence; EN/ZH. |
| **MiniCPM5-15B-A2.5B** | 15B total / 2.5B active MoE | Q4 ~9–10 GB | Apache-2.0? | EN/ZH | Stronger, too large for 8 GB local realtime; maybe Mac 16 GB Q4 tight. |
| **Qwen3.5-0.8B** | 0.8B unified VLM incl. vision? (Qwen3.5 family is unified VLM) | Q4 ~0.6 GB + mmproj | Apache-2.0 | 201 langs | Smallest Qwen3.5; good candidate for fast command parser fallback / low-memory; check vision config (pipeline image-text-to-text). |
| Existing **Qwen3.8-9B distil** | 9B distil, Q4_K_M 5.78 GB | on Linux box via Docker :8092 | (distil) | EN+FA tested hinata | Already resident and fast (86–90 tok/s, 0.03–0.05 TTFT warm) but text-only distil, takes 5.85 GB VRAM. Keep as non-default "big endpoint" profile for offline text/dictation tests, not for vision. |

### Omni / audio-capable

| Model | Params | Size | License | Langs | Notes |
|---|---|---|---|---|---|
| **LiquidAI/LFM3-Omni-2B** | 2.17B (LM + vision + audio enc + LiquidCodec) | Q4_K_M 1,048.7 + mmproj Q8 483.4 = 1.5 GiB | LFM Open v1.0 | Text 17 langs; speech 19 locales; **no Persian** | Inputs text/image/video/16kHz audio → text **or 24 kHz speech** (interleaved). Non-reasoning. State-of-the-art small omni candidate; llama.cpp realtime speech server mentioned in card. |
| **google/gemma-4-E2B-it / E4B-it** | 2.3B/4.5B eff | E2B Q4 3.2 GiB; E4B ~5+ GiB | Apache-2.0 | 35+ (verify FA) | Text+image+audio in (E2B/E4B/12B), text out; native function calling; official llama.cpp `mmproj` + MTP. |
| **openbmb/MiniCPM-o-4.5** | 9B (SigLip2 + Whisper-medium + CosyVoice2 + Qwen3-8B) | Opensky: RSS 11.47 GiB warm; 9.89 GiB Memory Saver | Apache-2.0 | Speech bilingual EN/ZH | Full-duplex live audio+video streaming, text+speech out; Opensky measured warm 1.31 s median text answer on changing circle test, 6/6 correct; text-only action integration. Too big for 8 GB VRAM; tight on 16 GB Mac. |

---

## 3. Deep dives

### 3.1 Nanbeige4.3-3B — the agentic 3B

What it actually is (from model cards, 2026-12-16):
- **Text-only** compact agentic LLM built on Nanbeige4.2-3B, Looped Transformer, **3B
  non-embedding params** (HF model tree lists 4B total), **512K context**, Apache-2.0.
- Trained with **On-Policy Distillation (OPD)** from Nanbeige4.3-33B between SFT and RL;
  claims state-of-the-art across 41 benchmarks for ≤4B, strong long-horizon agentic tasks
  (DeepSWE, Terminal-Bench 4.1, OfficeQA-Pro v2), cross-harness generalization.
- **Fast non-thinking mode** (`enable_thinking=False`) still outperforms thinking-enabled
  ≤4B baselines on average across 19 professional/deep-research benchmarks (32.96 vs
  13.54/17.33/31.89) — this is the mode we want for voice/desktop latency.
- Tool calling: pass `tools`; **`tool_call_format="xml"` recommended**, `"json"` supported.
  `preserve_thinking=False` for chat, `True` for multi-turn tool use. Sampling for
  agentic/tool: temp 1.0, top_p 0.95, top_k 20 (chat/reasoning temp 0.6).
- GGUF: `Q4_K_M` **2,664.3 MiB (2.60 GiB)**, `Q6_K` 3,550.4 MiB (recommended for 8–16 GB
  devices by Nanbeige), `Q8_0` 4,229.3 MiB. Trained/verified with quantized KV targets:
  Q4_K_M → `-ctk q5_1 -ctv q5_1` (or `q8_0/q8_0` for broad compatibility), Q6_K →
  `q8_0/q5_1`. Needs `llama.cpp >= v0.4.0` with `nanbeige` architecture.
- Has an official **Dflash2** 0.9B draft model for speculative decoding (GGUF + MLX
  community ports). llama.cpp exposes `--spec-type draft-dflash2` (flag list checked);
  acceptance on this model still must be measured.

**Important caveats:**
- **No vision.** Do not expect it to look at screenshots. The HF search result
  `Vortexal2/Nanbeige4.3-3B-Vision` is an unofficial 5B community adapter (1.5k downloads)
  — not a foundation; do not ship it.
- **Languages: English, Chinese only** per card. No Persian. For Persian UI/text tasks
  prefer Qwen3.5/Gemma 4; Nanbeige can still be the English agent/planner.
- It is a reasoning/agentic model; always disable thinking for voice turns or latency
  will blow up (same lesson as Qwen3.8 distil in hinata: reasoning ate the budget and
  produced empty answers until `enable_thinking:false`/think filter).

**Best role in sky:** the **planner/tool-caller** in the split profile: small VLM
(LFM3-VL-2B) turns screenshot+request into observation/grounding; Nanbeige turns
conversation + hints into steps/answers where its stronger agentic ability helps. Also
great as a text-only "what should I do on this desktop" brain with the ControlMap hints.
Start simple: single VLM. Add split profile only if measured task success improves enough
to justify +2.6 GB VRAM and complexity.

### 3.2 Liquid Foundation Models (LFM2.5 / LFM3) — edge-first, efficient

Liquid AI's current on-device family, all **LFM Open License v1.0** (free for commercial
use only below US$10M annual revenue; read LICENSE; not OSI open source):

- **LFM3-VL-2B** (1.92B): the star for us. 24-layer hybrid LM (13 gated short
  convolutions, 5 sliding-window attention, 6 global attention) + 14-layer vision encoder
  (8 gated depthwise 2D convs, 6 bidirectional attention, 16×16 patches 2D RoPE). Native
  resolution, each 2×2 patch block → one LM token, video 2 fps. **GUI understanding 83.1
  / visual grounding 77.3 / doc-OCR 83.9** in vendor's own 62-benchmark comparison; vendor
  says it "matches Gemma 4 12B and is within 2 points of GPT-5.6 Luna" — treat as
  marketing; we must test on our fixtures. **Thinking** supported (no-think mode for speed).
  Not recommended for long multi-turn conversation/coding.
  - GGUF files: Q4_K_M **1,048.7 MiB**, Q6_K 1,361.5, Q8_0 1,760.7, F16/BF16 3,306;
    mmproj Q8 **193.6 MiB** (BF16 361.4). **Total Q4+mmproj Q8 = 1.22 GiB** — fits 8 GB
    with tons of headroom. MLX-4bit exists for Mac.
- **LFM3-1.7B** (text, 1.73B): local agents/tool calling/structured outputs, 256K ctx,
  ~1 GB at 4-bit, 17 languages (no Persian). Ultra-light alternative planner.
- **LFM3-Omni-2B** (2.17B): first LFM omni — text, images, video (2 fps), 16 kHz audio in;
  text or **24 kHz speech** out; 32K ctx; non-reasoning; 17 text languages, 19 speech
  locales, **no Persian**. Q4_K_M 1.0 GiB + mmproj Q8 0.47 GiB. GGUF has realtime speech
  server support in llama.cpp per card. Very interesting R&D target for a one-model local
  voice+vision assistant once better language coverage/integration arrives.
- **LFM2.5-VL-1.6B / 3B** (previous gen): 1.6B total Q4 0.68 GiB + mmproj 0.54 GiB;
  ScreenSpot-v2 80.7, 8 languages. Superseded by LFM3-VL-2B for our screens but still a
  great tiny OCR/image model.
- **LFM2.5-1.2B Instruct/Thinking** and **LFM3-Audio-2B** exist; not needed for v1.

**Why "Liquid Foundation Models" matter here:** hybrid conv/attention gives very fast
decode and tiny KV footprint on CPU/GPU, explicitly designed for phones/laptops. For an
always-warm local copilot, prefill latency on screenshots and low RAM matter more than
knowledge benchmarks. LFM3-VL-2B's 1.2 GiB total is the best bang/buck on the 8 GB GPU.

### 3.3 Qwen family — bilingual coverage + proven grounding

- **Qwen3-VL** (2B/4B/8B, 2025 gen): the only local family with **independent measured
  pointing numbers** we have (Opensky, M3 Max): Qwen3-VL-2B **1.14 s median, 7/7** hits;
  4B 2.33 s 7/7; 8B 4.94 s 7/7. This is our fixture baseline. Note Opensky's test found
  Qwen3-VL-2B lost one target at 480 px screenshots (1.92 s, 6/7) while 640 px preserved
  7/7 (2.02 s) — image resolution matters; also its first scoring box was misplaced for
  a checkbox and corrected, showing we must validate fixtures carefully.
  GGUF for 2B: 1,056 + mmproj Q8 424 → 1.5 GiB.
- **Qwen3.5-0.8B/2B/4B/9B/27B** (2026): unified vision-language foundation with early-fusion
  multimodal tokens, hybrid **Gated DeltaNet + attention**, 262K native context, **201
  languages and dialects** (includes Persian; Arabic too), Apache-2.0. This is the best
  bilingual single-model direction. 2B/4B fit our hardware; 4B Q4_K_M 2.55 GiB + mmproj
  0.63 GiB; vendor GUI 81.1 at 4B vs 67.2 at 2B, with 4B clearly stronger at tools/agent.
  Note: **mmproj F16 is 0.63 GiB** — surprisingly large relative to 2B model; still fine.
  `Qwen3.5-4B-MTP-GGUF` exists (multi-token prediction) — optional speedup to evaluate.
- **Qwen3.6-35B-A3B / Qwen3.8-27B / Qwen4-35B-A3B**: strong frontier open models but too
  big for 8 GB realtime; Qwen4 adds n-gram embeddings (huge file) + sparse attention + MTP;
  Opensky's 48 GB M3 Max got 1.77 s for 35B-A3B 4-bit, and 10 GB Memory Saver SSD offload
  was **16.15 s** median — avoid on our machines.
- **Existing Qwen3.8-9B distil** (Empero distil Q4_K_M, 5.78 GB) on this box is a text
  distil with first-token 0.03–0.05 s warm and 86–90 tok/s measured in hinata. It is not
  multimodal; keep as optional background "big text brain" only if you unload vision/speech
  or run it on CPU (slow), otherwise stop it.

### 3.4 Gemma 4 E2B/E4B — Apache-2.0 any-to-any

Google DeepMind, model cards date 2026-11. Apache-2.0 (Gemma 4 license). Five sizes:
E2B (2.3B effective, 5.1B with embeddings, 35 layers, 128K ctx, vision ~150M + audio ~300M
encoders), E4B (4.5B eff, 8B w/ emb, 42 layers), 12B unified (encoder-free), 26B-A4B MoE
(3.8B active), 31B dense. Text+image+audio in (E2B/E4B/12B), text out; native function
calling, system role, thinking modes, 35+ out-of-box / 140+ pretrained languages.
Official llama.cpp support listed in `docs/multimodal.md` with GGUF (`ggml-org/gemma-4-E2B-it-GGUF`)
and MTP draft file. E2B Q4_0 2,709.8 + mmproj Q8 531.5 = 3.17 GiB; E4B ~5+ GiB.
E2B is heavier than LFM3-VL-2B/Qwen3.5-2B for its size (embeddings) but brings **audio
input + strong multilingual + function calling**; could replace separate ASR for simple
voice Q&A if Persian verified. Worth a Stage 2/3 bake-off, not the first default.

### 3.5 MiniCPM-V 4.7 1B / MiniCPM5-2B / MiniCPM-o 4.5

- **MiniCPM-V-4.7-1B** (Apache-2.0): tiny, efficient OCR/document VLM (intra-ViT early
  compression, 4x/16x token modes), DSpark draft, GGUF/Ollama. Vendor comparison table from
  Liquid puts its GUI understanding at 45.3 and grounding 51.1 — weaker than LFM3-VL-2B /
  Qwen3.5-4B on UI controls. Use for OCR/text-heavy screen reading or as ultra-low-VRAM
  fallback, not for clicking.
- **MiniCPM5-2B** (Apache-2.0): text model, 2B-class tools/long context, EN/ZH; could be
  a light planner alternative to LFM3-1.7B/Nanbeige; not vision.
- **MiniCPM-o-4.5** (Apache-2.0, 9B): omni full-duplex live streaming, vision+audio+speech
  (EN/ZH speech). Opensky measured: warm ready 0.99 s, first text after speech 1.31 s
  median, 6/6 correct on changing circle, RSS **11.47 GiB** (9.89 GiB Memory Saver with
  unload on disconnect to ~150 MiB). Doesn't fit 8 GB VRAM or comfortably alongside speech
  on 16 GB; text answers only in Opensky (no action integration). Not v1.

### 3.6 Computer-use specialists (Holo, UI-TARS)

- **Holo2-4B/8B** (Apache-2.0, based on Qwen3-VL-4B/8B-Thinking): UI localization average
  77.77 (4B) / 78.00 (8B) across ScreenSpot-Pro/OSWorld-G/etc., OSWorld 37.7/39.9,
  WebVoyager 80.2. Strong but older base, thinking model, English.
- **Holo3.1** (0.8B/4B/9B/35B-A3B, Apache-2.0, based on Qwen3.5): purpose-built computer
  use + mobile + enterprise workflows, native function calling, local agents. Official
  GGUFs only listed for 35B-A3B; community 4B GGUF exists; no official GGUF for 0.8B at
  check. Card benchmark numbers are in an image (not transcribed). Candidate **specialist**
  to test if general LFM3-VL/Qwen3.5 miss controls; adds action-format integration work
  (they expect computer-use tool schemas, not just `[x,y]`).
- **UI-TARS-1.5-7B** (ByteDance): 7B Qwen2.5-VL base, older GUI baseline (avg UI loc 70.35
  in Holo2 table) — no advantage for our 8 GB profile.

---

## 4. Chinese/English-only + Persian: language strategy

If the user expects **Persian** (hinata was EN+FA):

- **Brain/chat/vision understanding in Persian:** `Qwen3.5-4B` (201 languages), or `Qwen3.5-2B`
  for lighter; Gemma 4 E2B/E4B claims 35+ out-of-box (verify Persian before choosing).
- **Planner (English-only fine):** Nanbeige4.3-3B (answer/plan in English), UI labels can be
  Persian text images; Qwen3.5-4B handles Persian prompts directly better.
- **ASR Persian:** Qwen3-ASR-0.6B/1.7B (30 langs incl. Persian), Whisper large-v3-turbo
  (proven on this GPU in hinata: 283 ms FA, exact on smoke clip; generic FLEURS ~18.7%
  WER vanilla; `givia/whisper-large-v3-turbo-persian` fine-tune 6.9% published; see
  hinata `docs/research/asr-size-en-fa.md`), Nemotron 3.5 ASR **does not** include Persian,
  Parakeet v3 **does not**, Moonshine **English only**.
- **TTS Persian:** Cilla Lite (CC-BY-NC, warm Python sidecar, tested hinata) or tiny-ava v2
  (CC BY 4.0, 8.2M bilingual EN+FA ONNX, evaluate). Kokoro has **no Persian**; Qwen3-TTS
  10 languages **no Persian**; LFM3-Omni speech 19 locales **no Persian**.
- **UI/commands:** implement EN + FA phrase table from day one (Stage 3); RTL support in
  GPUI text input/labels (Stage 6).

---

## 5. Recommended profiles (details in `models.toml`)

### Linux RTX 3080 Laptop 8 GB

1. **`linux_fast` (default to start):** `LFM3-VL-2B` Q4_K_M + mmproj Q8, `Qwen3-ASR-0.6B`
   or Whisper turbo, Kokoro EN + Cilla FA TTS on CPU. ~2.5 GB VRAM. Fastest UI grounding;
   no Persian understanding in VLM (EN commands + EN replies; FA only speech/commands).
2. **`linux_bilingual`:** `Qwen3.5-4B` Q4_K_M + mmproj F16, same speech. ~4.6 GB VRAM.
   Single model for grounding + planning + EN/FA. Slightly slower than LFM3-VL-2B; stronger
   agent/tool and 201-language coverage. **Pick this if Persian prompts matter.**
3. **`linux_split` (advanced):** `LFM3-VL-2B` (grounder) + `Nanbeige4.3-3B` Q4_K_M
   (text planner). ~5.2–5.6 GB VRAM — test for OOM with KV/ASR. English agentic tasks.
   Complex; only after single-VLM pipeline works and measured task success justifies it.
4. **Do not keep `qwen38-9b-distill` running** while doing local vision/speech. If you need
   a 9B text model, consider CPU offload (slow) or only use it dedicated for text-only turns
   with vision unloaded.

### MacBook Air M4 16 GB

- Start with `Qwen3.5-4B` Q4 (llama.cpp Metal or MLX 4-bit) or `LFM3-VL-2B` Q4 (MLX-4bit
  exists), + Qwen3-ASR-0.6B/whisper.cpp + Kokoro/Cilla. Keep total ≤ ~10 GB.
- For a single-model omni experiment: `LFM3-Omni-2B` (1.5 GB, speech+vision, no Persian) or
  `Gemma 4 E2B` (3.2 GB, audio+vision, verify Persian).
- `Qwen3.5-4B-MTP`/LFM DSpark/MiniCPM DSpark speculative drafts are worth testing if
  llama.cpp support is smooth; measure before relying on them.

---

## 6. Model-serving & inference optimizations (summary; details in `06-optimizations.md`)

- **llama.cpp server**, loopback, one active model; warm process; `--jinja`, `--reasoning-format
  deepseek`, `-ngl all`, `-fa on`, `-ctk q8_0 -ctv q8_0` (or model-trained KV target like
  Nanbeige q5_1/q5_1), `-c 8192` (voice) / 16384 (long tasks), `-np 1`, `--cache-prompt`,
  `--cache-reuse 256`, `--temp 0` for tool/pointing; `--reasoning off` or per-request
  `chat_template_kwargs {"enable_thinking": false}` for low latency.
- **Multimodal:** `-m model.gguf --mmproj mmproj.gguf`; projector offloaded to GPU by
  default; `--no-mmproj-offload` if VRAM tight; limit image tokens with `--image-min-tokens`,
  `--image-max-tokens`, `--mtmd-batch-max-tokens` (supported by dynamic-resolution models).
- **Speculative decoding:** `--spec-type draft-dflash2|draft-dspark|draft-mtp|ngram-cache...`
  in current llama.cpp (flag list checked 2026-12-16). Draft models exist: Nanbeige4.3-3B-Dflash2
  (0.9B), MiniCPM-V-4.7-1B-DSpark, LFM3-VL-2B-DSpark, Gemma 4 E2B MTP, Qwen3.5-4B-MTP.
  Treat as optional optimization: verify output/acceptance and VRAM cost; not needed for v1.
- **Constrained output:** JSON schema / GBNF grammar for `{answer, steps}` and point `[x,y]`,
  so small models don't emit prose where JSON is expected; one corrective retry max.
- **Image strategy:** JPEG q≈78, long edge 640–960 px (Opensky 480 px lost accuracy; 640 was
  7/7 for Qwen3-VL-2B/4B, though timing noisy); prefer accessibility control map / ROI crop
  before full screenshot; skip duplicate frames by hash; one fresh frame per model turn
  after action batch.
- **Metrics to record in Stage 2:** load time, TTFT (image+text), decode tok/s, pointing
  p50/p95 + hits on the 7-control Opensky fixture and our screenshots, peak VRAM/RSS,
  quality on 20 EN + 20 FA commands. Tools: `sky-eval` + `nvidia-smi`/`ps`.

---

## 7. Open questions / to verify in Stage 2

1. Does our installed/pinned llama.cpp build support **LFM3-VL-2B**, **Qwen3.5-4B** (mmproj +
   chat template), **Qwen3-ASR** audio, and **Nanbeige** without conversion? Official GGUFs
   exist; test with the actual binary/image. If Qwen3.5 multimodal has template issues, use
   Qwen3-VL-2B/4B (proven by Opensky) until fixed, or convert/update llama.cpp.
2. Actual VRAM with 8K/16K ctx + image tokens for each profile (KV quant target vs generic).
3. LFM3-VL-2B no-think vs think quality/latency tradeoff on desktop pointing.
4. Qwen3.5-4B thinking off vs low effort for agent loop; structured JSON reliability.
5. Persian prompt quality of Qwen3.5-4B vs Gemma 4 E2B on our own FA commands.
6. Whether `--spec-type` draft models are worth it on RTX 3080 Laptop (thermal/power, 8 GB)
   and M4.
7. MLX vs llama.cpp Metal on M4 16 GB (speed, memory, packaging complexity).

## Sources (fetched 2026-12-16)

- Nanbeige4.3-3B card + GGUF card: https://huggingface.co/Nanbeige/Nanbeige4.3-3B ,
  https://huggingface.co/Nanbeige/Nanbeige4.3-3B-GGUF
- Nanbeige Dflash2 / INT4 / FP8 repos (HF model tree).
- Liquid LFM3-VL-2B: https://huggingface.co/LiquidAI/LFM3-VL-2B ;
  GGUF: https://huggingface.co/LiquidAI/LFM3-VL-2B-GGUF ; MLX-4bit; LFM3-VL-2B-DSpark.
- LFM3-Omni-2B: https://huggingface.co/LiquidAI/LFM3-Omni-2B ; GGUF; LFM3-1.7B; LFM2.5-VL-1.6B/3B.
- LFM Open License v1.0 (from LFM3-VL-2B LICENSE).
- Qwen3.5-2B/4B cards; Qwen3-VL-2B/4B/8B cards + GGUF; Qwen4-35B-A3B card; Qwen3.8-27B.
- Gemma 4 E2B/E4B cards: https://huggingface.co/google/gemma-4-E2B-it , .../gemma-4-E4B-it.
- MiniCPM-V-4.7-1B, MiniCPM5-2B, MiniCPM-o-4_5 cards.
- Holo3.1-0.8B/4B / Holo2-4B cards; UI-TARS-1.5-7B HF metadata.
- llama.cpp multimodal docs + server flags:
  https://github.com/ggml-org/llama.cpp/blob/master/docs/multimodal.md ,
  https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md
- Opensky measured local pointing: `upstream-opensky/docs/latency.md` and `docs/benchmarks/`.
- Hinata Linux 3080 measurements: `../hinata/STATE.md`, `docs/research/asr-size-en-fa.md`.

---

## 8. Measured on this box (2026-12-16, Linux RTX 3080 Laptop 8 GB)

Environment: Pop!_OS, COSMIC Wayland, i7-11800H, 31 GiB RAM, driver 595.104. Stopped
Docker `qwen38-9b-distill` before loading. Server:
`ghcr.io/ggml-org/llama.cpp:server-cuda` image digest `sha256:758a96907834290d4768c2c283c425d6b36d0c919bce526929bb458e3bfe2293`
(built 2026-12-16), loopback port 8099, flags `--jinja --reasoning-format deepseek
--n-gpu-layers all --flash-attn on --cache-type-k q8_0 --cache-type-v q8_0 --ctx-size 8192
--parallel 1 --cache-prompt --temp 0` + `--mmproj`. Command:
`cargo run -p sky-eval -- pointing --server-url http://127.0.0.1:8099/v1 --model <alias> --max-edge 0`
(full resolution, one warm-up excluded from p50/p95, all attempts counted).

| Model (files) | Load / VRAM (`nvidia-smi memory.used`) | Pointing full-res | p50 / p95 | Notes |
|---|---|---|---|---|
| **LFM3-VL-2B** Q4_K_M + mmproj Q8_0 (1.25 GiB files) | ~3.0 s to ready; **2,507 MiB** used on GPU | **7/7** | **341 ms / 345 ms** (warm-up 768 ms) | Native grounding output `[{"point_2d":[x,y]}]`; generic `json_schema` grammar breaks it (returned negative x) so `sky-model`/eval skip response_format for `lfm*` aliases and `sky-agent::parse_point` accepts `point_2d`. Raw llama.cpp timing for one image: 219 tok/s decode, 5,261 tok/s prompt. **Recommended default.** |
| **Qwen3.5-4B** Q4_K_M + mmproj F16 (3.25 GiB files) | ~14 s to ready; **4,535 MiB** used on GPU | 4/7 | 664 ms / 747 ms | Missed `preferences` checkbox (y=640 vs box 664–697), `command` sliders, `listening` stop. 640px JPEG worse (1/7). Under 8 GB cap, but grounding on fixture below the 6/7 gate; not default for pointing. Needs prompt/thinking/template tuning or swap to Qwen3-VL fallback. |
| LFM3-VL-2B 640px JPEG q78 | — | 6/7 | 599 ms / 612 ms | Smaller image was slower in this run and missed `command` sliders by ~4 px normalized. Full-res is both faster and 7/7 here (cache/warm effects; re-measure before optimizing image size). |

Pointing fixture from `eval/pointing_cases.jsonl` (Opensky 7 screenshots, corrected checkbox
box `[844,664,877,697]` in 960×1070). Results JSON: `eval/results/pointing_*.json`.

Observed LFM3-VL quirk: `response_format: json_schema` produced invalid negative coordinates
for this model family; native grounding JSON + parser handling gives 7/7.

Additional fallback benchmark (same setup, `eval/results/pointing_qwen3_vl_2b_full.json`):

| Model (files) | Load / VRAM | Pointing full-res | p50 / p95 | Notes |
|---|---|---|---|---|
| **Qwen3-VL-2B-Instruct** Q4_K_M + mmproj F16 (1.8 GiB files; fallback from ADR-003) | ~1.4 s to ready; **3,525 MiB** used | 5/7 (schema) / 4/7 (Opensky-style prompt, no schema) | 480 ms / 560 ms (schema run) | Warm repeated prompts ~100 ms; still misses 2–3 controls on this fixture in our harness, below 6/7 gate. Qwen3.5-4B was 4/7. **LFM3-VL-2B (7/7, 341 ms, 2.5 GiB) remains the only profile passing the pointing gate on this box today.** Keep Qwen3.5-4B as bilingual profile with pointing limitation documented; revisit templates/quant in Stage 7. |
