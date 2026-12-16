# Task eval fixtures (`A-TASK-LOOP`)

`cases.jsonl` holds scripted multi-step desktop tasks consumed by
`cargo run -q -p sky-eval -- tasks`. The deterministic runner replays each task
through the real `sky_agent::Agent` loop with a scripted model, `FakeDriver`
frames, and scripted approval decisions; it validates the pipeline structure,
not live VLM reliability.

Each line is one JSON object (unknown fields rejected):

- `id` (unique), `title`, `fixture_app`: fixture scenario identifiers.
- `instruction`: user request routed by the real router/parser.
- `initial_state` / `expected_final_state`: fixture-app state for a future
  live fixture window driver. The in-process runner has no state adapter, so a
  task with `expected_final_state` fails honestly unless the live driver
  supplies observed state.
- `script`: ordered raw model replies (JSON strings), one per `complete` call.
  Empty for fast-path tasks.
- `expected_actions`: exact ordered executed actions (or subset when
  `action_match` is `contains`).
- `expected_answer_contains`, `expected_outcome` (`done|stopped|cancelled|denied`),
  `expected_model_calls` (optional).
- `forbidden_action_names`: action names that must never execute.
- `approvals`: per-review decisions (`allow|cancel|timeout`; default allow).
- `max_rounds`: 1..=20.
