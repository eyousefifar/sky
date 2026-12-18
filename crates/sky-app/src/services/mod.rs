//! Long-lived non-UI work and adapters. The production `sky_agent::Agent`
//! runs on a dedicated OS worker thread and reports back through an
//! `EventQueue` polled on the GPUI foreground executor. Model operations and
//! speech engines run off the foreground as well. No pixels, audio or typed
//! text are logged.

pub mod events;
pub mod input;
pub mod log;
pub mod model_ops;
pub mod models;
pub mod speech;
pub mod turns;

pub use events::{AppEvent, EventQueue, SpeechScope};
pub use models::{LocalModelBackend, ModelBackend, ModelUiStatus};
pub use speech::SpeechService;
#[cfg(all(test, feature = "test-support"))]
pub use turns::offline_agent_model;
pub use turns::{agent_settings, production_agent_model, ModelInfo, TurnEngine, UiWake};
