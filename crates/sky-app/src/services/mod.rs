//! Long-lived non-UI work and adapters. The production `sky_agent::Agent`
//! runs on a dedicated OS worker thread and reports back through an
//! `EventQueue` polled on the GPUI foreground executor. No pixels, audio or
//! typed text are logged.

pub mod events;
pub mod log;
pub mod models;
pub mod turns;

pub use events::{spawn_worker, AppEvent, EventQueue};
pub use models::{LocalModelBackend, ModelBackend, ModelUiStatus};
#[cfg(all(test, feature = "test-support"))]
pub use turns::offline_agent_model;
pub use turns::{agent_settings, production_agent_model, ModelInfo, TurnEngine, UiWake};
