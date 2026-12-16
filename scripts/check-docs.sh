#!/usr/bin/env bash
# Validate docs links, strict models.toml, IDs, and banned stale terms.
set -euo pipefail
cd "$(dirname "$0")/.."

python3 - <<'PY'
import json, pathlib, re, sys, tomllib

root = pathlib.Path('.')
errors = []

def fail(msg):
    errors.append(msg)

# 1. Local markdown links (skip read-only upstream clone and reference archive links
#    that point at historical prior-art paths).
md_files = [root/'README.md', root/'GOAL.md', root/'AGENTS.md', root/'ROADMAP.md',
            root/'STATE.md'] + sorted((root/'docs').rglob('*.md'))
for p in md_files:
    if 'upstream-opensky' in p.parts or 'reference' in p.parts:
        continue
    text = p.read_text(errors='ignore')
    for m in re.finditer(r'\[[^\]]*\]\(([^)#]+)(?:#[^)]*)?\)', text):
        target = m.group(1).strip()
        if target.startswith(('http://', 'https://', '#', 'mailto:')):
            continue
        if not (p.parent / target).exists():
            fail(f'broken link: {p}: {target}')

# 2. Normative files: no stale doc references / placeholder terms.
normative = [root/'README.md', root/'GOAL.md', root/'AGENTS.md', root/'ROADMAP.md',
             root/'STATE.md', root/'models.toml'] + [
    p for p in sorted((root/'docs').rglob('*.md'))
    if 'reference' not in p.parts
]
for p in normative:
    text = p.read_text(errors='ignore')
    for pat, label in [
        (r'\bTODO\.md\b', 'stale TODO.md reference'),
        (r'\bPLAN\.md\b', 'stale PLAN.md reference'),
        (r'docs/decisions/', 'stale docs/decisions/ reference'),
        (r'docs/research/', 'stale docs/research/ reference'),
        (r'\bTBD\b|\bFIXME\b', 'placeholder TBD/FIXME'),
        (r'not created yet|no app code yet', 'stale pre-code claim'),
        (r'verify in Stage', 'vague verify-in-stage requirement'),
    ]:
        if re.search(pat, text, re.I):
            fail(f'{p}: {label}')

# 3. models.toml strict manifest + profile resolution.
try:
    cfg = tomllib.loads((root/'models.toml').read_text())
except Exception as e:
    fail(f'models.toml parse error: {e}')
    cfg = {}
if cfg.get('schema') != 1:
    fail('models.toml: schema must be 1')
models = cfg.get('models', {})
speech = cfg.get('speech', {})
asr = speech.get('asr', {})
tts = speech.get('tts', {})
profiles = cfg.get('profiles', {})
if not models:
    fail('models.toml: no models')
hex64 = re.compile(r'^[0-9a-f]{64}$')
for mid, m in models.items():
    files = m.get('files') or []
    if not files:
        fail(f'models.toml: model {mid} has no files')
    for f in files:
        if not isinstance(f.get('sha256'), str) or not hex64.match(f['sha256']):
            fail(f'models.toml: {mid}/{f.get("name")} missing valid sha256')
        if not (isinstance(f.get('size_mib'), (int, float)) and f['size_mib'] > 0):
            fail(f'models.toml: {mid}/{f.get("name")} invalid size_mib')
        if not (isinstance(f.get('size_bytes'), int) and f['size_bytes'] > 0):
            fail(f'models.toml: {mid}/{f.get("name")} missing/invalid exact size_bytes')
    if m.get('role') in ('vision', 'omni') and not any(f.get('role') == 'mmproj' for f in files):
        fail(f'models.toml: vision model {mid} has no mmproj file')
for pid, pr in profiles.items():
    for field, table, kind in [
        ('model', models, 'model'),
        ('speech_asr', asr, 'asr'),
        ('speech_tts_en', tts, 'tts'),
        ('speech_tts_fa', tts, 'tts'),
    ]:
        val = pr.get(field)
        if not isinstance(val, str) or not val.strip():
            fail(f'models.toml: profile {pid} missing concrete {field}')
            continue
        if ' or ' in val.lower() or ',' in val or ' ' in val.strip():
            fail(f'models.toml: profile {pid} {field} is not a concrete id: {val!r}')
        if val not in table:
            fail(f'models.toml: profile {pid} {field} references unknown {kind} id {val!r}')
    if 'models' in pr and pr['models'] is not None:
        fail(f'models.toml: profile {pid} uses multi-model `models`; strict v1 requires one `model`')
for required in ('linux_fast', 'mac_m4_16gb'):
    if required not in profiles:
        fail(f'models.toml: missing required profile {required}')

# 4. Requirement IDs and acceptance IDs consistency.
contracts = sorted((root/'docs'/'contracts').glob('*.md'))
defined_req = set()
for p in contracts:
    text = p.read_text()
    for m in re.finditer(r'^##+ (R-[A-Z]+-\d+)', text, re.M):
        rid = m.group(1)
        if rid in defined_req:
            fail(f'duplicate requirement id {rid} in {p}')
        defined_req.add(rid)
if not defined_req:
    fail('no R-* requirement headings found in docs/contracts')
for p in normative:
    if p.suffix != '.md':
        continue
    text = p.read_text(errors='ignore')
    for m in re.finditer(r'\bR-[A-Z]+(?:-[A-Z0-9]+)+\b', text):
        rid = m.group(0)
        if rid not in defined_req:
            fail(f'{p}: unknown requirement id {rid}')
    # OQ IDs must resolve to the open-questions ledger.
open_questions = (root/'docs'/'open-questions.md').read_text()
defined_oq = set(re.findall(r'^\| (OQ-[A-Z]+-\d+) \|', open_questions, re.M))
for p in normative:
    if p.suffix != '.md':
        continue
    text = p.read_text(errors='ignore')
    for oq in re.findall(r'\bOQ-[A-Z]+-\d+\b', text):
        if oq not in defined_oq:
            fail(f'{p}: unknown open-question id {oq}')
acceptance = (root/'docs'/'acceptance.md').read_text()
defined_acc = set(re.findall(r'`(A-[A-Z0-9-]+)`', acceptance))
for p in normative:
    if p.suffix != '.md':
        continue
    text = p.read_text(errors='ignore')
    for aid in re.findall(
        r'\bA-(?:FAST|VOICE|ASR|OVERLAY|VISION|TASK|SAFETY|CANCEL|APPROVAL|TAKEOVER|BARGE|RESOURCES|SPEECH|GPUI|QUALITY)[A-Z0-9-]*\b',
        text,
    ):
        if aid not in defined_acc:
            fail(f'{p}: unknown acceptance id {aid}')
# every acceptance id should be mentioned in ROADMAP or testing (coverage)
roadmap_testing = (root/'ROADMAP.md').read_text() + (root/'docs'/'testing.md').read_text()
for aid in sorted(defined_acc):
    if aid not in roadmap_testing:
        fail(f'docs/acceptance.md: acceptance id {aid} not referenced by ROADMAP/testing')

# 5. Decisions register sanity.
dec = (root/'docs'/'decisions.md').read_text()
dids = re.findall(r'^\| (D-\d{3}) \|', dec, re.M)
if len(dids) != len(set(dids)) or not dids:
    fail('docs/decisions.md: missing or duplicate D-* ids')

if errors:
    print('check-docs: FAILED')
    for e in errors:
        print(' -', e)
    sys.exit(1)
print(f'check-docs: OK ({len(models)} models, {len(profiles)} profiles, '
      f'{len(defined_req)} requirements, {len(defined_acc)} acceptance ids, '
      f'{len(dids)} decisions)')
PY
