//! Driven Hexagonal port for symmetric EN/RU morphology, protected literals, and Aho-Corasick concepts.

use skill_issue_domain::retrieval::{
    AnalyzerProfile, DocumentAnalysis, DocumentTextFields, LexicalAnalysis, RetrievalArmConfig,
};

/// Dual lexical query keeping raw user prompt separate from weak-touch-enriched FTS text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DualLexicalQuery<'a> {
    /// Raw user prompt used for protected literals, morphology, and Aho-Corasick concepts.
    pub raw: &'a str,
    /// Enriched surface query (raw prompt plus optional weak touch tags) for FTS surface matching.
    pub fts: &'a str,
    /// Pull search includes active winners with blank descriptions.
    pub pull_scope: bool,
    /// Active Phase 2 retrieval arm flags.
    pub arms: RetrievalArmConfig,
}

impl<'a> DualLexicalQuery<'a> {
    /// Builds a symmetric dual query when no weak touch tags were appended.
    #[must_use]
    pub const fn plain(query: &'a str, arms: RetrievalArmConfig, pull_scope: bool) -> Self {
        Self {
            raw: query,
            fts: query,
            pull_scope,
            arms,
        }
    }
}

/// Synchronous, zero-network lexical analyzer port implemented in `crates/adapters`.
///
/// Keeps `crates/domain` strictly `std + thiserror` only while supplying bounded,
/// deterministic typed value objects for both index-time projection and query-time retrieval.
pub trait LexicalAnalyzerPort {
    /// Returns the pinned analyzer and glossary versions.
    fn profile(&self) -> AnalyzerProfile;

    /// Analyzes a raw user query BEFORE weak touch tags are appended.
    fn analyze_query(&self, raw_query: &str, arms: RetrievalArmConfig) -> LexicalAnalysis;

    /// Analyzes one indexed skill document symmetrically for single-FTS5 projection.
    fn analyze_document(&self, fields: &DocumentTextFields<'_>) -> DocumentAnalysis;
}
