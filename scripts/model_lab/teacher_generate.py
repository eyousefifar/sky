#!/usr/bin/env python3
"""Generate teacher responses via a configurable OMP command prefix.

Reads prompt JSONL, invokes OMP non-interactively per prompt with bounded
concurrency/retries, and writes provenance-bearing response JSONL.

Standard library only. No credentials are stored or logged; credentials are
inherited from the parent environment / OMP's own keychain.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import hashlib
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

SCHEMA_VERSION = 1
DEFAULT_TEACHER_MODEL = "zai/glm-5.4"
DEFAULT_COMMAND_PREFIX = (
    "omp --no-session --no-tools --no-extensions --no-skills --no-rules "
    "--no-context-files --mode json -p"
)
OPENCODE_TEACHER_MODEL = "opencode-go/deepseek-v4.1-flash"
OPENCODE_COMMAND_PREFIX = "opencode run --standalone --format json"
SUPPORTED_BACKENDS = ("omp", "opencode")
MAX_CONCURRENCY = 16
MAX_RETRIES = 5

# Common credential-shaped substrings; used only to redact error/diagnostic text.
_SECRET_PATTERNS = [
    re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----", re.S),
    re.compile(r"\bsk-(?:ant-)?[A-Za-z0-9_-]{12,}\b"),
    re.compile(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{16,}\b"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{16,}\b"),
    re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
    re.compile(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b"),
    re.compile(r"\bAIza[0-9A-Za-z_-]{35}\b"),
    re.compile(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{16,}\b"),
    re.compile(
        r"(?i)\b(?:api[_-]?key|apikey|secret[_-]?key|access[_-]?token|auth[_-]?token|"
        r"client[_-]?secret|password|passwd)\b\s*[:=]\s*[\"']?[A-Za-z0-9._~+/=-]{12,}"
    ),
    re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"),
]


def redact(text: str) -> str:
    out = text
    for pat in _SECRET_PATTERNS:
        out = pat.sub("[REDACTED]", out)
    return out


def redact_argv(argv: list[str]) -> list[str]:
    redacted: list[str] = []
    hide_next = False
    for token in argv:
        if hide_next:
            redacted.append("[REDACTED]")
            hide_next = False
            continue
        if token.startswith("-") and any(
            k in token.lower() for k in ("api-key", "apikey", "token", "secret", "password")
        ):
            redacted.append(token)
            if "=" in token:
                redacted[-1] = token.split("=", 1)[0] + "=[REDACTED]"
            else:
                hide_next = True
            continue
        redacted.append(redact(token))
    return redacted


def utc_now() -> str:
    return dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


class GenerationError(RuntimeError):
    pass


def _content_text(content: Any) -> str:
    if isinstance(content, str):
        return content
    if not isinstance(content, list):
        return ""
    parts: list[str] = []
    for block in content:
        if isinstance(block, dict):
            if block.get("type") == "text" and isinstance(block.get("text"), str):
                parts.append(block["text"])
            elif "text" in block and isinstance(block.get("text"), str) and "type" not in block:
                parts.append(block["text"])
    return "".join(parts)


def parse_omp_jsonl(stdout: str) -> dict[str, Any]:
    """Extract final assistant text and metadata from `omp --mode json` events."""
    last_text = ""
    last_provider = None
    last_model = None
    last_usage: Any = None
    last_stop = None
    error_message = None
    error_status = None

    for raw in stdout.splitlines():
        line = raw.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            # Non-JSON stdout noise is ignored; if no assistant text is found
            # below, the caller reports a parse error.
            continue
        if not isinstance(event, dict):
            continue

        candidates: list[dict[str, Any]] = []
        if event.get("type") == "message_end" and isinstance(event.get("message"), dict):
            candidates.append(event["message"])
        elif event.get("type") == "turn_end" and isinstance(event.get("message"), dict):
            candidates.append(event["message"])
        elif event.get("type") == "agent_end" and isinstance(event.get("messages"), list):
            candidates.extend(m for m in event["messages"] if isinstance(m, dict))

        for msg in candidates:
            if msg.get("role") != "assistant":
                continue
            stop = msg.get("stopReason")
            if msg.get("provider") is not None:
                last_provider = msg.get("provider")
            if msg.get("model") is not None:
                last_model = msg.get("model")
            if msg.get("usage") is not None:
                last_usage = msg.get("usage")
            if stop is not None:
                last_stop = stop
            if stop == "error" or msg.get("errorMessage"):
                error_status = msg.get("errorStatus")
                error_message = str(msg.get("errorMessage") or "omp reported an error")
                continue
            text = _content_text(msg.get("content"))
            if text:
                last_text = text

    if error_message is not None:
        detail = f"OMP teacher error"
        if error_status is not None:
            detail += f" (status {error_status})"
        detail += f": {redact(error_message)}"
        raise GenerationError(detail)
    if not last_text:
        raise GenerationError(
            "no assistant text found in OMP JSON output "
            f"(stopReason={last_stop!r}, model={last_model!r})"
        )
    return {
        "response": last_text,
        "observed_provider": last_provider,
        "observed_model": last_model,
        "usage": last_usage,
        "stop_reason": last_stop,
    }


def parse_opencode_jsonl(stdout: str) -> dict[str, Any]:
    """Extract final assistant text from `opencode run --format json` events."""
    parts: list[str] = []
    observed_model = None
    observed_provider = None
    stop_reason = None
    usage: Any = None
    error_message = None
    for raw in stdout.splitlines():
        line = raw.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(event, dict):
            continue
        if event.get("model") is not None:
            observed_model = event.get("model")
        if event.get("provider") is not None:
            observed_provider = event.get("provider")
        if event.get("type") == "error":
            err = event.get("error") or event.get("message") or event
            error_message = str(err)
            continue
        if event.get("type") == "text":
            part = event.get("part")
            if isinstance(part, dict):
                if part.get("model") is not None:
                    observed_model = part.get("model")
                if isinstance(part.get("providerID"), str):
                    observed_provider = part.get("providerID")
                if isinstance(part.get("text"), str):
                    parts.append(part["text"])
        elif event.get("type") == "step_finish":
            part = event.get("part")
            if isinstance(part, dict):
                if part.get("reason") is not None:
                    stop_reason = part.get("reason")
                if part.get("tokens") is not None:
                    usage = part.get("tokens")
    if error_message is not None:
        raise GenerationError(f"OpenCode teacher error: {redact(error_message)}")
    text = "".join(parts)
    if not text:
        raise GenerationError(
            "no assistant text found in OpenCode JSON output "
            f"(stop_reason={stop_reason!r}, model={observed_model!r})"
        )
    return {
        "response": text,
        "observed_provider": observed_provider,
        "observed_model": observed_model,
        "usage": usage,
        "stop_reason": stop_reason,
    }


def detect_backend(prefix_tokens: list[str], requested: str) -> str:
    if requested != "auto":
        return requested
    first = Path(prefix_tokens[0]).name if prefix_tokens else ""
    return "opencode" if first == "opencode" else "omp"


def build_argv(
    prefix_tokens: list[str],
    teacher_model: str,
    prompt: str,
    backend: str = "omp",
) -> list[str]:
    model_flag = "-m" if backend == "opencode" else "--model"
    return [*prefix_tokens, model_flag, teacher_model, prompt]


def invoke_teacher(
    prefix_tokens: list[str],
    teacher_model: str,
    prompt: str,
    timeout_s: float,
    backend: str = "omp",
) -> dict[str, Any]:
    argv = build_argv(prefix_tokens, teacher_model, prompt, backend)
    proc = subprocess.run(
        argv,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=timeout_s,
        check=False,
    )
    if proc.returncode != 0:
        stderr_tail = redact((proc.stderr or "").strip()[-1000:])
        stdout_tail = redact((proc.stdout or "").strip()[-500:])
        raise GenerationError(
            f"teacher command exited {proc.returncode}: {stderr_tail or stdout_tail or 'no output'}"
        )
    if backend == "opencode":
        return parse_opencode_jsonl(proc.stdout)
    return parse_omp_jsonl(proc.stdout)


def _validate_prompt_record(line_no: int, obj: Any) -> dict[str, Any]:
    if not isinstance(obj, dict):
        raise ValueError(f"line {line_no}: expected JSON object")
    schema_version = obj.get("schema_version", SCHEMA_VERSION)
    if schema_version != SCHEMA_VERSION or isinstance(schema_version, bool):
        raise ValueError(f"line {line_no}: unsupported schema_version {schema_version!r}")
    rid = obj.get("id")
    if not isinstance(rid, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", rid):
        raise ValueError(f"line {line_no}: missing/invalid id")
    prompt = obj.get("prompt")
    if not isinstance(prompt, str) or not prompt.strip():
        raise ValueError(f"line {line_no} ({rid}): missing/empty prompt")
    return obj


def load_prompts(path: str) -> list[dict[str, Any]]:
    if path == "-":
        lines = sys.stdin.read().splitlines()
    else:
        lines = Path(path).read_text(encoding="utf-8").splitlines()
    records: list[dict[str, Any]] = []
    seen_ids: set[str] = set()
    for line_no, raw in enumerate(lines, start=1):
        if not raw.strip():
            continue
        try:
            obj = json.loads(raw)
            rec = _validate_prompt_record(line_no, obj)
        except json.JSONDecodeError as exc:
            raise ValueError(f"line {line_no}: invalid JSON: {exc}") from exc
        if rec["id"] in seen_ids:
            raise ValueError(f"line {line_no}: duplicate id {rec['id']!r}")
        seen_ids.add(rec["id"])
        records.append(rec)
    if not records:
        raise ValueError("input contains no prompt records")
    return records


def generate_one(
    rec: dict[str, Any],
    prefix_tokens: list[str],
    teacher_model: str,
    retries: int,
    retry_backoff: float,
    timeout_s: float,
    backend: str = "omp",
) -> dict[str, Any]:
    prompt = rec["prompt"]
    prompt_hash = sha256_text(prompt)
    start = time.monotonic()
    attempts = 0
    last_error: str | None = None
    result: dict[str, Any] | None = None

    for attempt in range(1, retries + 2):
        attempts = attempt
        try:
            result = invoke_teacher(
                prefix_tokens, teacher_model, prompt, timeout_s, backend
            )
            break
        except subprocess.TimeoutExpired:
            last_error = f"teacher command timed out after {timeout_s:g}s"
        except (GenerationError, OSError) as exc:
            last_error = redact(str(exc))
        if attempt <= retries and retry_backoff > 0:
            time.sleep(retry_backoff * attempt)

    duration_ms = round((time.monotonic() - start) * 1000.0, 2)
    timestamp = utc_now()
    base: dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "id": rec["id"],
        "prompt": prompt,
        "teacher_model": teacher_model,
    }
    for key in ("lang", "tags", "split", "source"):
        if key in rec:
            base[key] = rec[key]

    if result is None:
        base.update(
            {
                "status": "error",
                "error": last_error or "unknown error",
                "response": None,
                "provenance": {
                    "teacher_model": teacher_model,
                    "prompt_sha256": prompt_hash,
                    "timestamp_utc": timestamp,
                    "duration_ms": duration_ms,
                    "attempts": attempts,
                },
            }
        )
        return base

    usage = result.get("usage")
    if isinstance(usage, dict):
        # Keep JSON-safe usage metadata as returned by OMP.
        provenance_usage = usage
    else:
        provenance_usage = None
    base.update(
        {
            "status": "ok",
            "response": result["response"],
            "provenance": {
                "teacher_model": teacher_model,
                "observed_provider": result.get("observed_provider"),
                "observed_model": result.get("observed_model"),
                "prompt_sha256": prompt_hash,
                "timestamp_utc": timestamp,
                "duration_ms": duration_ms,
                "attempts": attempts,
                "stop_reason": result.get("stop_reason"),
                "usage": provenance_usage,
            },
        }
    )
    return base


def _parse_prefix(prefix: str) -> list[str]:
    tokens = shlex.split(prefix)
    if not tokens:
        raise ValueError("--command-prefix is empty")
    for tok in tokens:
        if tok in ("--model", "-m") or tok.startswith("--model="):
            raise ValueError(
                "--command-prefix must not include --model/-m; use --teacher-model"
            )
    return tokens


def run_self_test() -> int:
    with tempfile.TemporaryDirectory(prefix="sky_teacher_selftest_") as tmp:
        tmp_path = Path(tmp)
        fake = tmp_path / "fake_omp.py"
        fake.write_text(
            "import json, sys\n"
            "print(json.dumps({'type': 'session', 'version': 3}))\n"
            "print(json.dumps({'type': 'message_end', 'message': {\n"
            "  'role': 'assistant', 'provider': 'fake', 'model': 'fake-1',\n"
            "  'stopReason': 'stop', 'content': [{'type': 'text', 'text': 'OK'}],\n"
            "  'usage': {'input': 1, 'output': 1}\n"
            "}}))\n"
            "print(json.dumps({'type': 'agent_end', 'messages': [\n"
            "  {'role': 'assistant', 'content': [{'type': 'text', 'text': 'OK'}]}\n"
            "]}))\n",
            encoding="utf-8",
        )
        inp = tmp_path / "prompts.jsonl"
        out = tmp_path / "out.jsonl"
        prompts = [
            {
                "schema_version": 1,
                "id": "en-0001",
                "lang": "en",
                "tags": ["lang:en", "planner"],
                "prompt": "Reply with exactly OK",
            },
            {
                "schema_version": 1,
                "id": "fa-0001",
                "lang": "fa",
                "tags": ["lang:fa", "planner"],
                "prompt": "فقط OK را برگردان",
            },
        ]
        inp.write_text(
            "".join(json.dumps(p, ensure_ascii=False) + "\n" for p in prompts),
            encoding="utf-8",
        )
        prefix = f"{shlex.quote(sys.executable)} {shlex.quote(str(fake))}"
        argv = [
            sys.executable,
            str(Path(__file__).resolve()),
            "--input",
            str(inp),
            "--output",
            str(out),
            "--teacher-model",
            "fake/teacher",
            "--command-prefix",
            prefix,
            "--concurrency",
            "2",
            "--retries",
            "0",
            "--timeout",
            "10",
        ]
        proc = subprocess.run(argv, capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            print(proc.stdout)
            print(proc.stderr, file=sys.stderr)
            raise SystemExit("teacher_generate self-test: generation failed")
        lines = [json.loads(x) for x in out.read_text(encoding="utf-8").splitlines() if x.strip()]
        if len(lines) != 2:
            raise SystemExit(f"teacher_generate self-test: expected 2 records, got {len(lines)}")
        for rec, expected in zip(lines, prompts):
            if rec["id"] != expected["id"] or rec["status"] != "ok":
                raise SystemExit("teacher_generate self-test: bad id/status")
            if rec["response"] != "OK":
                raise SystemExit("teacher_generate self-test: bad response")
            prov = rec["provenance"]
            for key in ("teacher_model", "prompt_sha256", "timestamp_utc", "duration_ms", "attempts"):
                if key not in prov:
                    raise SystemExit(f"teacher_generate self-test: missing provenance.{key}")
            if prov["prompt_sha256"] != sha256_text(expected["prompt"]):
                raise SystemExit("teacher_generate self-test: prompt hash mismatch")
            if prov["observed_model"] != "fake-1" or prov["observed_provider"] != "fake":
                raise SystemExit("teacher_generate self-test: observed metadata mismatch")

        dry_out = tmp_path / "dry.jsonl"
        dry = subprocess.run(
            [
                sys.executable,
                str(Path(__file__).resolve()),
                "--input",
                str(inp),
                "--output",
                str(dry_out),
                "--command-prefix",
                "definitely-not-a-real-command --api-key topsecretvalue123",
                "--teacher-model",
                "fake/teacher",
                "--dry-run",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if dry.returncode != 0:
            print(dry.stdout)
            print(dry.stderr, file=sys.stderr)
            raise SystemExit("teacher_generate self-test: dry-run failed")
        if dry_out.exists():
            raise SystemExit("teacher_generate self-test: dry-run wrote output")
        if "topsecretvalue123" in dry.stdout:
            raise SystemExit("teacher_generate self-test: dry-run leaked secret-like arg")
        if "Reply with exactly OK" in dry.stdout:
            raise SystemExit("teacher_generate self-test: dry-run printed prompt text")

        # OpenCode JSON backend self-test.
        fake_oc = tmp_path / "fake_oc.py"
        fake_oc.write_text(
            "import json\n"
            "print(json.dumps({'type': 'step_start', 'model': 'deepseek-v4.1-flash'}))\n"
            "print(json.dumps({'type': 'text', 'part': {'type': 'text', 'text': 'OK'}}))\n"
            "print(json.dumps({'type': 'step_finish', 'part': {'reason': 'stop', 'tokens': {'input': 1, 'output': 1}}}))\n",
            encoding="utf-8",
        )
        oc_in = tmp_path / "oc_prompts.jsonl"
        oc_out = tmp_path / "oc_out.jsonl"
        oc_in.write_text(
            json.dumps(prompts[0]) + "\n", encoding="utf-8"
        )
        oc_prefix = f"{shlex.quote(sys.executable)} {shlex.quote(str(fake_oc))}"
        oc = subprocess.run(
            [
                sys.executable,
                str(Path(__file__).resolve()),
                "--input",
                str(oc_in),
                "--output",
                str(oc_out),
                "--teacher-model",
                "opencode-go/deepseek-v4.1-flash",
                "--command-prefix",
                oc_prefix,
                "--parse-format",
                "opencode",
                "--retries",
                "0",
                "--timeout",
                "10",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if oc.returncode != 0:
            print(oc.stdout)
            print(oc.stderr, file=sys.stderr)
            raise SystemExit("teacher_generate self-test: opencode backend failed")
        oc_rec = json.loads(oc_out.read_text(encoding="utf-8").splitlines()[0])
        if oc_rec["status"] != "ok" or oc_rec["response"] != "OK":
            raise SystemExit("teacher_generate self-test: opencode bad response")
        if oc_rec["provenance"]["observed_model"] != "deepseek-v4.1-flash":
            raise SystemExit("teacher_generate self-test: opencode bad metadata")
    print("SELF-TEST OK: teacher_generate")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Generate teacher responses from prompt JSONL via an OMP/OpenCode "
            "command prefix. Writes JSONL with provenance."
        )
    )
    parser.add_argument("--input", "-i", help="Input prompts JSONL path (or - for stdin)")
    parser.add_argument("--output", "-o", help="Output responses JSONL path (or - for stdout)")
    parser.add_argument(
        "--teacher-model",
        default=DEFAULT_TEACHER_MODEL,
        help=f"Model passed to the teacher prefix as --model/-m (default: {DEFAULT_TEACHER_MODEL})",
    )
    parser.add_argument(
        "--command-prefix",
        default=DEFAULT_COMMAND_PREFIX,
        help=(
            "Teacher command prefix (shell-quoted tokens; --model/-m and prompt are "
            f"appended). Default: {DEFAULT_COMMAND_PREFIX}. For the current OpenCode "
            f"DeepSeek model use: {OPENCODE_COMMAND_PREFIX}"
        ),
    )
    parser.add_argument(
        "--parse-format",
        choices=("auto", "omp", "opencode"),
        default="auto",
        help=(
            "JSONL event parser for the teacher output (default auto: opencode if "
            "command basename is opencode, else omp)"
        ),
    )
    parser.add_argument("--concurrency", type=int, default=2, help="Parallel teacher calls (1-16; default 2)")
    parser.add_argument("--retries", type=int, default=1, help="Retries per prompt after first failure (0-5; default 1)")
    parser.add_argument(
        "--retry-backoff",
        type=float,
        default=1.0,
        help="Base backoff seconds between retries (default 1.0; multiplies by attempt)",
    )
    parser.add_argument("--timeout", type=float, default=120.0, help="Per-attempt timeout seconds (default 120)")
    parser.add_argument("--dry-run", action="store_true", help="Validate input and print redacted planned commands; do not invoke teacher or write output")
    parser.add_argument("--force", action="store_true", help="Allow overwriting an existing output file")
    parser.add_argument("--self-test", action="store_true", help="Run local fake-teacher self-test and exit")
    args = parser.parse_args(argv)

    if args.self_test:
        return run_self_test()

    if not args.input or not args.output:
        parser.error("--input and --output are required (unless --self-test)")
    if not (1 <= args.concurrency <= MAX_CONCURRENCY):
        parser.error(f"--concurrency must be between 1 and {MAX_CONCURRENCY}")
    if not (0 <= args.retries <= MAX_RETRIES):
        parser.error(f"--retries must be between 0 and {MAX_RETRIES}")
    if args.timeout <= 0:
        parser.error("--timeout must be > 0")
    if args.retry_backoff < 0:
        parser.error("--retry-backoff must be >= 0")
    if not args.teacher_model.strip():
        parser.error("--teacher-model must be non-empty")

    try:
        prefix_tokens = _parse_prefix(args.command_prefix)
        backend = detect_backend(prefix_tokens, args.parse_format)
        records = load_prompts(args.input)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if args.dry_run:
        for rec in records:
            planned = build_argv(prefix_tokens, args.teacher_model, rec["prompt"], backend)
            preview = [
                f"<prompt sha256={sha256_text(rec['prompt'])}>"
                if tok == rec["prompt"]
                else tok
                for tok in planned
            ]
            print(
                json.dumps(
                    {
                        "event": "dry_run",
                        "id": rec["id"],
                        "teacher_model": args.teacher_model,
                        "prompt_sha256": sha256_text(rec["prompt"]),
                        "argv_preview": redact_argv(preview),
                    },
                    sort_keys=True,
                    ensure_ascii=False,
                )
            )
        print(f"dry-run: {len(records)} prompt(s) validated; no teacher calls made", file=sys.stderr)
        return 0

    if args.output != "-" and Path(args.output).exists() and not args.force:
        print(f"error: output exists: {args.output} (use --force to overwrite)", file=sys.stderr)
        return 2

    results: list[dict[str, Any] | None] = [None] * len(records)
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.concurrency) as pool:
        futures = {
            pool.submit(
                generate_one,
                rec,
                prefix_tokens,
                args.teacher_model,
                args.retries,
                args.retry_backoff,
                args.timeout,
                backend,
            ): idx
            for idx, rec in enumerate(records)
        }
        for fut in concurrent.futures.as_completed(futures):
            idx = futures[fut]
            results[idx] = fut.result()

    output_lines = [
        json.dumps(rec, ensure_ascii=False, sort_keys=True)
        for rec in results
        if rec is not None
    ]
    payload = "\n".join(output_lines) + "\n"

    if args.output == "-":
        sys.stdout.write(payload)
    else:
        out_path = Path(args.output)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        tmp_path = out_path.with_name(out_path.name + f".tmp.{os.getpid()}")
        tmp_path.write_text(payload, encoding="utf-8")
        os.replace(tmp_path, out_path)

    ok_count = sum(1 for r in results if r is not None and r.get("status") == "ok")
    err_count = len(results) - ok_count
    dest = "stdout" if args.output == "-" else args.output
    print(f"generated {ok_count} ok, {err_count} error -> {dest}", file=sys.stderr)
    return 0 if err_count == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
