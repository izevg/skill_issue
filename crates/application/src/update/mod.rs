//! Hookah-parity self-update orchestration use case.

pub mod service;

pub use service::{UpdateDeps, UpdateOutcome, run_update};
