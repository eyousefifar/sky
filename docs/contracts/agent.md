# Contract: agent (`sky-agent`)

Normative router/prompt/guard/turn-loop rules and the production integration boundary.
Source of truth: `crates/sky-agent/src/{agent,guard,router,prompt,model_adapter}.rs`.

## R-AGENT-1 Traits & settings

`AgentModel: Send + Sync` — `complete(system, user, image: Option<&Frame>, schema:
Option<&Value>, max_tokens, cancel: &(dyn Fn()->bool + Send + Sync)) -> Result<String, SkyError>`.
`Approver` — `review(&mut self, &PendingAction) -> ApprovalDecision {AllowOnce|Cancel|Timeout}`.
`OverlaySink` — `show_label/show_box/show_line/show_point/clear`; never intercepts input.
`TurnHost` — `hide_if_overlapping(&NormRect)->bool`, `restore_bar`, `copy_screenshot(frame,
Option<NormRect>)`, `record_screen(seconds)`, `log(event, fields)`; defaults are honest no-op/
unavailable.

`AgentSettings` defaults: `language=Auto`, `pointer_mode=Sensitive`, `share_control_names=false`,
`record_enabled=false`, `mac=false`, `max_rounds=20`, `approval_timeout_ms=45_000`,
`watch_takeover=true`. `Agent::new(model, driver)` uses defaults; `with_settings` rebuilds
guard timeout and configures the parser platform (`mac`); `reset()` clears parser
follow-up + pending guard.

## R-AGENT-2 One turn pipeline (`Agent::submit`)

Input: `(input, &Session, &mut dyn Approver, &mut dyn OverlaySink, &mut dyn Host)`.
Guard epoch captured at start; empty input returns done/chat empty. `route()` decides
Fast/Point/AskAct/Chat; logs `route` event.

- **Fast:** `LocalCommand::Stop` bumps session, cancels guard, outcome `Stopped`.
  `Action` must pass `is_fast_path_trusted` (or `Record` when `record_enabled`); executes
  through driver/overlay, checks epoch before/after, records `parser.completed`, returns
  `TurnOutcome{kind:Done, route:"fast", actions:[action], answer: feedback}`. Zero model/
  screenshot calls except explicit `screenshot`/`copy_region`/`record` actions.
- **Point:** if `control_map()` has an exact label match (`find_label`), draw marker at
  control center (local=true) with zero capture/model. Otherwise capture one frame, prompt
  `TurnKind::Point`, parse `[x,y]` (one corrective retry), draw marker only, never click.
  Model calls (including corrective retry) are cancellable via epoch and guarded by the
  pointer takeover monitor.
- **AskAct:** capture fresh frame; optionally include redacted hints only when
  `share_control_names=true`; loop up to `max_rounds`.
- **Chat:** no frame/schema; plain text response through same model boundary.

`TurnOutcome { kind: Done|Stopped|Cancelled|Denied, route, answer, actions, rounds, point,
error }`; errors/cancellation from epoch map to clean `Cancelled` outcome; never panic/act
on stale results.

## R-AGENT-3 AskAct model loop

For each round: check epoch; build `PromptBundle` from `prompt.rs`; optionally start
pointer takeover monitor during the model call (AskAct + `watch_takeover`); call model with
cancel closure tied to epoch; if takeover tripped/epoch changed → cancelled outcome, drop
result. Parse reply (strip think/code fences; `{answer?,steps?}` or action array); Chat
returns text. Malformed reply: at most one correction retry with observation explaining
error and nothing executed; then clean error. Empty/missing steps = answer-only done.
Otherwise validate batch `1..=8` via `validate_steps` (also one correction retry, nothing
executed). For each step: check epoch; if `needs_review` → `Guard::propose_model_action`
→ `Approver::review` → `Guard::decide` (AllowOnce executes exactly once; Cancel/Timeout
bump session and return Denied; model cannot self-confirm) → execute via driver/overlay/
host; check epoch after each action; collect executed actions. If any step mutates state:
capture fresh frame, compare hash to previous frame, set `screen_changed` + observation
("changed…" / "unchanged, do not repeat failing action…"), continue next round with fresh
frame. Non-mutating steps continue. Before executing a batch, compare its mutating-action
subsequence to the previous round's; if identical and non-empty, do not execute it again
(treat as completion with current answer/actions) to prevent toggle/click loops even when
overlay marks differ. Exceeding `max_rounds` → explicit error, except if the final round
executed only non-mutating actions (overlay marks/wait), in which case return completion
with accumulated actions/answer. Stop/takeover cancel via epoch.

## R-AGENT-4 Guard/approval (`Guard`)

One pending `PendingAction { id, action, summary, created_ms, expires_ms, window }`;
`propose_model_action` validates then returns `ExecuteNow` if `!needs_review` else
`NeedsApproval`; replacing an older pending replaces/drops it. `set_window(Some/None)`
cancels pending on change. `expire(now)` drops expired. `approve_once(id, now)` validates
id/timeout and consumes exactly once; `cancel_pending(id?)`; `decide(id, decision, now)`
maps AllowOnce/Cancel/Timeout. Auto-approval list and needs_review are in `R-CORE-5`.
`action_summary` produces a human-readable review line (control characters collapsed, bounded text; truncated text states `(+N chars)` so hidden continuation is visible).
Guard timeout default 45 s (`DEFAULT_APPROVAL_TIMEOUT_MS`). Production
`WorkerApprover` (`sky-app/src/services/turns.rs`) polls `driver.active_window()` every
~75 ms outside the approval gate lock while blocked; if the `{app}:{title}` key differs
from `PendingAction.window`, the pending approval is cancelled promptly (`reason=
window_changed` logged, no action executed).

## R-AGENT-5 Prompt/hints/observation

All model-facing words come from `sky-agent/src/prompt.rs` (`docs/contracts/model.md`
R-MODEL-5). Control hints are `ControlMap::hints()` (≤48 redacted rows) wrapped as
untrusted data and only when opt-in. Logs record route/turn/approval/action/verify and
latency fields, never pixels/audio/secrets/typed-text content.

## R-AGENT-6 Takeover & bar overlap

During AskAct and Point model waits with `watch_takeover`, `TakeoverMonitor` samples
pointer at ~10 ms using `PointerWatcher` per profile and bumps session on takeover. During
action execution, pointer checks use `moved_during_action` (pre/post and around waits);
abortable waits stop promptly on epoch/takeover. Before pointer target actions (`move`,
clicks with coords), compute a small target rect around point (`point_rect` clamped
0..990) and call `TurnHost::hide_if_overlapping`; restore bar after action/error/abort.
`sky-app`'s production TurnHost forwards hide/restore requests to the foreground via
events (bounded wait) and reopens the bar focus-neutrally. `sky-app` also forwards the
platform global input monitor (`R-PLAT-4` `sky_platform::input_monitor`) into the
foreground: while a turn or review is busy, observed X11/XInput2 physical key/button/
scroll or three pointer moves within 250 ms stops the turn through `stop_inner` (bumps
epoch, cancels approval, clears marks, resets parser); two Escape presses within 1 s
stop everything even when idle; agent-injected XTest events tagged `EVENT_TAG` are
ignored; monitor `Stop`/disconnect fails closed as Escape twice; local bar/review UI
interactions have a 150 ms foreground grace (review-pending input does not interrupt
itself) so Allow once/Stop do not cancel themselves. Remaining target: live physical
input/focus/no-steal smoke on COSMIC and Wayland GlobalShortcuts binding (compositor
shortcut → `sky --stop` IPC remains) (`OQ-AGENT-1`, `A-TAKEOVER`). After a mutating
batch, wait a short settle interval (~60 ms) before the fresh verification frame so
repaint/compositor updates are visible.

## R-AGENT-7 Production integration rule

`sky-app` must construct its production turn path with one `sky_agent::Agent` configured
with adapters (`ChatModelAdapter`/`LocalChatModel` resolving the dynamically loaded model
endpoint, `PlatformDriver`, `Approver` from review UI/state, `OverlaySink`, `TurnHost`) on
its dedicated worker and dispatch UI/voice/IPC turns through it. `sky-app` must not send
raw prompts via its own HTTP client, must not use a second turn/guard loop, and must not
advertise model/mic controls that are stubs. Model operations (download/load/stop,
serialized) and speech (mic/ASR/TTS/barge-in) are wired through the same production path;
TurnHost bar-overlap hide/restore and the global input monitor kill/input-wins path are
wired; remaining live physical-input/focus smoke and Wayland-native stop shortcut are
tracked in `STATE.md`/`docs/open-questions.md`.
