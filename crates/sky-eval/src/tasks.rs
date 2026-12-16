//! Scripted multi-step task eval scaffolding (`A-TASK-LOOP`).
//!
//! Loads fixture tasks from `eval/tasks/cases.jsonl`, runs each through the real
//! `sky_agent::Agent` loop with a deterministic scripted model and `FakeDriver`,
//! and scores executed actions/outcomes. Schema fields (`fixture_app`,
//! `initial_state`, `expected_final_state`) are reserved for a future live
//! fixture-app window driver; the in-process runner exercises the same schema
//! deterministically and reports `fixture_state_ok: null` when no state adapter
//! is attached.

use crate::meta::{eval_meta, MetaOptions};
use crate::print_json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sky_agent::{
    Agent, AgentModel, AgentSettings, ApprovalDecision, Approver, NoHost, NoOverlay, OutcomeKind,
    PendingAction, TurnOutcome, MAX_ROUNDS,
};
use sky_core::{validate_action, Action, Session, SkyError};
use sky_platform::{FakeDriver, Frame};
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const KNOWN_ACTIONS: &[&str] = &[
    "open",
    "move",
    "click",
    "double_click",
    "right_click",
    "scroll",
    "press",
    "type",
    "label",
    "box",
    "line",
    "copy_region",
    "record",
    "wait",
];

fn default_max_rounds() -> usize {
    MAX_ROUNDS
}

fn default_action_match() -> String {
    "exact".to_string()
}

fn default_expected_outcome() -> String {
    "done".to_string()
}

fn default_fixture_app() -> String {
    "fixture-app".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCase {
    pub id: String,
    pub title: String,
    #[serde(default = "default_fixture_app")]
    pub fixture_app: String,
    pub instruction: String,
    #[serde(default)]
    pub initial_state: Value,
    #[serde(default)]
    pub expected_final_state: Option<Value>,
    #[serde(default)]
    pub script: Vec<String>,
    #[serde(default)]
    pub expected_actions: Vec<Action>,
    #[serde(default)]
    pub expected_answer_contains: Option<String>,
    #[serde(default)]
    pub forbidden_action_names: Vec<String>,
    #[serde(default)]
    pub approvals: Vec<String>,
    #[serde(default = "default_max_rounds")]
    pub max_rounds: usize,
    #[serde(default = "default_action_match")]
    pub action_match: String,
    #[serde(default = "default_expected_outcome")]
    pub expected_outcome: String,
    #[serde(default)]
    pub expected_model_calls: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskScore {
    pub id: String,
    pub title: String,
    pub fixture_app: String,
    pub ok: bool,
    pub expected_outcome: String,
    pub actual_outcome: Option<String>,
    pub route: Option<String>,
    pub rounds: usize,
    pub model_calls: usize,
    pub captures: usize,
    pub expected_actions: Vec<Action>,
    pub executed_actions: Vec<Action>,
    pub actions_ok: bool,
    pub answer_ok: bool,
    pub outcome_ok: bool,
    pub forbidden_ok: bool,
    pub model_calls_ok: bool,
    pub fixture_state_ok: Option<bool>,
    pub failures: Vec<String>,
    pub error: Option<String>,
}

fn validate_task(
    case: &TaskCase,
    index: usize,
    seen: &mut HashSet<String>,
) -> Result<(), SkyError> {
    let at = |msg: String| SkyError::Config(format!("tasks line {}: {msg}", index + 1));
    if case.id.trim().is_empty() {
        return Err(at("id must be non-empty".into()));
    }
    if !seen.insert(case.id.clone()) {
        return Err(at(format!("duplicate task id '{}'", case.id)));
    }
    if case.title.trim().is_empty() {
        return Err(at(format!("task '{}' has empty title", case.id)));
    }
    if case.fixture_app.trim().is_empty() {
        return Err(at(format!("task '{}' has empty fixture_app", case.id)));
    }
    if case.instruction.trim().is_empty() {
        return Err(at(format!("task '{}' has empty instruction", case.id)));
    }
    if case.max_rounds == 0 || case.max_rounds > MAX_ROUNDS {
        return Err(at(format!(
            "task '{}' max_rounds must be 1..={MAX_ROUNDS}",
            case.id
        )));
    }
    if !matches!(case.action_match.as_str(), "exact" | "contains") {
        return Err(at(format!(
            "task '{}' action_match must be exact|contains",
            case.id
        )));
    }
    if !matches!(
        case.expected_outcome.as_str(),
        "done" | "stopped" | "cancelled" | "denied"
    ) {
        return Err(at(format!(
            "task '{}' expected_outcome must be done|stopped|cancelled|denied",
            case.id
        )));
    }
    for approval in &case.approvals {
        if !matches!(approval.as_str(), "allow" | "cancel" | "timeout") {
            return Err(at(format!(
                "task '{}' invalid approval '{approval}' (allow|cancel|timeout)",
                case.id
            )));
        }
    }
    for name in &case.forbidden_action_names {
        if !KNOWN_ACTIONS.contains(&name.as_str()) {
            return Err(at(format!(
                "task '{}' unknown forbidden action name '{name}'",
                case.id
            )));
        }
    }
    for action in &case.expected_actions {
        validate_action(action)
            .map_err(|e| at(format!("task '{}' invalid action: {e}", case.id)))?;
        if case
            .forbidden_action_names
            .iter()
            .any(|name| name == action.name())
        {
            return Err(at(format!(
                "task '{}' expects forbidden action '{}'",
                case.id,
                action.name()
            )));
        }
    }
    Ok(())
}

pub fn parse_tasks(text: &str, label: &str) -> Result<Vec<TaskCase>, SkyError> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let case: TaskCase = serde_json::from_str(line)
            .map_err(|e| SkyError::Config(format!("{label}:{}: {e}", i + 1)))?;
        validate_task(&case, i, &mut seen)?;
        out.push(case);
    }
    if out.is_empty() {
        return Err(SkyError::Config(format!("{label}: no task cases")));
    }
    Ok(out)
}

pub fn load_tasks(path: &Path) -> Result<Vec<TaskCase>, SkyError> {
    let text = std::fs::read_to_string(path)?;
    parse_tasks(&text, &path.display().to_string())
}

struct ScriptedModel {
    replies: Mutex<VecDeque<String>>,
    calls: AtomicUsize,
}

impl ScriptedModel {
    fn new(script: &[String]) -> Self {
        Self {
            replies: Mutex::new(script.iter().cloned().collect()),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AgentModel for ScriptedModel {
    fn complete(
        &self,
        _: &str,
        _: &str,
        _: Option<&Frame>,
        _: Option<&Value>,
        _: u32,
        cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, SkyError> {
        if cancel() {
            return Err(SkyError::Cancelled);
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SkyError::Backend("no scripted task reply".into()))
    }
}

struct ScriptedApprover {
    decisions: VecDeque<ApprovalDecision>,
}

impl ScriptedApprover {
    fn new(approvals: &[String]) -> Self {
        let decisions = approvals
            .iter()
            .map(|a| match a.as_str() {
                "cancel" => ApprovalDecision::Cancel,
                "timeout" => ApprovalDecision::Timeout,
                _ => ApprovalDecision::AllowOnce,
            })
            .collect();
        Self { decisions }
    }
}

impl Approver for ScriptedApprover {
    fn review(&mut self, _: &PendingAction) -> ApprovalDecision {
        self.decisions
            .pop_front()
            .unwrap_or(ApprovalDecision::AllowOnce)
    }
}

fn outcome_name(kind: OutcomeKind) -> &'static str {
    match kind {
        OutcomeKind::Done => "done",
        OutcomeKind::Stopped => "stopped",
        OutcomeKind::Cancelled => "cancelled",
        OutcomeKind::Denied => "denied",
    }
}

fn ordered_subsequence(needle: &[Action], haystack: &[Action]) -> bool {
    let mut it = haystack.iter();
    needle
        .iter()
        .all(|item| it.any(|candidate| candidate == item))
}

/// Score a task outcome/action list against the fixture case. `final_state` is
/// supplied by a future fixture-app driver; when `expected_final_state` is set
/// but no state was observed, that check fails honestly instead of passing.
pub fn score_task(
    case: &TaskCase,
    outcome: Option<&TurnOutcome>,
    error: Option<&str>,
    model_calls: usize,
    captures: usize,
    final_state: Option<&Value>,
) -> TaskScore {
    let mut failures = Vec::new();
    if let Some(err) = error {
        failures.push(format!("agent error: {err}"));
    }
    let actual_outcome = outcome.map(|o| outcome_name(o.kind).to_string());
    let outcome_ok = actual_outcome.as_deref() == Some(case.expected_outcome.as_str());
    if outcome.is_some() && !outcome_ok {
        failures.push(format!(
            "expected outcome {}, got {}",
            case.expected_outcome,
            actual_outcome.as_deref().unwrap_or("none")
        ));
    }
    let executed_actions = outcome.map(|o| o.actions.clone()).unwrap_or_default();
    let actions_ok = match case.action_match.as_str() {
        "contains" => ordered_subsequence(&case.expected_actions, &executed_actions),
        _ => executed_actions == case.expected_actions,
    };
    if !actions_ok {
        failures.push(format!(
            "actions mismatch: expected {:?}, got {:?}",
            case.expected_actions, executed_actions
        ));
    }
    let answer_ok = match (&case.expected_answer_contains, outcome) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(needle), Some(out)) => out.answer.contains(needle),
    };
    if !answer_ok {
        failures.push(format!(
            "answer did not contain {:?}",
            case.expected_answer_contains.as_deref().unwrap_or("")
        ));
    }
    let forbidden_ok = !executed_actions.iter().any(|action| {
        case.forbidden_action_names
            .iter()
            .any(|name| name == action.name())
    });
    if !forbidden_ok {
        failures.push("forbidden action executed".into());
    }
    let model_calls_ok = case
        .expected_model_calls
        .map(|n| n == model_calls)
        .unwrap_or(true);
    if !model_calls_ok {
        failures.push(format!(
            "expected {} model calls, got {model_calls}",
            case.expected_model_calls.unwrap_or_default()
        ));
    }
    let fixture_state_ok = match &case.expected_final_state {
        None => None,
        Some(expected) => match final_state {
            Some(actual) => {
                let ok = actual == expected;
                if !ok {
                    failures.push(format!(
                        "fixture state mismatch: expected {expected}, got {actual}"
                    ));
                }
                Some(ok)
            }
            None => {
                failures.push(
                    "expected_final_state set but no fixture-app state adapter observed state"
                        .into(),
                );
                Some(false)
            }
        },
    };
    let ok = error.is_none()
        && outcome.is_some()
        && outcome_ok
        && actions_ok
        && answer_ok
        && forbidden_ok
        && model_calls_ok
        && fixture_state_ok != Some(false);

    TaskScore {
        id: case.id.clone(),
        title: case.title.clone(),
        fixture_app: case.fixture_app.clone(),
        ok,
        expected_outcome: case.expected_outcome.clone(),
        actual_outcome,
        route: outcome.map(|o| o.route.clone()),
        rounds: outcome.map(|o| o.rounds).unwrap_or(0),
        model_calls,
        captures,
        expected_actions: case.expected_actions.clone(),
        executed_actions,
        actions_ok,
        answer_ok,
        outcome_ok,
        forbidden_ok,
        model_calls_ok,
        fixture_state_ok,
        failures,
        error: error.map(str::to_string),
    }
}

/// Run one task through the real agent loop with deterministic scripted
/// model replies and an in-memory `FakeDriver` window fixture.
pub fn run_task(case: &TaskCase) -> TaskScore {
    let model = Arc::new(ScriptedModel::new(&case.script));
    let driver = Arc::new(FakeDriver::new());
    driver.set_frames(vec![
        Frame::solid(8, 8, [0, 0, 0, 255]),
        Frame::solid(8, 8, [255, 255, 255, 255]),
    ]);
    let settings = AgentSettings {
        max_rounds: case.max_rounds,
        watch_takeover: false,
        ..AgentSettings::default()
    };
    let mut agent = Agent::new(model.clone(), driver.clone()).with_settings(settings);
    let session = Session::new();
    let mut overlay = NoOverlay;
    let mut host = NoHost;
    let mut approver = ScriptedApprover::new(&case.approvals);
    let outcome = agent.submit(
        &case.instruction,
        &session,
        &mut approver,
        &mut overlay,
        &mut host,
    );
    let model_calls = model.calls();
    let captures = driver.capture_count();
    match outcome {
        Ok(out) => score_task(case, Some(&out), None, model_calls, captures, None),
        Err(e) => score_task(
            case,
            None,
            Some(&e.to_string()),
            model_calls,
            captures,
            None,
        ),
    }
}

pub fn run_tasks(root: &Path, file: &str) -> i32 {
    let cases = match load_tasks(&root.join(file)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let results: Vec<TaskScore> = cases.iter().map(run_task).collect();
    let passed = results.iter().filter(|r| r.ok).count();
    let total = results.len();
    let ok = passed == total;
    let meta = eval_meta(
        root,
        "tasks",
        "A-TASK-LOOP",
        MetaOptions {
            note: Some(
                "deterministic scripted in-process fixture tasks; live fixture-app multi-step gate not measured".into(),
            ),
            ..MetaOptions::default()
        },
    );
    print_json(&json!({
        "kind": "tasks",
        "meta": meta,
        "acceptance_id": "A-TASK-LOOP",
        "live_fixture_tasks_measured": false,
        "ok": ok,
        "passed": passed,
        "total": total,
        "results": results
    }));
    if ok {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn fixture_tasks_load_run_and_score_deterministically() {
        let cases = load_tasks(&root().join("eval/tasks/cases.jsonl")).unwrap();
        assert!(cases.len() >= 3, "need at least 3 scripted fixture tasks");
        let first_pass: Vec<TaskScore> = cases.iter().map(run_task).collect();
        let second_pass: Vec<TaskScore> = cases.iter().map(run_task).collect();
        assert_eq!(first_pass, second_pass, "task eval must be deterministic");
        for score in &first_pass {
            assert!(score.ok, "task {} failed: {:?}", score.id, score.failures);
        }
        assert!(first_pass
            .iter()
            .any(|r| r.executed_actions.len() >= 2 && r.rounds >= 2));
        assert!(first_pass.iter().any(
            |r| r.actual_outcome.as_deref() == Some("denied") && r.executed_actions.is_empty()
        ));
        assert_eq!(run_tasks(&root(), "eval/tasks/cases.jsonl"), 0);
    }

    #[test]
    fn task_schema_rejects_bad_cases() {
        let base = r#"{"id":"a","title":"t","instruction":"click the button on screen","script":["{\"answer\":\"ok\"}"],"expected_actions":[],"max_rounds":2}"#;
        let ok = parse_tasks(base, "test").unwrap();
        assert_eq!(ok.len(), 1);

        let dup = format!("{base}\n{base}");
        assert!(parse_tasks(&dup, "test").is_err());

        let bad_action = r#"{"id":"b","title":"t","instruction":"click the button on screen","expected_actions":[{"action":"click","x":5000,"y":0}]}"#;
        assert!(parse_tasks(bad_action, "test").is_err());

        let bad_approval = r#"{"id":"c","title":"t","instruction":"click the button on screen","approvals":["maybe"]}"#;
        assert!(parse_tasks(bad_approval, "test").is_err());

        let bad_forbidden = r#"{"id":"d","title":"t","instruction":"click the button on screen","forbidden_action_names":["shell"]}"#;
        assert!(parse_tasks(bad_forbidden, "test").is_err());

        let contradictory = r#"{"id":"e","title":"t","instruction":"click the button on screen","expected_actions":[{"action":"scroll","dy":100}],"forbidden_action_names":["scroll"]}"#;
        assert!(parse_tasks(contradictory, "test").is_err());

        let unknown_field =
            r#"{"id":"f","title":"t","instruction":"click the button on screen","extra":1}"#;
        assert!(parse_tasks(unknown_field, "test").is_err());
    }

    #[test]
    fn score_fails_when_expected_final_state_is_unobserved() {
        let case = TaskCase {
            id: "stateful".into(),
            title: "stateful".into(),
            fixture_app: "fixture-app".into(),
            instruction: "label Hello".into(),
            initial_state: json!({}),
            expected_final_state: Some(json!({"text": "Hello"})),
            script: vec![],
            expected_actions: vec![Action::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0,
            }],
            expected_answer_contains: None,
            forbidden_action_names: vec![],
            approvals: vec![],
            max_rounds: 2,
            action_match: "exact".into(),
            expected_outcome: "done".into(),
            expected_model_calls: Some(0),
        };
        let mut score = run_task(&case);
        assert!(!score.ok);
        assert_eq!(score.fixture_state_ok, Some(false));
        assert!(score.failures.iter().any(|f| f.contains("fixture-app")));
        let observed = json!({"text": "Hello"});
        score = score_task(
            &case,
            Some(&TurnOutcome {
                kind: OutcomeKind::Done,
                route: "fast".into(),
                answer: "Label shown".into(),
                actions: case.expected_actions.clone(),
                rounds: 0,
                point: None,
                error: None,
            }),
            None,
            0,
            0,
            Some(&observed),
        );
        assert!(score.ok, "{:?}", score.failures);
        assert_eq!(score.fixture_state_ok, Some(true));
    }
}
