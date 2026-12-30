//! Pure domain value objects, protected literal extraction, and bounded concept signals.

pub mod concept_signal;
pub mod literals;

pub use concept_signal::{
    bounded_concept_signal_bps, bounded_concept_signal_score, deduplicate_concept_hits,
};
pub use literals::{
    encode_protected_literal, extract_protected_literals, extract_protected_literals_bounded,
    is_natural_language_span, is_protected_code_literal,
};

/// Pinned Phase 2 lexical analyzer version recorded in `catalog_meta`.
pub const ANALYZER_VERSION: &str = "phase2-lexical-v1";
/// Pinned EN/RU concept glossary version recorded in `catalog_meta`.
pub const GLOSSARY_VERSION: &str = "en-ru-concepts-v1";
/// Maximum protected literals extracted from a single user query.
pub const MAX_PROTECTED_LITERALS: usize = 32;
/// Maximum protected literals extracted per indexed skill document.
pub const MAX_DOC_LITERALS: usize = 128;
/// Maximum natural-language stem tokens emitted per query analysis.
pub const MAX_STEM_TOKENS: usize = 128;
/// Maximum deduplicated concept hits carried per analysis.
pub const MAX_CONCEPT_HITS: usize = 32;
/// Upper bound in basis points for any single concept hit (`0.25` raw score units).
pub const MAX_CONCEPT_WEIGHT_BPS: u16 = 2_500;
/// Upper bound in basis points for total additive `concept_signal` (`0.75` raw score units).
pub const MAX_TOTAL_CONCEPT_SIGNAL_BPS: u16 = 7_500;

/// Independent toggle flags for Phase 2 retrieval ablation arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetrievalArmConfig {
    /// Enable collision-free protected technical literal extraction and matching.
    pub protected_literals: bool,
    /// Enable symmetric EN/RU Snowball morphology on natural-language spans.
    pub morphology: bool,
    /// Enable word-boundary Aho-Corasick concept triggers with bounded additive `concept_signal`.
    pub aho_corasick_concepts: bool,
}

impl RetrievalArmConfig {
    /// Phase 0/1 scoped lexical baseline (all Phase 2 primitives disabled).
    #[must_use]
    pub const fn baseline() -> Self {
        Self {
            protected_literals: false,
            morphology: false,
            aho_corasick_concepts: false,
        }
    }

    /// All Phase 2 primitives enabled simultaneously (combined evaluation arm).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            protected_literals: true,
            morphology: true,
            aho_corasick_concepts: true,
        }
    }

    /// The combined literal and concept arms meet the offline retrieval gates.
    /// Concepts alone miss protected language names. Morphology remains opt-in
    /// because it increased false admissions on no-skill turns.
    #[must_use]
    pub const fn phase2_default() -> Self {
        Self {
            protected_literals: true,
            morphology: false,
            aho_corasick_concepts: true,
        }
    }

    /// Protected-literals-only ablation arm.
    #[must_use]
    pub const fn protected_literals_only() -> Self {
        Self {
            protected_literals: true,
            morphology: false,
            aho_corasick_concepts: false,
        }
    }

    /// Symmetric EN/RU morphology-only ablation arm.
    #[must_use]
    pub const fn morphology_only() -> Self {
        Self {
            protected_literals: false,
            morphology: true,
            aho_corasick_concepts: false,
        }
    }

    /// Word-boundary Aho-Corasick concepts-only ablation arm.
    #[must_use]
    pub const fn concepts_only() -> Self {
        Self {
            protected_literals: false,
            morphology: false,
            aho_corasick_concepts: true,
        }
    }
}

impl Default for RetrievalArmConfig {
    fn default() -> Self {
        Self::phase2_default()
    }
}

/// Pinned version profile describing the active lexical analyzer and glossary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzerProfile {
    /// Version identifier of the lexical analyzer pipeline.
    pub analyzer_version: String,
    /// Version identifier of the curated EN/RU concept glossary.
    pub glossary_version: String,
    /// Active Phase 2 arm flags for this analysis.
    pub arms: RetrievalArmConfig,
}

impl AnalyzerProfile {
    /// Builds the pinned Phase 2 analyzer profile for a specific arm configuration.
    #[must_use]
    pub fn pinned(arms: RetrievalArmConfig) -> Self {
        Self {
            analyzer_version: ANALYZER_VERSION.to_string(),
            glossary_version: GLOSSARY_VERSION.to_string(),
            arms,
        }
    }
}

/// Classification of an extracted protected technical literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProtectedLiteralKind {
    /// Punctuated language name (`C++`, `C#`, `F#`, `TLA+`).
    LanguageToken,
    /// Command-line flag (`--apply`, `--json`, `--dry-run`).
    CliFlag,
    /// Slashed file or route path (`src/main.rs`, `/v1/systemone`).
    SlashedPath,
    /// Dotted filename or identifier (`t3.json`, `a.b.c`, `config.toml`).
    DottedPath,
    /// Hyphenated identifier slug (`pdf-extract`, `team-coder`).
    HyphenSlug,
    /// Exact technical identifier (`k8s`, `SQLite`, `noul`, `fts5`).
    TechIdentifier,
    /// Code literal preserved in code context (`git`, `` `class` ``, `` `use` ``, `` `type` ``).
    CodeLiteral,
}

/// One protected technical literal preserved with collision-free FTS5 encoding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtectedLiteral {
    /// Lowercased canonical surface spelling (e.g., `"c++"`, `"--apply"`, `"t3.json"`).
    pub raw: String,
    /// Collision-free pure-alphanumeric FTS5 token (e.g., `"xlit632b2b"`).
    pub encoded: String,
    /// Structural classification of the literal.
    pub kind: ProtectedLiteralKind,
}

/// Evidence provenance rank used when deduplicating matches for one concept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConceptEvidenceKind {
    /// Curated Aho-Corasick concept match (lowest precedence).
    Concept = 1,
    /// Symmetric morphological stem match.
    Stem = 2,
    /// Reviewed operator alias match.
    Alias = 3,
    /// Exact literal or protected identifier match (highest precedence).
    Literal = 4,
}

/// Bounded concept match emitted by the lexical analyzer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConceptHit {
    /// Stable ASCII alphanumeric concept identifier (e.g., `"dbmigration"`).
    pub concept_id: String,
    /// Matched lowercased surface cue for audit/provenance.
    pub matched_term: String,
    /// Highest-precedence evidence kind for this concept.
    pub evidence_kind: ConceptEvidenceKind,
    /// Bounded additive contribution in basis points (`0..=MAX_CONCEPT_WEIGHT_BPS`).
    pub weight_bps: u16,
}

impl ConceptHit {
    /// Encoded pure-alphanumeric FTS5 primary-field token (`name`/`description`/`keywords`/`headings`).
    #[must_use]
    pub fn fts_primary_token(&self) -> String {
        format!("xcptp{}", self.concept_id)
    }

    /// Encoded pure-alphanumeric FTS5 body-only token (attenuated weight on match).
    #[must_use]
    pub fn fts_body_token(&self) -> String {
        format!("xcptb{}", self.concept_id)
    }

    /// Canonical FTS5 token alias pointing to the primary concept token.
    #[must_use]
    pub fn fts_token(&self) -> String {
        self.fts_primary_token()
    }
}

/// Bounded typed output returned by `LexicalAnalyzerPort::analyze_query`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexicalAnalysis {
    /// Pinned analyzer/glossary profile and arm settings.
    pub profile: AnalyzerProfile,
    /// Protected literals extracted from the raw user query before weak touch tags.
    pub protected_literals: Vec<ProtectedLiteral>,
    /// Natural-language surface tokens from the query.
    pub surface_tokens: Vec<String>,
    /// Symmetric EN/RU stem FTS tokens (`xstmen...` / `xstmru...`).
    pub stems: Vec<String>,
    /// Deduplicated, bounded concept hits from word-boundary Aho-Corasick matching.
    pub concept_hits: Vec<ConceptHit>,
}

/// Borrowed document fields passed symmetrically into `LexicalAnalyzerPort::analyze_document`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentTextFields<'a> {
    /// Skill display name.
    pub name: &'a str,
    /// Skill concise description.
    pub description: &'a str,
    /// Space-joined frontmatter keywords, tags, and active aliases.
    pub keywords: &'a str,
    /// Space-joined markdown headings.
    pub headings: &'a str,
    /// Indexed body prefix text.
    pub body: &'a str,
}

/// Symmetric index-time analysis projected into the single `skills_fts.analysis` column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentAnalysis {
    /// Pinned analyzer/glossary profile.
    pub profile: AnalyzerProfile,
    /// Protected literals discovered across document fields.
    pub protected_literals: Vec<ProtectedLiteral>,
    /// Deduplicated symmetric EN/RU stem tokens (`xstmen...` / `xstmru...`).
    pub stems: Vec<String>,
    /// Deduplicated concept hits discovered across document fields.
    pub concept_hits: Vec<ConceptHit>,
    /// Deterministic space-separated `skills_fts.analysis` projection string.
    pub encoded_analysis_text: String,
}
