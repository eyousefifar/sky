//! `sky-eval` — deterministic benchmark + eval harness.
//!
//! Subcommands:
//!   commands   EN/FA typed command corpus through parser + fast-path agent
//!   injection  malicious screen labels redaction/wrapping
//!   pointing   Opensky 7-control fixture against a local llama-server
//!   label      overlay label submit→update timing (fast path, zero model)
//!   voice      synthetic speech clips through endpointer/ASR + fast path
//!   tasks      deterministic scripted tasks; `--live` runs the GTK fixture + X11/model

mod commands;
mod fixture;
mod injection;
mod meta;
mod pointing;
mod stats;
mod tasks;
mod voice;

use clap::{Parser, Subcommand};
use meta::{eval_meta, MetaOptions};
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
        /// Override model file metadata (otherwise resolved from models.toml).
        #[arg(long)]
        model_file: Option<String>,
        /// Override quantization metadata (otherwise parsed from the model file).
        #[arg(long)]
        quant: Option<String>,
        /// Override serving flags metadata (comma-separated values); defaults to
        /// `[serving].default_flags` from models.toml.
        #[arg(long)]
        flags: Option<String>,
        /// Override engine version metadata; defaults to `[serving].runtime`.
        #[arg(long)]
        engine_version: Option<String>,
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
    /// Run multi-step fixture tasks through the real agent loop.
    Tasks {
        /// Task cases file (defaults to cases.jsonl, or live_cases.jsonl with --live).
        #[arg(long)]
        file: Option<String>,
        /// Explicitly enable the live GTK fixture-app + local model run.
        #[arg(long)]
        live: bool,
        /// Loopback local model endpoint; fallback env SKY_TASK_SERVER_URL / SKY_EVAL_SERVER_URL.
        #[arg(long)]
        server_url: Option<String>,
        #[arg(long, default_value = "sky-local")]
        model: String,
        #[arg(long)]
        model_file: Option<String>,
        #[arg(long)]
        quant: Option<String>,
        /// Comma-separated serving flags metadata override.
        #[arg(long)]
        flags: Option<String>,
        #[arg(long)]
        engine_version: Option<String>,
        #[arg(long, default_value = "python3")]
        python: String,
        #[arg(long, default_value = "eval/fixture_app/fixture_app.py")]
        fixture_script: String,
        #[arg(long, default_value_t = 120)]
        model_timeout_secs: u64,
        #[arg(long, default_value_t = 10)]
        fixture_timeout_secs: u64,
    },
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
            model_file,
            quant,
            flags,
            engine_version,
            max_edge,
            cases,
            no_warmup,
        } => {
            let parsed_flags = flags.map(|raw| {
                raw.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
            });
            run_pointing(
                &root,
                PointingArgs {
                    server_url: &server_url,
                    model: &model,
                    model_file,
                    quant,
                    flags: parsed_flags,
                    engine_version,
                    max_edge,
                    cases: &cases,
                    warmup: !no_warmup,
                },
            )
        }
        Cmd::Label { iterations } => run_label(&root, iterations),
        Cmd::Voice { manifest } => voice::run_voice(&root, &manifest),
        Cmd::Tasks {
            file,
            live,
            server_url,
            model,
            model_file,
            quant,
            flags,
            engine_version,
            python,
            fixture_script,
            model_timeout_secs,
            fixture_timeout_secs,
        } => {
            if !live {
                let file = file.unwrap_or_else(|| "eval/tasks/cases.jsonl".into());
                tasks::run_tasks(&root, &file)
            } else {
                let server_url = server_url
                    .or_else(|| std::env::var("SKY_TASK_SERVER_URL").ok())
                    .or_else(|| std::env::var("SKY_EVAL_SERVER_URL").ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let Some(server_url) = server_url else {
                    eprintln!(
                        "--live requires --server-url or SKY_TASK_SERVER_URL/SKY_EVAL_SERVER_URL (loopback local model endpoint)"
                    );
                    std::process::exit(1);
                };
                let flags = flags.map(|raw| {
                    raw.split(',')
                        .map(|part| part.trim().to_string())
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                });
                let file = file.unwrap_or_else(|| "eval/tasks/live_cases.jsonl".into());
                tasks::run_tasks_live(
                    &root,
                    &file,
                    &tasks::LiveTaskOptions {
                        server_url,
                        model,
                        model_file,
                        quant,
                        flags,
                        engine_version,
                        python,
                        fixture_script,
                        model_timeout_secs,
                        fixture_timeout_secs,
                    },
                )
            }
        }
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
        "meta": eval_meta(root, "commands", "A-FAST-CMD", MetaOptions::default()),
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
                "meta": eval_meta(root, "injection", "A-SAFETY-INJECTION", MetaOptions::default()),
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

struct PointingArgs<'a> {
    server_url: &'a str,
    model: &'a str,
    model_file: Option<String>,
    quant: Option<String>,
    flags: Option<Vec<String>>,
    engine_version: Option<String>,
    max_edge: u32,
    cases: &'a str,
    warmup: bool,
}

fn run_pointing(root: &std::path::Path, args: PointingArgs<'_>) -> i32 {
    let cases = match pointing::load_cases(&root.join(args.cases)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let chat = match sky_model::LocalChatModel::new(args.server_url, args.model) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let run = pointing::run_pointing(&chat, root, &cases, args.max_edge, args.warmup);
    let gate = pointing::evaluate_pointing_gate(run.hits, run.total, run.stats.map(|s| s.p50));
    let ok = gate.ok;
    let meta = eval_meta(
        root,
        "pointing",
        pointing::ACCEPTANCE_ID,
        MetaOptions {
            model: Some(args.model.to_string()),
            model_file: args.model_file,
            quant: args.quant,
            flags: args.flags,
            engine_version: args.engine_version,
            ..MetaOptions::default()
        },
    );
    print_json(&json!({
        "kind": "pointing",
        "meta": meta,
        "server_url": args.server_url,
        "model": args.model,
        "max_edge": args.max_edge,
        "gate": gate,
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

fn run_label(root: &std::path::Path, iterations: usize) -> i32 {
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
    let p50 = stats.map(|s| s.p50);
    let ok = p50.is_some_and(|p50| p50 <= 15.0);
    print_json(&json!({
        "kind": "overlay_label",
        "meta": eval_meta(
            root,
            "label",
            "A-OVERLAY-SUBMIT",
            MetaOptions {
                note: Some("measures the in-process overlay callback (A-OVERLAY-SUBMIT), not GPUI paint (A-OVERLAY-PAINT)".into()),
                ..MetaOptions::default()
            },
        ),
        "acceptance_id": "A-OVERLAY-SUBMIT",
        "metric": "in-process overlay callback (sky_agent::OverlaySink::show_label); excludes GPUI draw/present",
        "measures_gpui_paint": false,
        "iterations": iterations,
        "gate": {
            "acceptance_id": "A-OVERLAY-SUBMIT",
            "p50_limit_ms": 15.0,
            "p50_ms": p50,
            "ok": ok
        },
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
