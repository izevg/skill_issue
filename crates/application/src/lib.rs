#![forbid(unsafe_code)]
//! Application layer for `skill-issue`.
//!
//! Defines Hexagonal port traits and synchronous use cases orchestrating
//! push hooks, pull MCP/CLI operations, library indexing/validation/repair,
//! diagnostics/eval, and self-update strictly on top of `skill-issue-domain`.
//! Zero I/O, zero async, zero dependencies beyond `skill-issue-domain` and `thiserror`.

pub mod admin;
pub mod error;
pub mod library;
pub mod ports;
pub mod pull;
pub mod push;
pub mod scoring;
pub mod update;

pub use error::ApplicationError;
