//! Long-lived non-UI work and adapters. Blocking driver/model work runs on OS
//! threads and reports back through an `EventQueue` polled on the GPUI
//! foreground executor. No pixels, audio or typed text are logged.

pub mod assistant;
pub mod events;
pub mod log;
pub mod models;
pub mod platform;

pub use assistant::{AssistantBackend, LocalModelHttpBackend};
pub use events::{spawn_worker, AppEvent, EventQueue};
pub use models::{LocalModelBackend, ModelBackend, ModelUiStatus};
pub use platform::{describe_action, execute_driver_action};
