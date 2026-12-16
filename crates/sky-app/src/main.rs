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
use gpui::{App, AppContext, QuitMode};
use gpui_platform::application;
use services::events::EventQueue;
use services::{LocalModelBackend, ModelBackend};
use sky_core::{ModelsConfig, Settings};
use sky_platform::{IpcClient, IpcCommand, IpcServer, PlatformDriver};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::AppStore;
use ui::window::{
    hide_bar_window, open_bar_window, open_overlay_window, shared_window_state, show_bar_window,
    sync_bar_window, toggle_bar_window,
};

fn main() -> ExitCode {
    let cli = Cli::parse();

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
    let model_backend: Arc<dyn ModelBackend> = Arc::new(LocalModelBackend::from_env());
    let queue = EventQueue::new();
    let (wake_tx, wake_rx) = futures::channel::mpsc::unbounded::<()>();
    let wake = services::UiWake::new(cx.foreground_executor().to_send(), wake_tx);
    let (agent_model, model_info) = services::production_agent_model(&profile, &models);
    let engine = services::TurnEngine::spawn(
        agent_model,
        driver.clone(),
        services::agent_settings(&settings),
        queue.clone(),
        wake,
    );
    let store_entity = cx.new(|_cx| {
        AppStore::new(
            settings,
            settings_path,
            models,
            driver,
            engine,
            model_info,
            model_backend,
            queue.clone(),
        )
    });

    let wm = shared_window_state();
    open_bar_window(cx, &store_entity, &wm);
    open_overlay_window(cx, &store_entity, &wm);

    let queue_for_loop = queue.clone();
    let store_for_loop = store_entity.clone();
    let wm_for_loop = wm.clone();
    let ipc_for_loop = ipc.clone();

    cx.spawn(async move |cx| {
        let mut last_tick = Instant::now();
        let mut wake_rx = wake_rx;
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
                for cmd in commands {
                    services::log::log_event("ipc", serde_json::json!({"command": cmd.as_str()}));
                    match cmd {
                        IpcCommand::Toggle => {
                            toggle_bar_window(cx, &store_for_loop, &wm_for_loop);
                        }
                        IpcCommand::Show => {
                            show_bar_window(cx, &store_for_loop, &wm_for_loop);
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
                            quit = true;
                        }
                        IpcCommand::Ping => {}
                    }
                }
                for event in events {
                    store_for_loop.update(cx, |s, cx| {
                        s.handle_event(event, Instant::now(), cx);
                    });
                }
                if should_tick {
                    store_for_loop.update(cx, |s, cx| {
                        s.tick(Instant::now(), cx);
                    });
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
