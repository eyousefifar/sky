//! `sky` — native Rust + GPUI entrypoint. Starts the capsule bar and overlay
//! windows, binds the single-instance IPC socket and polls background events
//! on the GPUI foreground executor.
//!
//! This is a binary crate: state/UI APIs are exercised by unit/GPUI tests and
//! adapters, so unused-in-release helpers are intentionally kept visible.
#![allow(dead_code)]

mod cli;
mod i18n;
mod services;
mod state;
mod store;
mod ui;

use clap::Parser;
use cli::Cli;
use futures::StreamExt;
use gpui::{App, AppContext, Entity, QuitMode};
use gpui_platform::application;
use services::events::{BarReply, EventQueue};
use services::{LocalModelBackend, ModelBackend, SpeechService};
use sky_core::{ModelsConfig, Settings};
use sky_platform::{IpcClient, IpcCommand, IpcServer, PlatformDriver};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{AppStore, BarHideDecision};
use ui::root_view::SkyRoot;
use ui::window::{
    bar_window_options, hide_bar_window, open_bar_window, open_overlay_window, shared_window_state,
    show_bar_window, sync_bar_window, toggle_bar_window, SharedWindowState,
};

fn main() -> ExitCode {
    let cli = Cli::parse();

    if let Some(model_id) = cli.download.as_deref() {
        return run_download(model_id);
    }

    if cli.probe {
        println!("{}", cli::probe_json());
        return ExitCode::SUCCESS;
    }

    if let Some(command) = cli.ipc_command() {
        return send_ipc(command);
    }

    // Default launch: if an instance is already running, toggle its bar.
    debug_assert!(cli.is_default_launch());
    if IpcClient::send_default(IpcCommand::Ping)
        .map(|r| r == "pong")
        .unwrap_or(false)
    {
        return send_ipc(IpcCommand::Toggle);
    }

    let ipc = match IpcServer::bind_default() {
        Ok(server) => server,
        Err(err) => {
            eprintln!("sky: cannot start: {err}");
            return ExitCode::FAILURE;
        }
    };
    let ipc = Arc::new(Mutex::new(Some(ipc)));
    let socket_path = ipc
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.path().to_path_buf()))
        .unwrap_or_default();
    services::log::log_event(
        "app_start",
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "socket": socket_path.display().to_string(),
        }),
    );

    application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            run_app(cx, ipc);
        });

    // Best-effort cleanup if the loop returned normally.
    ExitCode::SUCCESS
}

fn send_ipc(command: IpcCommand) -> ExitCode {
    match IpcClient::send_default(command) {
        Ok(reply) if reply == "ok" || reply == "pong" => ExitCode::SUCCESS,
        Ok(reply) => {
            eprintln!("sky: unexpected reply to {}: {reply}", command.as_str());
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!(
                "sky: no running sky instance ({}). Start `sky` first. Details: {err}",
                sky_platform::ipc::default_socket_path().display()
            );
            ExitCode::FAILURE
        }
    }
}

fn run_download(model_id: &str) -> ExitCode {
    let models = load_models();
    if !models.models.contains_key(model_id) {
        eprintln!(
            "sky: unknown model '{model_id}' (known: {})",
            models.models.keys().cloned().collect::<Vec<_>>().join(", ")
        );
        return ExitCode::FAILURE;
    }
    let backend = LocalModelBackend::from_env();
    let mut last_bucket: Option<u64> = None;
    let mut progress = |done: u64, total: u64| {
        let pct = done.saturating_mul(100).checked_div(total).unwrap_or(0);
        let bucket = pct / 10;
        if last_bucket != Some(bucket) {
            last_bucket = Some(bucket);
            if total > 0 {
                eprintln!(
                    "Downloading {model_id}: {pct}% ({:.1}/{:.1} MiB)",
                    done as f64 / (1024.0 * 1024.0),
                    total as f64 / (1024.0 * 1024.0)
                );
            } else {
                eprintln!(
                    "Downloading {model_id}: {:.1} MiB",
                    done as f64 / (1024.0 * 1024.0)
                );
            }
        }
    };
    match backend.download(model_id, &models, Some(&mut progress)) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("sky: download failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn load_settings() -> Settings {
    let path = Settings::path();
    if path.exists() {
        match Settings::load_from(&path) {
            Ok(settings) => return settings,
            Err(err) => {
                services::log::log_event(
                    "config_error",
                    serde_json::json!({"error": err.to_string()}),
                );
            }
        }
    }
    Settings::default()
}

fn load_models() -> ModelsConfig {
    match ModelsConfig::embedded() {
        Ok(cfg) => cfg,
        Err(err) => {
            services::log::log_event(
                "config_error",
                serde_json::json!({"error": err.to_string()}),
            );
            sky_core::parse_models_toml("schema = 1\n[serving]\nruntime = \"none\"\n")
                .expect("minimal models.toml parses")
        }
    }
}

fn run_app(cx: &mut App, ipc: Arc<Mutex<Option<IpcServer>>>) {
    cx.bind_keys(ui::root_view::key_bindings());

    let settings = load_settings();
    let settings_path: PathBuf = Settings::path();
    let models = load_models();
    let driver: Arc<dyn PlatformDriver> = sky_platform::detect();
    let profile = settings.model_profile.clone();
    let local_backend = Arc::new(LocalModelBackend::from_env());
    local_backend.select_profile(&profile, &models);
    let model_slot = local_backend.slot();
    let model_backend: Arc<dyn ModelBackend> = local_backend;
    let queue = EventQueue::new();
    let (wake_tx, wake_rx) = futures::channel::mpsc::unbounded::<()>();
    let wake = services::UiWake::new(cx.foreground_executor().to_send(), wake_tx);
    let (agent_model, model_info) = services::production_agent_model(&profile, model_slot);
    let speech = SpeechService::production(queue.clone(), wake.clone());
    let wake_for_input = wake.clone();
    let engine = services::TurnEngine::spawn(
        agent_model,
        driver.clone(),
        services::agent_settings(&settings),
        queue.clone(),
        wake.clone(),
    );
    let store_entity = cx.new(|_cx| {
        AppStore::new_with_wake(
            settings,
            settings_path,
            models,
            driver,
            engine,
            model_info,
            model_backend,
            speech,
            queue.clone(),
            wake,
        )
    });

    let wm = shared_window_state();
    open_bar_window(cx, &store_entity, &wm);
    open_overlay_window(cx, &store_entity, &wm);

    // Global Esc-twice / user-input takeover monitor (best effort; honest log).
    services::input::spawn(queue.clone(), wake_for_input);

    let queue_for_loop = queue.clone();
    let store_for_loop = store_entity.clone();
    let wm_for_loop = wm.clone();
    let ipc_for_loop = ipc.clone();

    cx.spawn(async move |cx| {
        let mut last_tick = Instant::now();
        let mut wake_rx = wake_rx;
        let mut shutdown_pending = false;
        loop {
            {
                let timer = cx.background_executor().timer(Duration::from_millis(20));
                let wake = wake_rx.next();
                futures::pin_mut!(timer, wake);
                let _ = futures::future::select(timer, wake).await;
            }

            let mut commands = Vec::new();
            if let Ok(guard) = ipc_for_loop.try_lock() {
                if let Some(server) = guard.as_ref() {
                    while let Some(cmd) = server.try_recv() {
                        commands.push(cmd);
                    }
                }
            }
            let events = queue_for_loop.drain();
            let now = Instant::now();
            let should_tick =
                now.saturating_duration_since(last_tick) >= Duration::from_millis(150);
            if commands.is_empty() && events.is_empty() && !should_tick {
                continue;
            }
            if should_tick {
                last_tick = now;
            }

            let mut quit = false;
            cx.update(|cx| {
                let mut shutdown_complete = false;
                for cmd in commands {
                    services::log::log_event("ipc", serde_json::json!({"command": cmd.as_str()}));
                    match cmd {
                        IpcCommand::Toggle => {
                            let was_live = bar_window_live(cx, &wm_for_loop);
                            toggle_bar_window(cx, &store_for_loop, &wm_for_loop);
                            if !was_live {
                                store_for_loop.update(cx, |s, _| {
                                    s.set_bar_user_hidden(false);
                                });
                            }
                        }
                        IpcCommand::Show => {
                            show_bar_window(cx, &store_for_loop, &wm_for_loop);
                            store_for_loop.update(cx, |s, _| s.set_bar_user_hidden(false));
                        }
                        IpcCommand::Hide => {
                            store_for_loop.update(cx, |s, cx| s.set_window_hidden_state(cx));
                            hide_bar_window(cx, &wm_for_loop);
                        }
                        IpcCommand::Stop => {
                            store_for_loop.update(cx, |s, cx| s.handle_ipc_stop(cx));
                            sync_bar_window(cx, &wm_for_loop, &store_for_loop);
                        }
                        IpcCommand::Quit => {
                            if let Ok(mut guard) = ipc_for_loop.lock() {
                                if let Some(server) = guard.as_mut() {
                                    server.shutdown();
                                }
                                *guard = None;
                            }
                            if !shutdown_pending {
                                shutdown_pending = true;
                                let runner =
                                    store_for_loop.update(cx, |s, _cx| s.shutdown_for_quit());
                                let queue = queue_for_loop.clone();
                                let _ = std::thread::Builder::new()
                                    .name("sky-shutdown".into())
                                    .spawn(move || {
                                        let (ok, message) = match runner {
                                            Some(runner) => match runner.shutdown() {
                                                Ok(message) => (true, message),
                                                Err(error) => (false, error),
                                            },
                                            None => (
                                                true,
                                                "No model operation worker was running".into(),
                                            ),
                                        };
                                        queue.push(services::AppEvent::ShutdownComplete {
                                            ok,
                                            message,
                                        });
                                    });
                            }
                        }
                        IpcCommand::Ping => {}
                    }
                }
                for event in events {
                    match event {
                        services::AppEvent::ShutdownComplete { ok, message } => {
                            services::log::log_event(
                                "shutdown_complete",
                                serde_json::json!({"ok": ok, "message": message}),
                            );
                            shutdown_complete = true;
                            continue;
                        }
                        services::AppEvent::BarOverlapHide {
                            turn_id,
                            epoch,
                            rect,
                            reply,
                        } => {
                            handle_bar_overlap_hide(
                                cx,
                                &store_for_loop,
                                &wm_for_loop,
                                turn_id,
                                epoch,
                                rect,
                                reply,
                            );
                            continue;
                        }
                        services::AppEvent::BarOverlapRestore {
                            turn_id,
                            epoch: _,
                            reply,
                        } => {
                            handle_bar_overlap_restore(
                                cx,
                                &store_for_loop,
                                &wm_for_loop,
                                turn_id,
                                reply,
                            );
                            continue;
                        }
                        other => {
                            store_for_loop.update(cx, |s, cx| {
                                s.handle_event(other, Instant::now(), cx);
                            });
                        }
                    }
                }
                if should_tick {
                    store_for_loop.update(cx, |s, cx| {
                        s.tick(Instant::now(), cx);
                    });
                }
                if shutdown_complete && shutdown_pending {
                    shutdown_pending = false;
                    quit = true;
                }
                if !quit {
                    sync_bar_window(cx, &wm_for_loop, &store_for_loop);
                }
                if quit {
                    services::log::log_event("app_quit", serde_json::json!({"source": "ipc"}));
                    cx.quit();
                }
            });
            if quit {
                break;
            }
        }
    })
    .detach();

    cx.activate(true);
    services::log::log_event("app_ready", serde_json::json!({}));
}

fn bar_window_live(cx: &mut App, wm: &SharedWindowState) -> bool {
    wm.borrow()
        .bar
        .as_ref()
        .map(|handle| handle.update(cx, |_, _, _| ()).is_ok())
        .unwrap_or(false)
}

fn handle_bar_overlap_hide(
    cx: &mut App,
    store: &Entity<AppStore>,
    wm: &SharedWindowState,
    turn_id: u64,
    epoch: u64,
    rect: sky_platform::NormRect,
    reply: std::sync::Arc<BarReply>,
) {
    let live = bar_window_live(cx, wm);
    let decision = store.update(cx, |s, _| s.decide_bar_hide(turn_id, epoch, rect, live));
    match decision {
        BarHideDecision::Hide => {
            hide_bar_window(cx, wm);
            store.update(cx, |s, _| s.mark_bar_hidden(turn_id));
            reply.complete(true);
        }
        BarHideDecision::AlreadyHidden => reply.complete(true),
        _ => reply.complete(false),
    }
}

fn handle_bar_overlap_restore(
    cx: &mut App,
    store: &Entity<AppStore>,
    wm: &SharedWindowState,
    turn_id: u64,
    reply: std::sync::Arc<BarReply>,
) {
    if !store.update(cx, |s, _| s.decide_bar_restore(turn_id)) {
        reply.complete(false);
        return;
    }
    if bar_window_live(cx, wm) {
        store.update(cx, |s, _| s.mark_bar_restored(turn_id));
        reply.complete(true);
        return;
    }
    open_bar_window_no_focus(cx, store.clone(), wm.clone(), turn_id, reply);
}

/// Reopen the bar after a pointer action overlapped it without activating the
/// window or stealing keyboard focus from the target application.
fn open_bar_window_no_focus(
    cx: &mut App,
    store: Entity<AppStore>,
    wm: SharedWindowState,
    turn_id: u64,
    reply: std::sync::Arc<BarReply>,
) {
    let (settings, desired) = {
        let s = store.read(cx);
        (s.settings.clone(), s.desired_window_size())
    };
    let mut options = bar_window_options(&settings, desired, cx);
    options.focus = false;
    let store_for_view = store.clone();
    let wm_for_view = wm.clone();
    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| SkyRoot::new(window, cx, store_for_view, Some(wm_for_view)))
    });
    let wm_for_handle = wm.clone();
    cx.spawn(async move |cx| {
        let ok = match opening.await {
            Ok(handle) => {
                cx.update(|cx| {
                    wm_for_handle.borrow_mut().bar = Some(handle);
                    cx.refresh_windows();
                    store.update(cx, |s, _| s.mark_bar_restored(turn_id));
                });
                true
            }
            Err(err) => {
                services::log::log_event(
                    "window_error",
                    serde_json::json!({"window": "bar_restore", "error": err.to_string()}),
                );
                cx.update(|cx| {
                    store.update(cx, |s, _| s.mark_bar_restored(turn_id));
                });
                false
            }
        };
        reply.complete(ok);
    })
    .detach();
}
