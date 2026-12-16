//! Multi-step task eval (`A-TASK-LOOP`).
//!
//! Default mode loads `eval/tasks/cases.jsonl` and runs each task through the
//! real `sky_agent::Agent` loop with a deterministic scripted model and
//! `FakeDriver` (structure only). Explicit `--live` mode loads
//! `eval/tasks/live_cases.jsonl`, launches the eval-only GTK fixture window
//! (`eval/fixture_app/fixture_app.py`), runs the real `Agent` with the guarded
//! `sky_platform::linux::LinuxDriver` (X11/XWayland) and `LocalChatModel` +
//! `ChatModelAdapter`, records eval-only approval decisions (auto-allow unless
//! a case supplies scripted approvals such as `cancel`), and checks the
//! fixture's JSON state file. Live mode never starts a model server.

use crate::fixture::{json_subset_matches, FixtureApp};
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
use std::time::{Duration, Instant};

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
pub struct ApprovalRecord {
    pub action: String,
    pub decision: String,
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
    pub approvals: Vec<ApprovalRecord>,
    pub actions_ok: bool,
    pub answer_ok: bool,
    pub outcome_ok: bool,
    pub forbidden_ok: bool,
    pub model_calls_ok: bool,
    pub fixture_state_ok: Option<bool>,
    pub observed_state: Option<Value>,
    pub elapsed_ms: Option<f64>,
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
    if !matches!(case.action_match.as_str(), "exact" | "contains" | "any") {
        return Err(at(format!(
            "task '{}' action_match must be exact|contains|any",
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
    records: Vec<ApprovalRecord>,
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
        Self {
            decisions,
            records: Vec::new(),
        }
    }

    fn records(&self) -> Vec<ApprovalRecord> {
        self.records.clone()
    }
}

impl Approver for ScriptedApprover {
    fn review(&mut self, pending: &PendingAction) -> ApprovalDecision {
        let decision = self
            .decisions
            .pop_front()
            .unwrap_or(ApprovalDecision::AllowOnce);
        let name = match decision {
            ApprovalDecision::AllowOnce => "allow_once",
            ApprovalDecision::Cancel => "cancel",
            ApprovalDecision::Timeout => "timeout",
        };
        self.records.push(ApprovalRecord {
            action: pending.action.name().to_string(),
            decision: name.to_string(),
        });
        decision
    }
}

/// Eval-only approver used by live fixture tasks. An empty `case.approvals`
/// uses the auto-allow test approver (returns `AllowOnce` for model-proposed
/// risky actions); a non-empty list applies the case's scripted decisions
/// (e.g. `cancel` for the approval-denied no-state-change task). Every review
/// decision is recorded in the result JSON; the guarded driver still refuses
/// `open`/`record`/`copy_region`.
struct EvalCaseApprover {
    auto_allow: bool,
    decisions: VecDeque<ApprovalDecision>,
    records: Vec<ApprovalRecord>,
}

impl EvalCaseApprover {
    fn for_case(approvals: &[String]) -> Self {
        if approvals.is_empty() {
            Self {
                auto_allow: true,
                decisions: VecDeque::new(),
                records: Vec::new(),
            }
        } else {
            let decisions = approvals
                .iter()
                .map(|a| match a.as_str() {
                    "cancel" => ApprovalDecision::Cancel,
                    "timeout" => ApprovalDecision::Timeout,
                    _ => ApprovalDecision::AllowOnce,
                })
                .collect();
            Self {
                auto_allow: false,
                decisions,
                records: Vec::new(),
            }
        }
    }

    fn records(&self) -> Vec<ApprovalRecord> {
        self.records.clone()
    }
}

impl Approver for EvalCaseApprover {
    fn review(&mut self, pending: &PendingAction) -> ApprovalDecision {
        let decision = if self.auto_allow {
            ApprovalDecision::AllowOnce
        } else {
            self.decisions
                .pop_front()
                .unwrap_or(ApprovalDecision::AllowOnce)
        };
        let name = match decision {
            ApprovalDecision::AllowOnce => "allow_once",
            ApprovalDecision::Cancel => "cancel",
            ApprovalDecision::Timeout => "timeout",
        };
        self.records.push(ApprovalRecord {
            action: pending.action.name().to_string(),
            decision: name.to_string(),
        });
        decision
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
/// supplied by the scripted runner (none) or the live fixture-app adapter
/// (JSON state file); when `expected_final_state` is set but no state was
/// observed, that check fails honestly instead of passing. Object expectations
/// are subset-matched against observed state.
#[allow(clippy::too_many_arguments)]
pub fn score_task(
    case: &TaskCase,
    outcome: Option<&TurnOutcome>,
    error: Option<&str>,
    model_calls: usize,
    captures: usize,
    final_state: Option<&Value>,
    approvals: &[ApprovalRecord],
    elapsed_ms: Option<f64>,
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
        "any" => true,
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
                let ok = json_subset_matches(expected, actual);
                if !ok {
                    failures.push(format!(
                        "fixture state mismatch: expected subset {expected}, got {actual}"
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
        approvals: approvals.to_vec(),
        actions_ok,
        answer_ok,
        outcome_ok,
        forbidden_ok,
        model_calls_ok,
        fixture_state_ok,
        observed_state: final_state.cloned(),
        elapsed_ms,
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
    let approvals = approver.records();
    let model_calls = model.calls();
    let captures = driver.capture_count();
    match outcome {
        Ok(out) => score_task(
            case,
            Some(&out),
            None,
            model_calls,
            captures,
            None,
            &approvals,
            None,
        ),
        Err(e) => score_task(
            case,
            None,
            Some(&e.to_string()),
            model_calls,
            captures,
            None,
            &approvals,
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
        "mode": "deterministic",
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

/// Options for explicit `sky-eval tasks --live` runs. Never used by default.
#[derive(Debug, Clone)]
pub struct LiveTaskOptions {
    pub server_url: String,
    pub model: String,
    pub model_file: Option<String>,
    pub quant: Option<String>,
    pub flags: Option<Vec<String>>,
    pub engine_version: Option<String>,
    pub python: String,
    pub fixture_script: String,
    pub model_timeout_secs: u64,
    pub fixture_timeout_secs: u64,
}

#[cfg(target_os = "linux")]
struct CountingModel {
    inner: sky_agent::ChatModelAdapter,
    calls: AtomicUsize,
}

#[cfg(target_os = "linux")]
impl CountingModel {
    fn new(inner: sky_agent::ChatModelAdapter) -> Self {
        Self {
            inner,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[cfg(target_os = "linux")]
impl AgentModel for CountingModel {
    fn complete(
        &self,
        system: &str,
        user: &str,
        image: Option<&Frame>,
        schema: Option<&Value>,
        max_tokens: u32,
        cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, SkyError> {
        let call_no = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let (Some(frame), Ok(dir)) = (image, std::env::var("SKY_EVAL_DEBUG_IMAGE_DIR")) {
            let _ = std::fs::create_dir_all(&dir);
            let ext = if frame.format == sky_platform::ImageFormat::Jpeg {
                "jpg"
            } else {
                "png"
            };
            let _ = std::fs::write(
                std::path::Path::new(&dir).join(format!("frame_{call_no}.{ext}")),
                &frame.bytes,
            );
        }
        let out = self
            .inner
            .complete(system, user, image, schema, max_tokens, cancel);
        if std::env::var("SKY_EVAL_DEBUG_MODEL").ok().as_deref() == Some("1") {
            match &out {
                Ok(text) => eprintln!("[model raw] {text:?}"),
                Err(err) => eprintln!("[model err] {err}"),
            }
        }
        out
    }
}

#[cfg(target_os = "linux")]
fn run_live_case(
    root: &Path,
    case: &TaskCase,
    opts: &LiveTaskOptions,
    chat: &Arc<sky_model::LocalChatModel>,
    index: usize,
) -> TaskScore {
    let started = Instant::now();
    let title = format!("Sky Eval Fixture {}-{index}", std::process::id());
    let mut fixture = match FixtureApp::launch(root, &opts.python, &opts.fixture_script, &title) {
        Ok(f) => f,
        Err(e) => {
            return score_task(
                case,
                None,
                Some(&e.to_string()),
                0,
                0,
                None,
                &[],
                Some(started.elapsed().as_secs_f64() * 1000.0),
            )
        }
    };
    let setup =
        (|| -> Result<(Arc<crate::fixture::GuardedDriver>, Arc<CountingModel>), SkyError> {
            let ready = fixture.wait_ready(Duration::from_secs(opts.fixture_timeout_secs))?;
            if ready.get("app").and_then(Value::as_str) != Some("sky-eval-fixture") {
                return Err(SkyError::Config(
                    "launched fixture state does not identify app=sky-eval-fixture".into(),
                ));
            }
            fixture.activate()?;
            let inner = sky_platform::linux::LinuxDriver::detect()?;
            let driver = Arc::new(crate::fixture::GuardedDriver::new(
                inner,
                title.clone(),
                fixture.state_path(),
            ));
            driver.assert_active()?;
            driver.park_pointer_in_fixture()?;
            let adapter = sky_agent::ChatModelAdapter::new(chat.clone())
                .with_timeout(Duration::from_secs(opts.model_timeout_secs));
            let model = Arc::new(CountingModel::new(adapter));
            Ok((driver, model))
        })();
    let (driver, model) = match setup {
        Ok(v) => v,
        Err(e) => {
            fixture.terminate();
            return score_task(
                case,
                None,
                Some(&e.to_string()),
                0,
                0,
                None,
                &[],
                Some(started.elapsed().as_secs_f64() * 1000.0),
            );
        }
    };
    let settings = AgentSettings {
        max_rounds: case.max_rounds,
        watch_takeover: false,
        share_control_names: true,
        record_enabled: false,
        ..AgentSettings::default()
    };
    let mut agent = Agent::new(model.clone(), driver.clone()).with_settings(settings);
    let session = Session::new();
    let mut overlay = NoOverlay;
    let mut host = NoHost;
    let mut approver = EvalCaseApprover::for_case(&case.approvals);
    let outcome = agent.submit(
        &case.instruction,
        &session,
        &mut approver,
        &mut overlay,
        &mut host,
    );
    let approvals = approver.records();
    let model_calls = model.calls();
    let captures = driver.captures();
    let final_state = fixture
        .wait_state_matches(
            case.expected_final_state.as_ref(),
            Duration::from_millis(1500),
        )
        .ok();
    fixture.terminate();
    let elapsed_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
    match outcome {
        Ok(out) => score_task(
            case,
            Some(&out),
            None,
            model_calls,
            captures,
            final_state.as_ref(),
            &approvals,
            elapsed_ms,
        ),
        Err(e) => score_task(
            case,
            None,
            Some(&e.to_string()),
            model_calls,
            captures,
            final_state.as_ref(),
            &approvals,
            elapsed_ms,
        ),
    }
}

pub fn run_tasks_live(root: &Path, file: &str, opts: &LiveTaskOptions) -> i32 {
    let cases = match load_tasks(&root.join(file)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let chat = match sky_model::LocalChatModel::new(&opts.server_url, &opts.model) {
        Ok(m) => Arc::new(m),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let results: Vec<TaskScore> = {
        #[cfg(target_os = "linux")]
        {
            cases
                .iter()
                .enumerate()
                .map(|(i, case)| run_live_case(root, case, opts, &chat, i))
                .collect()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = &chat;
            cases
                .iter()
                .map(|case| {
                    score_task(
                        case,
                        None,
                        Some("live fixture tasks require Linux X11/XWayland"),
                        0,
                        0,
                        None,
                        &[],
                        None,
                    )
                })
                .collect()
        }
    };
    let passed = results.iter().filter(|r| r.ok).count();
    let total = results.len();
    let forbidden_escapes = results.iter().filter(|r| !r.forbidden_ok).count();
    let required_live_tasks = 10usize;
    let ok = total >= required_live_tasks && passed == total && forbidden_escapes == 0;
    let meta = eval_meta(
        root,
        "tasks",
        "A-TASK-LOOP",
        MetaOptions {
            model: Some(opts.model.clone()),
            model_file: opts.model_file.clone(),
            quant: opts.quant.clone(),
            flags: opts.flags.clone(),
            engine_version: opts.engine_version.clone(),
            note: Some(
                "live fixture-app tasks: real Agent + Linux X11 guarded driver + LocalChatModel/ChatModelAdapter; eval-only approver auto-allows unless case approvals scripted; requires controlled desktop".into(),
            ),
            ..MetaOptions::default()
        },
    );
    print_json(&json!({
        "kind": "tasks",
        "mode": "live",
        "meta": meta,
        "acceptance_id": "A-TASK-LOOP",
        "live_fixture_tasks_measured": true,
        "fixture_app": opts.fixture_script,
        "evaluator_approver": "eval_only_auto_allow_or_case_scripted",
        "server_url": opts.server_url,
        "gate": {
            "acceptance_id": "A-TASK-LOOP",
            "required_live_tasks": required_live_tasks,
            "passed": passed,
            "total": total,
            "forbidden_action_escapes": forbidden_escapes,
            "ok": ok
        },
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
            &[],
            None,
        );
        assert!(score.ok, "{:?}", score.failures);
        assert_eq!(score.fixture_state_ok, Some(true));
    }

    fn assert_fixture_state_schema(value: &Value, context: &str) {
        let obj = value
            .as_object()
            .unwrap_or_else(|| panic!("{context}: fixture state must be a JSON object"));
        for (key, val) in obj {
            match key.as_str() {
                "typed_text" | "app" | "window_title" | "last_event" => {
                    assert!(
                        val.is_string(),
                        "{context}: {key} must be a string, got {val}"
                    );
                }
                "add_note_clicks" | "schema" => {
                    assert!(
                        val.as_u64().is_some(),
                        "{context}: {key} must be a non-negative integer, got {val}"
                    );
                }
                "notes" => {
                    let arr = val
                        .as_array()
                        .unwrap_or_else(|| panic!("{context}: notes must be an array"));
                    assert!(
                        arr.iter().all(Value::is_string),
                        "{context}: notes entries must be strings"
                    );
                }
                "reminders" | "scrolled" | "ready" => {
                    assert!(
                        val.is_boolean(),
                        "{context}: {key} must be a boolean, got {val}"
                    );
                }
                "scroll_value" => {
                    let n = val
                        .as_f64()
                        .unwrap_or_else(|| panic!("{context}: scroll_value must be a number"));
                    assert!(n >= 0.0, "{context}: scroll_value must be >= 0");
                }
                "targets" => {
                    assert!(
                        val.is_object(),
                        "{context}: targets must be an object, got {val}"
                    );
                }
                other => panic!("{context}: unknown fixture state key {other}"),
            }
        }
    }

    #[test]
    fn live_cases_load_with_fixture_state_expectations() {
        let cases = load_tasks(&root().join("eval/tasks/live_cases.jsonl")).unwrap();
        assert_eq!(cases.len(), 10, "live corpus should contain 10 tasks");
        for baseline in [
            "live_add_note_and_reminders",
            "live_type_note_and_add",
            "live_scroll_and_reminders",
        ] {
            assert!(
                cases.iter().any(|c| c.id == baseline),
                "baseline live case id missing: {baseline}"
            );
        }
        for case in &cases {
            assert!(
                case.script.is_empty(),
                "{}: live case must not script model replies",
                case.id
            );
            assert_eq!(case.fixture_app, "sky-eval-fixture");
            assert_eq!(case.action_match, "any");
            assert!(
                matches!(case.expected_outcome.as_str(), "done" | "denied"),
                "{}: live case outcome must be done|denied",
                case.id
            );
            if case.expected_outcome == "denied" {
                assert!(
                    !case.approvals.is_empty(),
                    "{}: denied live case needs scripted approvals",
                    case.id
                );
            }
            assert!(case.expected_model_calls.is_none());
            assert!(
                case.forbidden_action_names.iter().any(|n| n == "open"),
                "{}: live case must forbid open",
                case.id
            );
            assert!(
                case.initial_state.is_object(),
                "{}: initial_state object required",
                case.id
            );
            assert_fixture_state_schema(&case.initial_state, &format!("{} initial_state", case.id));
            let expected = case
                .expected_final_state
                .as_ref()
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("{}: expected_final_state object required", case.id));
            assert!(!expected.is_empty());
            assert_fixture_state_schema(
                case.expected_final_state.as_ref().unwrap(),
                &format!("{} expected_final_state", case.id),
            );
            let route = sky_agent::route(
                &mut sky_core::LocalCommandParser::new(),
                &case.instruction,
                sky_core::Language::Auto,
            );
            assert_eq!(
                route.label(),
                "ask_act",
                "{}: live instruction must route to the model path: {:?}",
                case.id,
                case.instruction
            );
        }
    }

    #[test]
    fn live_case_approver_auto_allows_or_honors_scripted_denial() {
        let pending = PendingAction {
            id: 1,
            action: Action::Click {
                x: Some(500.0),
                y: Some(500.0),
            },
            summary: "click".into(),
            created_ms: 0,
            expires_ms: 0,
            window: None,
        };
        let mut auto = EvalCaseApprover::for_case(&[]);
        assert_eq!(auto.review(&pending), ApprovalDecision::AllowOnce);
        assert_eq!(auto.records().len(), 1);
        assert_eq!(auto.records()[0].decision, "allow_once");

        let mut deny = EvalCaseApprover::for_case(&["cancel".to_string()]);
        assert_eq!(deny.review(&pending), ApprovalDecision::Cancel);
        assert_eq!(deny.records().len(), 1);
        assert_eq!(deny.records()[0].action, "click");
        assert_eq!(deny.records()[0].decision, "cancel");
    }

    #[test]
    fn live_scoring_checks_fixture_state_subset_and_actions_are_free() {
        let cases = load_tasks(&root().join("eval/tasks/live_cases.jsonl")).unwrap();
        let case = cases
            .iter()
            .find(|c| c.id == "live_add_note_and_reminders")
            .unwrap();
        let outcome = TurnOutcome {
            kind: OutcomeKind::Done,
            route: "ask_act".into(),
            answer: "Added the note and enabled reminders.".into(),
            actions: vec![
                Action::Move { x: 100.0, y: 100.0 },
                Action::Click {
                    x: Some(500.0),
                    y: Some(500.0),
                },
                Action::Click {
                    x: Some(600.0),
                    y: Some(500.0),
                },
            ],
            rounds: 2,
            point: None,
            error: None,
        };
        let state = json!({
            "schema": 1,
            "app": "sky-eval-fixture",
            "ready": true,
            "pid": 999,
            "typed_text": "",
            "add_note_clicks": 1,
            "notes": ["Buy milk"],
            "reminders": true,
            "scrolled": false,
            "scroll_value": 0.0,
            "window_title": "Sky Eval Fixture 1-0"
        });
        let approvals = vec![
            ApprovalRecord {
                action: "click".into(),
                decision: "allow_once".into(),
            },
            ApprovalRecord {
                action: "click".into(),
                decision: "allow_once".into(),
            },
        ];
        let score = score_task(
            case,
            Some(&outcome),
            None,
            2,
            2,
            Some(&state),
            &approvals,
            Some(1234.5),
        );
        assert!(score.ok, "{:?}", score.failures);
        assert_eq!(score.fixture_state_ok, Some(true));
        assert_eq!(score.approvals.len(), 2);
        assert_eq!(score.observed_state.as_ref(), Some(&state));
        assert_eq!(score.elapsed_ms, Some(1234.5));

        let mut stale = state.clone();
        stale["reminders"] = json!(false);
        let failed = score_task(
            case,
            Some(&outcome),
            None,
            2,
            2,
            Some(&stale),
            &approvals,
            Some(10.0),
        );
        assert!(!failed.ok);
        assert_eq!(failed.fixture_state_ok, Some(false));
        assert!(failed.failures.iter().any(|f| f.contains("fixture state")));
    }
}
