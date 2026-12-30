#![forbid(unsafe_code)]
//! Pure domain crate for `skill-issue`.
//!
//! Contains deterministic models, state machines, invariants, scoring quantization,
//! activation policy, circuit breaker leasing, invocation governor, read guard,
//! touch-set masks, path/patch safety, retrieval primitives, and self-update rules.
//! Zero I/O, zero async, zero serialization dependencies (`std` + `thiserror` only).

pub mod activation;
pub mod breaker;
pub mod error;
pub mod governance;
pub mod governor;
pub mod identity;
pub mod retrieval;
pub mod safety;
pub mod session;
pub mod update;

pub use error::DomainError;
