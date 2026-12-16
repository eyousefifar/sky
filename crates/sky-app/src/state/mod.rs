//! Pure UI state machines (no GPUI types) so they can be unit-tested without a
//! window. GPUI views in `ui/` render these states and forward intent.

pub mod bar;
pub mod overlay;
pub mod review;
pub mod settings_state;

pub use bar::{BarPhase, BarState, EscAction, History};
pub use overlay::OverlayState;
pub use review::{ReviewFocus, ReviewOutcome, ReviewState};
