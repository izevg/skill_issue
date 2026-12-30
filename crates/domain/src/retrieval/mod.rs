//! Stage 1 tokenization, RU/EN enrichment, Phase 2 lexical analysis, shortlisting, and judge state packing.

pub mod context;
pub mod lexical;
pub mod shortlist;
pub mod tokenize;

pub use context::{
    ApprovedContext, JudgeContextInput, JudgeStateError, pack_judge_state,
    pack_judge_state_with_signals, redact_secrets,
};
pub use lexical::{
    ANALYZER_VERSION, AnalyzerProfile, ConceptEvidenceKind, ConceptHit, DocumentAnalysis,
    DocumentTextFields, GLOSSARY_VERSION, LexicalAnalysis, MAX_CONCEPT_HITS,
    MAX_CONCEPT_WEIGHT_BPS, MAX_DOC_LITERALS, MAX_PROTECTED_LITERALS, MAX_STEM_TOKENS,
    MAX_TOTAL_CONCEPT_SIGNAL_BPS, ProtectedLiteral, ProtectedLiteralKind, RetrievalArmConfig,
    bounded_concept_signal_bps, bounded_concept_signal_score, deduplicate_concept_hits,
    encode_protected_literal, extract_protected_literals, extract_protected_literals_bounded,
    is_natural_language_span, is_protected_code_literal,
};
pub use shortlist::{
    DEFAULT_SHORTLIST_MAX, LexicalEvidence, MAX_SHORTLIST_CAP, STAGE1_FIELD_WEIGHTS,
    ShortlistCandidate, ShortlistOutcome, Stage1Mode, baseline_keyword_rank,
    normalize_lexical_scores, scoped_bm25_score, select_shortlist,
};
pub use tokenize::{
    build_fts_terms, build_unambiguous_fts_terms, enrich_tokens_ru_en, has_usable_query_terms,
    tokenize_query, tokenize_topic_drift, topic_drift_bps,
};
