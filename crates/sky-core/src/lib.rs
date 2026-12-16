//! `sky-core` — pure Rust domain types with no I/O.
//!
//! Contains the action schema and validation, the local fast-path command parser
//! (English + Persian), model/profile configuration parsing, the session epoch,
//! and shared error types.

pub mod action;
pub mod config;
pub mod error;
pub mod parser;
pub mod session;

pub use action::{
    action_json_schema, canonical_app, is_known_app, is_safe_key, mutates, needs_review,
    point_json_schema, validate_action, validate_chord, validate_steps, Action, ActionError,
    MAX_ANSWER_CHARS, MAX_STEPS, MAX_TEXT_CHARS,
};
pub use config::{
    load_models_toml, parse_models_toml, ModelFile, ModelRole, ModelSpec, ModelsConfig, Profile,
    Settings,
};
pub use error::SkyError;
pub use parser::{is_rtl_text, Language, LocalCommand, LocalCommandParser, ParsedCommand};
pub use session::{EpochGuard, Session};
