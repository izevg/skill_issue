//! Pure `SessionRegistry` transitions split by lifecycle, delivery, and turn scoring.

pub mod delivery;
pub mod registry;
pub mod scoring;

pub use delivery::{LoadStageOutcome, NativeReadReport, TerminalReport};
pub use registry::SessionRegistry;
