//! `sky-agent` — intent router, prompt source, Rust-owned approval guard,
//! session-safe turn/agent loop, and fake-model integration tests.

pub mod guard;
pub mod prompt;
pub mod router;

pub use guard::{
    action_summary, is_fast_path_trusted, ApprovalDecision, Guard, GuardDecision, GuardError,
    GuardOutcome, PendingAction, DEFAULT_APPROVAL_TIMEOUT_MS,
};
pub use prompt::{
    build_prompt_bundle, language_instruction, system_prompt, user_text, PromptBundle, TurnKind,
    ACTION_MAX_TOKENS, CHAT_MAX_TOKENS, MAX_ANSWER_CHARS, POINT_MAX_TOKENS,
};
pub use router::{looks_like_screen_task, route, Route};

pub mod agent;

pub use agent::{
    control_hints, parse_point, strip_think, Agent, AgentModel, AgentSettings, Approver, NoHost,
    NoOverlay, OutcomeKind, OverlaySink, PointMark, TurnHost, TurnOutcome, MAX_ROUNDS,
};

pub mod model_adapter;

pub use model_adapter::ChatModelAdapter;
