#!/usr/bin/env python3
"""Deterministic validator for model-lab dataset JSONL records.

Checks required fields, schema version, EN/FA language tags, provenance,
duplicate ids/prompts, and rejects secret-like values.

Standard library only. Use `--self-test` for a self-contained fixture check.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import re
import sys
import tempfile
from pathlib import Path
from typing import Any

SCHEMA_VERSION = 1
MAX_ERRORS = 100

ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
LANG_TAG_RE = re.compile(r"^(?:lang:)?(en|fa)$")

REQUIRED_FIELDS = (
    "schema_version",
    "id",
    "lang",
    "tags",
    "prompt",
    "response",
    "teacher_model",
    "provenance",
)

SECRET_PATTERNS = [
    ("private_key_block", re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----")),
    ("openai_like_key", re.compile(r"\bsk-(?:ant-)?[A-Za-z0-9_-]{16,}\b")),
    ("github_token", re.compile(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b")),
    ("github_pat", re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b")),
    ("aws_access_key_id", re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b")),
    ("slack_token", re.compile(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b")),
    ("google_api_key", re.compile(r"\bAIza[0-9A-Za-z_-]{35}\b")),
    ("bearer_token", re.compile(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{20,}\b")),
    (
        "secret_assignment",
        re.compile(
            r"(?i)\b(?:api[_-]?key|apikey|secret[_-]?key|access[_-]?token|auth[_-]?token|"
            r"client[_-]?secret|password|passwd)\b\s*[:=]\s*[\"']?[A-Za-z0-9._~+/=-]{12,}"
        ),
    ),
    (
        "jwt",
        re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"),
    ),
]


def _iso_utc_valid(value: Any) -> bool:
    if not isinstance(value, str) or not value:
        return False
    text = value[:-1] + "+00:00" if value.endswith("Z") else value
    try:
        parsed = dt.datetime.fromisoformat(text)
    except ValueError:
        return False
    return parsed.tzinfo is not None


def _iter_strings(value: Any, path: str):
    if isinstance(value, str):
        yield path, value
    elif isinstance(value, dict):
        for key, val in value.items():
            if isinstance(key, str):
                yield f"{path}.{key}", key
            yield from _iter_strings(val, f"{path}.{key}")
    elif isinstance(value, list):
        for idx, val in enumerate(value):
            yield from _iter_strings(val, f"{path}[{idx}]")


def _check_secrets(record: dict[str, Any], label: str, errors: list[str]) -> None:
    for path, text in _iter_strings(record, "$"):
        for name, pat in SECRET_PATTERNS:
            if pat.search(text):
                errors.append(f"{label}: secret-like value rejected ({name}) at {path}")


def validate_record(
    record: Any,
    label: str,
    seen_ids: dict[str, str],
    seen_prompt_hashes: dict[str, str],
) -> list[str]:
    errors: list[str] = []
    if not isinstance(record, dict):
        return [f"{label}: record must be a JSON object"]

    for field in REQUIRED_FIELDS:
        if field not in record:
            errors.append(f"{label}: missing required field {field!r}")

    if "schema_version" in record:
        sv = record.get("schema_version")
        if isinstance(sv, bool) or sv != SCHEMA_VERSION:
            errors.append(f"{label}: schema_version must be {SCHEMA_VERSION}, got {sv!r}")

    rid = record.get("id")
    if not isinstance(rid, str) or not ID_RE.fullmatch(rid):
        errors.append(f"{label}: invalid id (expected {ID_RE.pattern})")
        rid_for_msg = "<invalid-id>"
    else:
        rid_for_msg = rid
        label = f"{label} [{rid}]"
        if rid in seen_ids:
            errors.append(f"{label}: duplicate id (already seen at {seen_ids[rid]})")
        else:
            seen_ids[rid] = label

    lang = record.get("lang")
    if lang not in ("en", "fa"):
        errors.append(f"{label}: lang must be 'en' or 'fa', got {lang!r}")

    tags = record.get("tags")
    if not isinstance(tags, list) or not tags or not all(isinstance(t, str) and t.strip() for t in tags):
        errors.append(f"{label}: tags must be a non-empty list of non-empty strings")
    else:
        lang_tags = []
        for tag in tags:
            m = LANG_TAG_RE.fullmatch(tag.strip())
            if m:
                lang_tags.append(m.group(1))
            elif tag.strip().startswith("lang:"):
                errors.append(f"{label}: unsupported language tag {tag!r}")
        if not lang_tags:
            errors.append(f"{label}: tags must include an EN/FA tag (lang:en, lang:fa, en, or fa)")
        elif any(t != lang for t in lang_tags):
            errors.append(f"{label}: language tags {sorted(set(lang_tags))} do not match lang={lang!r}")

    prompt = record.get("prompt")
    prompt_ok = isinstance(prompt, str) and bool(prompt.strip())
    if not prompt_ok:
        errors.append(f"{label}: prompt must be a non-empty string")
    else:
        prompt_hash = hashlib.sha256(prompt.encode("utf-8")).hexdigest()
        if prompt_hash in seen_prompt_hashes:
            errors.append(
                f"{label}: duplicate prompt content (already seen at {seen_prompt_hashes[prompt_hash]})"
            )
        else:
            seen_prompt_hashes[prompt_hash] = label

    response = record.get("response")
    if not isinstance(response, str) or not response.strip():
        errors.append(f"{label}: response must be a non-empty string")

    status = record.get("status")
    if status is not None and status != "ok":
        errors.append(f"{label}: status must be 'ok' when present, got {status!r}")

    teacher = record.get("teacher_model")
    if not isinstance(teacher, str) or not teacher.strip():
        errors.append(f"{label}: teacher_model must be a non-empty string")

    prov = record.get("provenance")
    if not isinstance(prov, dict):
        if "provenance" in record:
            errors.append(f"{label}: provenance must be an object")
    else:
        ts = prov.get("timestamp_utc")
        if not _iso_utc_valid(ts):
            errors.append(f"{label}: provenance.timestamp_utc must be an ISO-8601 timestamp with timezone")
        prov_model = prov.get("teacher_model")
        if prov_model is not None and isinstance(teacher, str) and prov_model != teacher:
            errors.append(f"{label}: provenance.teacher_model does not match teacher_model")
        prov_hash = prov.get("prompt_sha256")
        if not isinstance(prov_hash, str) or not SHA256_RE.fullmatch(prov_hash):
            errors.append(f"{label}: provenance.prompt_sha256 must be 64 lowercase hex chars")
        elif prompt_ok and prov_hash != hashlib.sha256(prompt.encode("utf-8")).hexdigest():
            errors.append(f"{label}: provenance.prompt_sha256 does not match prompt")

    _check_secrets(record, label, errors)
    return errors


def validate_records(records: list[Any]) -> tuple[list[str], int]:
    errors: list[str] = []
    seen_ids: dict[str, str] = {}
    seen_prompts: dict[str, str] = {}
    for idx, record in enumerate(records, start=1):
        rec_errors = validate_record(record, f"record {idx}", seen_ids, seen_prompts)
        errors.extend(rec_errors)
        if len(errors) >= MAX_ERRORS:
            errors = errors[:MAX_ERRORS]
            errors.append(f"error limit reached ({MAX_ERRORS}); further errors suppressed")
            break
    return errors, len(records)


def load_jsonl(path: str) -> tuple[list[Any], list[str]]:
    errors: list[str] = []
    records: list[Any] = []
    lines = sys.stdin.read().splitlines() if path == "-" else Path(path).read_text(encoding="utf-8").splitlines()
    for line_no, raw in enumerate(lines, start=1):
        if not raw.strip():
            continue
        try:
            records.append(json.loads(raw))
        except json.JSONDecodeError as exc:
            errors.append(f"line {line_no}: invalid JSON: {exc}")
    return records, errors


def run_self_test() -> int:
    base_ts = "2026-12-19T00:00:00Z"

    def make_record(rid: str, lang: str, prompt: str, response: str = "OK") -> dict[str, Any]:
        return {
            "schema_version": 1,
            "id": rid,
            "lang": lang,
            "tags": [f"lang:{lang}", "planner"],
            "prompt": prompt,
            "response": response,
            "teacher_model": "zai/glm-5.4",
            "provenance": {
                "teacher_model": "zai/glm-5.4",
                "prompt_sha256": hashlib.sha256(prompt.encode("utf-8")).hexdigest(),
                "timestamp_utc": base_ts,
            },
        }

    checks = 0
    valid = [
        make_record("en-0001", "en", "Reply with exactly OK"),
        make_record("fa-0001", "fa", "فقط OK را برگردان"),
    ]
    with tempfile.TemporaryDirectory(prefix="sky_validator_selftest_") as tmp:
        path = Path(tmp) / "valid.jsonl"
        path.write_text(
            "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in valid),
            encoding="utf-8",
        )
        loaded, load_errors = load_jsonl(str(path))
        errs, _ = validate_records(loaded)
        if load_errors or errs:
            raise SystemExit(f"self-test valid fixture failed: {load_errors + errs}")
        checks += 1

    # Each mutation must produce at least one error.
    fake_secret = "sk-" + "Z" * 24
    mutations: list[tuple[str, dict[str, Any], str]] = []

    bad_schema = make_record("en-0002", "en", "schema test")
    bad_schema["schema_version"] = 2
    mutations.append(("bad schema_version", bad_schema, "schema_version"))

    bad_lang = make_record("en-0003", "de", "lang test")
    mutations.append(("unsupported lang", bad_lang, "lang must be"))

    bad_tag = make_record("en-0004", "en", "tag test")
    bad_tag["tags"] = ["planner"]
    mutations.append(("missing language tag", bad_tag, "EN/FA tag"))

    conflict_tag = make_record("en-0005", "en", "conflict tag test")
    conflict_tag["tags"] = ["lang:en", "lang:fa"]
    mutations.append(("conflicting language tag", conflict_tag, "do not match lang"))

    missing_response = make_record("en-0006", "en", "missing response")
    del missing_response["response"]
    mutations.append(("missing response", missing_response, "missing required field 'response'"))

    bad_hash = make_record("en-0007", "en", "hash test")
    bad_hash["provenance"]["prompt_sha256"] = "0" * 64
    mutations.append(("bad prompt hash", bad_hash, "does not match prompt"))

    bad_ts = make_record("en-0008", "en", "timestamp test")
    bad_ts["provenance"]["timestamp_utc"] = "not-a-timestamp"
    mutations.append(("bad timestamp", bad_ts, "timestamp_utc"))

    secret_rec = make_record("en-0009", "en", "secret test", f"value {fake_secret}")
    mutations.append(("secret-like response", secret_rec, "secret-like value rejected"))

    for name, rec, needle in mutations:
        errs, _ = validate_records([rec])
        if not errs or not any(needle in e for e in errs):
            raise SystemExit(f"self-test mutation '{name}' not rejected as expected: {errs}")
        checks += 1

    dup_id = [
        make_record("dup-0001", "en", "first prompt"),
        make_record("dup-0001", "en", "second prompt"),
    ]
    errs, _ = validate_records(dup_id)
    if not any("duplicate id" in e for e in errs):
        raise SystemExit(f"self-test duplicate id not rejected: {errs}")
    checks += 1

    dup_prompt = [
        make_record("dup-0002", "en", "same prompt text"),
        make_record("dup-0003", "en", "same prompt text"),
    ]
    errs, _ = validate_records(dup_prompt)
    if not any("duplicate prompt content" in e for e in errs):
        raise SystemExit(f"self-test duplicate prompt not rejected: {errs}")
    checks += 1

    print(f"SELF-TEST OK: validate_dataset checks={checks}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate model-lab dataset JSONL records.")
    parser.add_argument("--input", "-i", help="Dataset JSONL path (or - for stdin)")
    parser.add_argument("--self-test", action="store_true", help="Run deterministic built-in fixture checks")
    parser.add_argument("--quiet", action="store_true", help="Suppress per-error output; print JSON summary only")
    args = parser.parse_args(argv)

    if args.self_test:
        return run_self_test()
    if not args.input:
        parser.error("--input is required (or use --self-test)")

    try:
        records, load_errors = load_jsonl(args.input)
    except OSError as exc:
        print(f"error: cannot read input: {exc}", file=sys.stderr)
        return 2

    errors, count = validate_records(records)
    all_errors = load_errors + errors
    summary = {
        "records": count,
        "errors": len(all_errors),
        "valid": len(all_errors) == 0 and count > 0,
    }
    if count == 0 and not all_errors:
        all_errors.append("input contains no records")
        summary["errors"] = 1
        summary["valid"] = False
    if not args.quiet:
        for err in all_errors:
            print(f"ERROR: {err}", file=sys.stderr)
    print(json.dumps(summary, sort_keys=True))
    return 0 if summary["valid"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
