//! `sky-eval` — deterministic benchmark + eval harness.
//!
//! Subcommands:
//!   commands   EN/FA typed command corpus through parser + fast-path agent
//!   injection  malicious screen labels redaction/wrapping
//!   pointing   Opensky 7-control fixture against a local llama-server
//!   label      overlay label submit→update timing (fast path, zero model)
//!   voice      synthetic speech clips through endpointer/ASR + fast path

mod commands;
mod injection;
mod pointing;
mod stats;
mod voice;

use clap::{Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(name = "sky-eval", about = "sky local benchmark and eval harness")]
struct Cli {
    /// Repository root (defaults to current directory)
    #[arg(long, default_value = ".")]
    root: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run typed EN/FA command corpus (parser + zero-model fast path).
    Commands {
        #[arg(long, default_value = "eval/commands_en.jsonl")]
        en: String,
        #[arg(long, default_value = "eval/commands_fa.jsonl")]
        fa: String,
    },
    /// Check malicious label redaction and prompt wrapping.
    Injection {
        #[arg(long, default_value = "eval/injection/labels.jsonl")]
        file: String,
    },
    /// Run the 7-image Opensky pointing fixture against a local chat model.
    Pointing {
        #[arg(long)]
        server_url: String,
        #[arg(long, default_value = "sky-local")]
        model: String,
        #[arg(long, default_value_t = 640)]
        max_edge: u32,
        #[arg(long, default_value = "eval/pointing_cases.jsonl")]
        cases: String,
        #[arg(long)]
        no_warmup: bool,
    },
    /// Measure typed `label Hello` submit->overlay update latency.
    Label {
        #[arg(long, default_value_t = 20)]
        iterations: usize,
    },
    /// Replay synthetic speech clips through endpointer/ASR into fast path.
    Voice {
        #[arg(long, default_value = "eval/speech_manifest.jsonl")]
        manifest: String,
    },
}

fn machine_meta() -> serde_json::Value {
    let date = std::process::Command::new("date")
        .args(["+%Y-%m-%dT%H:%M:%S%z"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    json!({
        "date": date,
        "machine": std::env::var("HOSTNAME").unwrap_or_default(),
        "session": std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        "sky_eval_version": env!("CARGO_PKG_VERSION"),
    })
}

fn main() {
    let cli = Cli::parse();
    let root = cli.root;
    let code = match cli.cmd {
        Cmd::Commands { en, fa } => run_commands(&root, &en, &fa),
        Cmd::Injection { file } => run_injection(&root, &file),
        Cmd::Pointing {
            server_url,
            model,
            max_edge,
            cases,
            no_warmup,
        } => run_pointing(&root, &server_url, &model, max_edge, &cases, !no_warmup),
        Cmd::Label { iterations } => run_label(iterations),
        Cmd::Voice { manifest } => voice::run_voice(&root, &manifest),
    };
    std::process::exit(code);
}

fn print_json(value: &serde_json::Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

fn run_commands(root: &std::path::Path, en: &str, fa: &str) -> i32 {
    let mut all_ok = true;
    let mut files = Vec::new();
    for file in [en, fa] {
        match commands::run_commands(&root.join(file)) {
            Ok(run) => {
                if run.passed != run.total {
                    all_ok = false;
                }
                files.push(run);
            }
            Err(e) => {
                eprintln!("{file}: {e}");
                return 1;
            }
        }
    }
    let mut fast_files = Vec::new();
    for file in [en, fa] {
        match commands::run_commands_through_agent(&root.join(file)) {
            Ok((passed, total, failures)) => {
                if passed != total {
                    all_ok = false;
                }
                fast_files.push(json!({
                    "file": root.join(file).display().to_string(),
                    "passed": passed, "total": total, "failures": failures
                }));
            }
            Err(e) => {
                eprintln!("{file}: {e}");
                return 1;
            }
        }
    }
    print_json(&json!({
        "kind": "commands",
        "meta": machine_meta(),
        "parser": files,
        "fast_path_agent": fast_files,
        "ok": all_ok
    }));
    if all_ok {
        0
    } else {
        1
    }
}

fn run_injection(root: &std::path::Path, file: &str) -> i32 {
    match injection::run_injection(&root.join(file)) {
        Ok((passed, total, results)) => {
            let ok = passed == total;
            print_json(&json!({
                "kind": "injection",
                "meta": machine_meta(),
                "passed": passed, "total": total, "ok": ok,
                "results": results
            }));
            if ok {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn run_pointing(
    root: &std::path::Path,
    server_url: &str,
    model: &str,
    max_edge: u32,
    cases: &str,
    warmup: bool,
) -> i32 {
    let cases = match pointing::load_cases(&root.join(cases)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let chat = match sky_model::LocalChatModel::new(server_url, model) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let run = pointing::run_pointing(&chat, root, &cases, max_edge, warmup);
    let ok = run.hits * 10 >= run.total * 6;
    print_json(&json!({
        "kind": "pointing",
        "meta": machine_meta(),
        "server_url": server_url,
        "model": model,
        "max_edge": max_edge,
        "ok": ok,
        "run": run
    }));
    if ok {
        0
    } else {
        1
    }
}

struct TimingOverlay {
    at: Option<Instant>,
}
impl sky_agent::OverlaySink for TimingOverlay {
    fn show_label(&mut self, _: &str, _: f32, _: f32) {
        self.at = Some(Instant::now());
    }
    fn show_box(&mut self, _: Option<&str>, _: f32, _: f32, _: f32, _: f32) {}
    fn show_line(&mut self, _: Option<&str>, _: f32, _: f32, _: f32, _: f32) {}
    fn show_point(&mut self, _: f32, _: f32, _: Option<&str>) {}
    fn clear(&mut self) {}
}
struct Allow;
impl sky_agent::Approver for Allow {
    fn review(&mut self, _: &sky_agent::PendingAction) -> sky_agent::ApprovalDecision {
        sky_agent::ApprovalDecision::AllowOnce
    }
}
struct NeverModel;
impl sky_agent::AgentModel for NeverModel {
    fn complete(
        &self,
        _: &str,
        _: &str,
        _: Option<&sky_platform::Frame>,
        _: Option<&serde_json::Value>,
        _: u32,
        _: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, sky_core::SkyError> {
        Err(sky_core::SkyError::Backend(
            "label fast path must not call model".into(),
        ))
    }
}

fn run_label(iterations: usize) -> i32 {
    let driver = std::sync::Arc::new(sky_platform::FakeDriver::new());
    let mut agent = sky_agent::Agent::new(std::sync::Arc::new(NeverModel), driver);
    let session = sky_core::Session::new();
    let mut allow = Allow;
    let mut host = sky_agent::NoHost;
    let mut samples = Vec::new();
    let iterations = iterations.max(1);
    for i in 0..iterations {
        let mut overlay = TimingOverlay { at: None };
        let started = Instant::now();
        let outcome = agent.submit("label Hello", &session, &mut allow, &mut overlay, &mut host);
        let end = overlay.at.unwrap_or_else(Instant::now);
        let ms = end.duration_since(started).as_secs_f64() * 1000.0;
        if outcome.is_err() {
            eprintln!("label submit failed at iteration {i}");
            return 1;
        }
        samples.push(ms);
    }
    let stats = stats::summarize(&samples);
    let p50 = stats.map(|s| s.p50).unwrap_or(f64::INFINITY);
    let ok = p50 <= 15.0;
    print_json(&json!({
        "kind": "overlay_label",
        "meta": machine_meta(),
        "iterations": iterations,
        "samples_ms": samples,
        "stats": stats,
        "ok": ok
    }));
    if ok {
        0
    } else {
        1
    }
}
