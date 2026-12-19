# Local model lab (scaffold)

Safe, reproducible scaffolding for **teacher-data generation** (via `omp`) and
**local QLoRA/evaluation experiments**. Nothing here installs packages, downloads
weights, commits artifacts, or stores credentials. All paths/commands that write
outputs are explicit.

> Status legend: **verified** = actually run on this machine on 2026-12-19;
> **repo-measured** = recorded in this repository's `models.toml`/`STATE.md`;
> **unverified** = plausible candidate, not tested here.

## 1. Non-interactive teachers (redacted)

Two teacher backends are supported by `teacher_generate.py`:

- **OpenCode current DeepSeek model (verified 2026-12-19):**
  `opencode-go/deepseek-v4.1-flash` returned `OK` via OpenCode's configured
  provider/auth (no API-key env vars set; no secrets copied):
  ```bash
  opencode run --standalone --format json -m opencode-go/deepseek-v4.1-flash "Reply with exactly OK"
  ```
  Runner prefix (model and prompt appended as `-m <model> <prompt>`):
  `--command-prefix "opencode run --standalone --format json" --teacher-model opencode-go/deepseek-v4.1-flash`
  (backend auto-detected as `opencode`, or force `--parse-format opencode`).
- **OMP GLM (`zai/glm-5.4`, verified):** see below.

## 1a. Non-interactive OMP teacher (redacted)

`omp` is `/home/sixpath/.local/bin/omp` (v19.4.9). Credentials currently live in
the OS keychain (`omp secrets list` reports `storage: OS keychain`); no API-key
environment variables are set in the shell, and `~/.omp/agent/models.yml` only
defines the local `llama-server` provider. Do not copy keychain/`agent.db`
contents into files or logs.

Safe minimal invocation pattern (**verified**, returns final text `OK`):

```bash
OMP=/home/sixpath/.local/bin/omp
"$OMP" --no-session --no-tools --no-extensions --no-skills --no-rules \
  --no-context-files --mode json -p --model zai/glm-5.4 "Reply with exactly OK"
```

Why these flags: `-p` is non-interactive, `--mode json` emits JSONL events,
`--no-session` avoids saving sessions, and the `--no-*` flags prevent repo
files/rules/skills/extensions/tools from changing teacher behavior.

Configured/available findings (2026-12-19, secrets never printed):

| Provider/model | Status | Notes |
| --- | --- | --- |
| `zai/glm-5.4` | **verified** | Default role in `~/.omp/agent/config.yml`; non-interactive prompt returned `OK`. Provider `zai` exposes 21 GLM catalog entries (GLM-4.x/5.x, including vision/flash variants). Other GLM IDs are **unverified** until probed. |
| `zai/glm-4.7-flash` | **unavailable (observed)** | Catalog entry exists; probe retried inside OMP and ended with HTTP 429 `GLM Coding Plan package has expired` / 529 overloaded retries, then aborted. Re-test only after plan/model availability is restored. |
| DeepSeek via `amazon-bedrock` | **unavailable** | Catalog lists `deepseek.v3-v1:0`, `deepseek.v3.2`, `deepseek.v3.2-v1:0`, `us.deepseek.r1-v1:0`; probe returned `Bedrock HTTP 403: The security token included in the request is invalid.` |
| `deepseek/deepseek-chat` | **unavailable** | Routed to OpenRouter; failed with `No API key found for openrouter.` |

No DeepSeek credential is configured inside OMP. For DeepSeek, use the OpenCode
prefix above (`opencode-go/deepseek-v4.1-flash`, verified); never put keys in argv,
`models.json`, prompts, or committed files.

### OMP DeepSeek availability

On this host OMP does not have a usable DeepSeek credential: Bedrock
`deepseek.*` returned 403 invalid security token and OpenRouter had no API key.
The current session's DeepSeek model works through OpenCode (`opencode-go/...`),
not OMP; GLM works through OMP (`zai/glm-5.4`).

### Teacher generation runner

`teacher_generate.py` uses only the Python standard library. It invokes the
teacher as:

```text
<command_prefix tokens...> --model <teacher_model> <prompt>
```

Default prefix (OMP):

```text
omp --no-session --no-tools --no-extensions --no-skills --no-rules --no-context-files --mode json -p
```

OpenCode DeepSeek prefix:

```text
opencode run --standalone --format json
```

Example (dry-run first, output outside git):

```bash
python3 scripts/model_lab/teacher_generate.py \
  --input /tmp/prompts.jsonl \
  --output ~/.cache/sky/model_lab/generated.jsonl \
  --teacher-model zai/glm-5.4 \
  --command-prefix "/home/sixpath/.local/bin/omp --no-session --no-tools --no-extensions --no-skills --no-rules --no-context-files --mode json -p" \
  --concurrency 2 --retries 1 --timeout 120 --dry-run
```

Remove `--dry-run` to execute. Output records include `schema_version`, `id`,
`lang`, `tags`, `prompt`, `response`, `status`, `teacher_model`, and `provenance`
(requested/observed model, `prompt_sha256`, UTC timestamp, duration, attempts,
usage). Failures are written as `status: "error"` rows and the process exits 1.

Input prompt JSONL shape (one object per line):

```json
{"schema_version": 1, "id": "en-0001", "lang": "en", "tags": ["lang:en", "planner"], "prompt": "..."}
```

Secret rules: neither script logs environment variables; errors are redacted for
common key/token patterns; `--dry-run` prints a redacted command preview without
prompt text; the runner never accepts or stores API keys as arguments. Inherit
the parent environment only when OMP needs an env-based credential; prefer the
OS keychain.

### Dataset validator

```bash
python3 scripts/model_lab/validate_dataset.py --input ~/.cache/sky/model_lab/generated.jsonl
python3 scripts/model_lab/validate_dataset.py --self-test
```

Checks: required fields, `schema_version == 1`, `id` format and uniqueness,
`lang` in `{en, fa}` with matching EN/FA tag (`lang:en`/`lang:fa`, or `en`/`fa`),
non-empty prompt/response, teacher model/provenance (`timestamp_utc`,
`prompt_sha256` matching the prompt), dedupe by `id` and prompt hash, and
secrets-like value rejection.

## 2. Candidate model matrix (unverified unless marked)

Rough parameter sizes are approximate; verify current upstream license/files
before downloading. Do not copy hashes/URLs from this table—pin exact artifacts
in `models.toml`/download manifest after verification.

| Category | Candidate | Rough params | License (check upstream) | Linux RTX 3080 Laptop 8 GB | Mac 16 GB | Status |
| --- | --- | --- | --- | --- | --- | --- |
| VLM / grounder | LFM3-VL-2B | ~1.9B | LFM Open License v1.0 (revenue cap) | Default profile, ~2.5 GiB measured | Candidate | **repo-measured** (`models.toml`) |
| VLM / bilingual | Qwen3.5-4B | ~4B | Apache-2.0 (vendor) | ~4.5 GiB measured, below pointing gate | Candidate | **repo-measured** (`models.toml`) |
| VLM / fallback | Qwen3-VL-2B-Instruct | ~2B | Apache-2.0 | ~3.5 GiB measured, below gate | Candidate | **repo-measured** (`models.toml`) |
| VLM small | SmolVLM2-2.2B-Instruct | ~2.2B | Apache-2.0 (unverified) | QLoRA/inference candidate | Candidate | **unverified** |
| Planner / router | Qwen3-0.6B / 1.7B | 0.6B / 1.7B | Apache-2.0 (unverified) | Fits QLoRA/inference | Candidate | **unverified** |
| Planner / decision | Qwen3-4B | ~4B | Apache-2.0 (unverified) | QLoRA 4-bit candidate | Candidate | **unverified** |
| Planner / decision | Gemma 3 1B / 4B | ~1B / ~4B | Gemma terms (unverified) | QLoRA 4-bit candidate | Candidate | **unverified** |
| Planner / decision | SmolLM3-3B | ~3B | Apache-2.0 (unverified) | QLoRA 4-bit candidate | Candidate | **unverified** |
| ASR EN+FA | Whisper large-v3-turbo | ~809M | MIT | Default ASR plan in repo (sidecar/GGUF) | Candidate | **repo-measured** (`models.toml`) |
| ASR EN+FA | Qwen3-ASR-0.6B | ~0.6B | Apache-2.0 (unverified) | Candidate | Candidate | **unverified** (repo open question) |
| TTS EN | Kokoro-82M | ~82M | Apache-2.0 | Default EN TTS plan (CPU) | Candidate | **repo-measured** (`models.toml`) |
| TTS FA | Cilla Lite | ~100M | CC-BY-NC-4.0 | Default FA sidecar (CPU; non-commercial) | Candidate | **repo-measured** (`models.toml`) |
| TTS EN+FA | tiny-ava v2 | ~8.2M | CC-BY-4.0 | Permissive candidate (ONNX, CPU) | Candidate | **unverified** (repo open question) |

The machine-readable list is `models.json`. Target-specific caveats: keep
model+mmproj+KV under ~5.5 GiB VRAM on the 8 GB laptop and stop other GPU
consumers (e.g. `qwen38-9b-distill` container); Mac 16 GB unified results are
**unverified** (no Mac measurements here).

## 3. Python / Unsloth QLoRA environment

Machine audit (2026-12-19, **verified**):

- `python3` 3.12.3; `pip` 24.0; `uv` 0.11.8; `venv` module available.
- `torch`, `transformers`, `unsloth` are **not installed** in the system Python.
- NVIDIA RTX 3080 Laptop GPU, 8192 MiB VRAM, driver reports CUDA 13.2;
  `nvidia-smi` works, `nvcc` not found on PATH, `libcudart.so.12` and
  `libcuda.so.1` exist.
- Free space: ~96 GiB on `/home`; existing `~/.cache/sky/models` is ~6.2 GiB.

Recommended isolated setup (**not run during this audit; unverified**). Keep the
venv and caches outside the repo:

```bash
VENV="$HOME/.cache/sky/model_lab/venv"
uv venv "$VENV" --python 3.12
# Install a CUDA PyTorch build matching the driver (uv can auto-select the
# backend; verify the printed wheel/CUDA version before downloading weights).
uv pip install --python "$VENV/bin/python" --torch-backend=auto torch torchvision
# Then install the QLoRA stack into the same venv:
uv pip install --python "$VENV/bin/python" unsloth unsloth_zoo transformers \
  datasets trl peft accelerate bitsandbytes
"$VENV/bin/python" -c "import torch; print(torch.__version__, torch.cuda.is_available())"
```

Do not run the install in this scaffold without checking free disk and upstream
compatibility; Unsloth/torch versions and CUDA wheel support are **unverified**
here. Keep HF caches under `~/.cache/sky/model_lab/` (or `HF_HOME`) rather than
committing weights.

### Suggested QLoRA + evaluation loop

1. Collect teacher prompts with `validate_dataset.py`-compatible EN/FA tags;
   generate with `teacher_generate.py`; validate output with
   `validate_dataset.py`. Split train/eval deterministically by `id`/prompt hash.
2. Convert validated JSONL to the chosen chat template (preserve `lang`/`tags`
   metadata). Keep EN/FA and task slices separate in the eval manifest.
3. Train only inside `~/.cache/sky/model_lab/` using 4-bit QLoRA (small rank,
   gradient checkpointing, sequence length bounded for 8 GB VRAM). Save
   adapters under the cache dir; never commit weights or generated datasets.
4. Evaluate on held-out prompts against the teacher baseline: schema/JSON
   validity, action allowlist/validator pass rate, EN/FA tag balance, latency,
   and VRAM. Record exact model revision/quantization, command, machine, and date.
5. Promote a candidate only after it passes repository gates in `docs/acceptance.md`
   and the fixture/live checks in `docs/testing.md`; update `STATE.md` with
   measured numbers and keep alternatives in `docs/open-questions.md`.

## 4. Self-checks

```bash
python3 scripts/model_lab/validate_dataset.py --self-test
python3 scripts/model_lab/teacher_generate.py --self-test
python3 scripts/model_lab/teacher_generate.py --help
```
