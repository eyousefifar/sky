//! Typed command eval: every EN/FA phrase must take the expected route/action
//! with zero model calls.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sky_agent::{route, OutcomeKind, Route};
use sky_core::{Action, Language, LocalCommand, LocalCommandParser};
use sky_platform::FakeDriver;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize)]
pub struct CommandCase {
    pub text: String,
    pub expected: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandResult {
    pub text: String,
    pub ok: bool,
    pub route: String,
    pub actual: Value,
    pub expected: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandRun {
    pub file: String,
    pub passed: usize,
    pub total: usize,
    pub results: Vec<CommandResult>,
}

pub fn load_commands(path: &Path) -> Result<Vec<CommandCase>, sky_core::SkyError> {
    let text = std::fs::read_to_string(path)?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let case: CommandCase = serde_json::from_str(line).map_err(|e| {
            sky_core::SkyError::Config(format!("{}:{}: {e}", path.display(), i + 1))
        })?;
        out.push(case);
    }
    Ok(out)
}

fn expected_action(expected: &Value) -> Option<Action> {
    if expected.get("route").is_some() {
        return None;
    }
    Action::from_value(expected).ok()
}

fn run_case(case: &CommandCase) -> Result<(bool, String, Value), String> {
    let mut parser = LocalCommandParser::new();
    let r = route(&mut parser, &case.text, Language::Auto);
    let route_name = r.label().to_string();
    let actual = match &r {
        Route::Fast(LocalCommand::Action(a)) => {
            let v = a.to_value();
            let expected_ok = match expected_action(&case.expected) {
                Some(exp) => &exp == a,
                None => false,
            };
            return Ok((expected_ok, route_name, v));
        }
        Route::Fast(LocalCommand::Stop) => Value::String("stop".into()),
        Route::Point(t) => serde_json::json!({"route":"point","label":t.label}),
        Route::AskAct { .. } => serde_json::json!({"route":"ask_act"}),
        Route::Chat { .. } => serde_json::json!({"route":"chat"}),
    };
    let expected_route = case
        .expected
        .get("route")
        .and_then(Value::as_str)
        .unwrap_or("");
    let ok = match &r {
        Route::Point(_) => expected_route == "point",
        Route::AskAct { .. } => expected_route == "ask_act",
        Route::Chat { .. } => expected_route == "chat",
        Route::Fast(_) => false,
    };
    Ok((ok, route_name, actual))
}

pub fn run_commands(path: &Path) -> Result<CommandRun, sky_core::SkyError> {
    let cases = load_commands(path)?;
    let mut results = Vec::new();
    for case in &cases {
        let (ok, route, actual) = match run_case(case) {
            Ok(v) => v,
            Err(e) => (false, "error".into(), Value::String(e)),
        };
        results.push(CommandResult {
            text: case.text.clone(),
            ok,
            route,
            actual,
            expected: case.expected.clone(),
        });
    }
    let passed = results.iter().filter(|r| r.ok).count();
    Ok(CommandRun {
        file: path.display().to_string(),
        passed,
        total: results.len(),
        results,
    })
}

/// Exercise the fast-path turn pipeline through the agent (zero model calls,
/// zero captures) for all expected fast commands.
pub fn run_commands_through_agent(
    path: &Path,
) -> Result<(usize, usize, Vec<String>), sky_core::SkyError> {
    let cases = load_commands(path)?;
    let mut passed = 0;
    let mut failures = Vec::new();
    for case in &cases {
        if expected_action(&case.expected).is_none() {
            continue;
        }
        struct NeverModel;
        impl sky_agent::AgentModel for NeverModel {
            fn complete(
                &self,
                _: &str,
                _: &str,
                _: Option<&sky_platform::Frame>,
                _: Option<&Value>,
                _: u32,
                _: &(dyn Fn() -> bool + Send + Sync),
            ) -> Result<String, sky_core::SkyError> {
                Err(sky_core::SkyError::Backend(
                    "fast path must not call model".into(),
                ))
            }
        }
        struct Allow;
        impl sky_agent::Approver for Allow {
            fn review(&mut self, _: &sky_agent::PendingAction) -> sky_agent::ApprovalDecision {
                sky_agent::ApprovalDecision::AllowOnce
            }
        }
        let driver = Arc::new(FakeDriver::new());
        driver.set_frames(vec![sky_platform::Frame::solid(4, 4, [0, 0, 0, 255])]);
        let settings = sky_agent::AgentSettings {
            record_enabled: true,
            ..sky_agent::AgentSettings::default()
        };
        let mut agent =
            sky_agent::Agent::new(Arc::new(NeverModel), driver.clone()).with_settings(settings);
        let session = sky_core::Session::new();
        let mut overlay = sky_agent::NoOverlay;
        struct EvalHost;
        impl sky_agent::TurnHost for EvalHost {
            fn record_screen(&mut self, _: i64) -> Result<(), sky_core::SkyError> {
                Ok(())
            }
            fn copy_screenshot(
                &mut self,
                _: &sky_platform::Frame,
                _: Option<sky_platform::NormRect>,
            ) -> Result<(), sky_core::SkyError> {
                Ok(())
            }
        }
        let mut host = EvalHost;
        let mut allow = Allow;
        match agent.submit(&case.text, &session, &mut allow, &mut overlay, &mut host) {
            Ok(out) if out.kind == OutcomeKind::Done || out.kind == OutcomeKind::Stopped => {
                let expected = expected_action(&case.expected).unwrap();
                if out.actions.iter().any(|a| a == &expected) {
                    passed += 1;
                } else {
                    failures.push(format!("{}: got {:?}", case.text, out.actions));
                }
            }
            Ok(out) => failures.push(format!("{}: {:?}", case.text, out.kind)),
            Err(e) => failures.push(format!("{}: {e}", case.text)),
        }
    }
    let total = cases
        .iter()
        .filter(|c| expected_action(&c.expected).is_some())
        .count();
    Ok((passed, total, failures))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn all_typed_en_and_fa_commands_route_as_expected() {
        for (file, expected_total) in [
            ("eval/commands_en.jsonl", 33),
            ("eval/commands_fa.jsonl", 28),
        ] {
            let cases = load_commands(&root().join(file)).unwrap();
            for case in &cases {
                assert!(!case.text.trim().is_empty(), "{file}: empty command text");
                let route = case.expected.get("route").and_then(Value::as_str);
                if let Some(route) = route {
                    assert!(
                        matches!(route, "point" | "ask_act" | "chat"),
                        "{file}: invalid expected route {route}"
                    );
                } else {
                    assert!(
                        Action::from_value(&case.expected).is_ok(),
                        "{file}: invalid expected action {}",
                        case.expected
                    );
                }
            }
            let run = run_commands(&root().join(file)).unwrap();
            assert!(
                run.passed == run.total,
                "{file}: {}/{} passed; failures {:?}",
                run.passed,
                run.total,
                run.results
                    .iter()
                    .filter(|r| !r.ok)
                    .map(|r| (&r.text, &r.actual, &r.expected))
                    .collect::<Vec<_>>()
            );
            assert_eq!(run.total, expected_total, "{file} fixture size changed");
        }
    }

    #[test]
    fn fast_commands_execute_through_agent_without_model_or_capture() {
        for file in ["eval/commands_en.jsonl", "eval/commands_fa.jsonl"] {
            let (passed, total, failures) = run_commands_through_agent(&root().join(file)).unwrap();
            assert_eq!(passed, total, "{file}: {failures:?}");
        }
    }
}
