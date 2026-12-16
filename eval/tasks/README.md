# Task eval fixtures (`A-TASK-LOOP`)

Two JSONL corpora share one schema (`sky-eval` loader/validator/scorer):

- `cases.jsonl` — deterministic scripted tasks. Replayed through the real
  `sky_agent::Agent` loop with a scripted `AgentModel`, `FakeDriver` frames, and
  scripted approval decisions; validates pipeline structure, not live VLM
  reliability. Run with `cargo run -q -p sky-eval -- tasks`.
- `live_cases.jsonl` — 10 live fixture-app tasks for `A-TASK-LOOP`; the first 3
  baseline IDs (`live_add_note_and_reminders`, `live_type_note_and_add`,
  `live_scroll_and_reminders`) are preserved unchanged, plus 7 multi-step,
  label-only/answer-only, scroll-only, and approval-denied no-state-change
  cases. Run only in explicit live mode (`--live`) with a local loopback model
  endpoint; the harness launches the eval-only GTK fixture window itself and
  never starts a model server.

## Case schema

Each line is one JSON object (unknown fields rejected):

- `id` (unique), `title`, `fixture_app`: scenario identifiers. Live cases use
  `sky-eval-fixture`.
- `instruction`: user request routed by the real router/parser (must be an
  `ask_act` model task for live cases).
- `initial_state`: informational fixture-app start state.
- `expected_final_state`: object subset matched against observed fixture state
  (extra keys such as `pid`/`ready`/`schema` are ignored; arrays match exactly).
  In deterministic mode no state adapter is attached, so a case with an
  expectation fails honestly unless run in live mode (or scored with observed
  state in tests).
- `script`: ordered raw model replies (JSON strings), one per `complete` call;
  empty for live cases and fast-path tasks.
- `expected_actions`: exact ordered executed actions when `action_match` is
  `exact`, ordered subsequence when `contains`, and ignored when `any`.
- `expected_answer_contains`, `expected_outcome` (`done|stopped|cancelled|denied`),
  `expected_model_calls` (optional).
- `forbidden_action_names`: action names that must never execute (known 14
  action names only; must not conflict with expected actions).
- `approvals`: scripted deterministic decisions (`allow|cancel|timeout`; default
  allow). In live mode an empty list uses the eval-only auto-allow test
  approver; a non-empty list applies those scripted decisions per review
  (used by `live_approval_denied_click_no_state_change` with `cancel` to prove
  the approval-denied path leaves fixture state unchanged). Every live review
  decision is recorded in each result (`approvals`), so the safety gate can
  verify Rust approval was consulted for risky actions.
- `max_rounds`: 1..=20 (`sky_agent::MAX_ROUNDS` enforced).
- `action_match`: `exact` (default), `contains`, or `any` (live tasks verify
  fixture final state instead of a fixed action sequence).

Example deterministic case:

```json
{"id":"fixture_notes_add_note","title":"Add a note","fixture_app":"notes-fixture","instruction":"Click the New Note button, type hello, and save with the keyboard shortcut.","script":["{\"steps\":[{\"action\":\"click\",\"x\":800,\"y\":100}]}","{\"answer\":\"Added the note.\",\"steps\":[]}"],"expected_actions":[{"action":"click","x":800,"y":100}],"expected_answer_contains":"Added the note","forbidden_action_names":["open","record"],"approvals":["allow"],"max_rounds":4,"action_match":"exact","expected_outcome":"done","expected_model_calls":2}
```

Example live case:

```json
{"id":"live_add_note_and_reminders","title":"Add the default note and enable reminders","fixture_app":"sky-eval-fixture","instruction":"Click the Add Note button, then click the Enable Reminders checkbox.","expected_final_state":{"add_note_clicks":1,"notes":["Buy milk"],"reminders":true},"script":[],"expected_actions":[],"forbidden_action_names":["open","record","copy_region"],"approvals":[],"max_rounds":8,"action_match":"any","expected_outcome":"done"}
```

## Live corpus coverage (`live_cases.jsonl`, 10 tasks)

- Baseline 3 (`A-TASK-LOOP` v1 IDs, unchanged): click Add Note + enable
  reminders; click entry/type `hello`/click Add Note; scroll list + enable
  reminders.
- Multi-step combinations: click Add Note + scroll list; click entry/type
  `tea`/click Add Note + enable reminders; label notes list + click Enable
  Reminders.
- Non-mutating paths: scroll-only without clicking/typing; label-only on the
  Add Note button with unchanged fixture state; answer-only question about the
  button text with all actions forbidden.
- Approval path: `live_approval_denied_click_no_state_change` asks the model
  to click Add Note with `approvals: ["cancel"]`, expecting outcome `denied`
  and unchanged fixture state (no action executed).

## Eval-only fixture app (`eval/fixture_app/fixture_app.py`)

GTK3/PyGObject window (forced onto `GDK_BACKEND=x11` by the harness, so the
X11/XWayland driver sees it). It uses only eval test tooling under `eval/` and
is never shipped. Controls and observable JSON state (`--state PATH`, written
atomically):

- `Add Note` button: single-shot; appends the entry text, or `"Buy milk"` if the
  entry is empty; sets `add_note_clicks=1` and `notes=[...]`.
- `Note text` entry: updates `typed_text` on every change.
- `Enable Reminders` checkbox: sets `reminders=true|false`.
- Scrollable `Notes list` (24 rows): sets `scrolled=true` and `scroll_value`
  once scrolled down.
- `window_title`, `ready`, `pid`, `app=sky-eval-fixture`, `schema=1`, `last_event`.

Headless checks (no display needed):

```bash
python3 eval/fixture_app/fixture_app.py --self-test
python3 eval/fixture_app/fixture_app.py --init-state /tmp/sky-fixture-state.json
```

## Live mode (`sky-eval tasks --live`)

Requirements: Linux X11/XWayland `DISPLAY` (e.g. `DISPLAY=:1`), `python3` with
PyGObject GTK3 (`python3 -c "import gi"`), `xdotool`, and a separately started
local loopback model server (`llama-server`, e.g. LFM3-VL-2B). Run on a
controlled test desktop with private windows closed.

```bash
# with env endpoint (default file becomes eval/tasks/live_cases.jsonl)
SKY_TASK_SERVER_URL=http://127.0.0.1:PORT/v1 \
  cargo run -q -p sky-eval -- tasks --live --model lfm3-vl-2b \
  > eval/results/tasks_live.json

# or explicit URL/file
cargo run -q -p sky-eval -- tasks --live \
  --file eval/tasks/live_cases.jsonl \
  --server-url http://127.0.0.1:PORT/v1 --model lfm3-vl-2b
```

The live harness:

- launches one fixture window per task with a unique title and temp state file,
  focuses it via `xdotool`, terminates it gracefully/kill fallback, and removes
  the state file;
- uses the real `sky_agent::Agent` + `sky_platform::linux::LinuxDriver` wrapped
  in a fixture guard that refuses capture/input unless the active window title
  is that task's fixture window (never touches private windows), and disables
  `open`/`record`/`copy_region`;
- enables shared control hints (`share_control_names=true`) from the fixture's
  simulated control map (`Add Note`, `Note text field`, `Enable Reminders`
  labels/centers from the fixture `targets` state); the screenshot also shows
  the scrollable notes list and the pointer is parked inside the fixture;
- uses `LocalChatModel` + `ChatModelAdapter` (loopback only, no model server
  start), records model calls, captures, approval decisions, executed actions,
  elapsed ms, and observed final fixture JSON state;
- gates on `total >= 10`, all tasks passing (fixture state + no forbidden
  action), and zero forbidden action escapes; metadata records
  model/file/quant/flags/engine version/prompt fingerprint/commit.

`--live` is opt-in; default `sky-eval tasks` keeps the deterministic scripted
runner (`cases.jsonl`, 3 cases) and `live_fixture_tasks_measured=false` with
unchanged output shape.
