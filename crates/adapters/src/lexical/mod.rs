//! Symmetric EN/RU Snowball morphology and word-boundary Aho-Corasick concept analyzer.

mod concepts;
mod stemmer;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::OnceLock;

use skill_issue_application::{ApplicationError, ports::LexicalAnalyzerPort};
use skill_issue_domain::retrieval::{
    AnalyzerProfile, ConceptHit, DocumentAnalysis, DocumentTextFields, LexicalAnalysis,
    MAX_DOC_LITERALS, MAX_STEM_TOKENS, RetrievalArmConfig, extract_protected_literals,
    extract_protected_literals_bounded, tokenize_query,
};

pub use concepts::ConceptMatcher;
pub use stemmer::{normalize_for_lexical, stem_natural_tokens, stem_single_token};

const MAX_DOC_STEMS: usize = 512;

/// Production `LexicalAnalyzerPort` backed by pure-Rust `rust-stemmers` and `aho-corasick`.
pub struct Phase2LexicalAnalyzer {
    concepts: ConceptMatcher,
}

impl std::fmt::Debug for Phase2LexicalAnalyzer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Phase2LexicalAnalyzer")
            .field("profile", &self.profile())
            .finish()
    }
}

impl Phase2LexicalAnalyzer {
    /// Builds a new analyzer from the compiled, reviewed EN/RU concept lexicon.
    pub fn try_new() -> Result<Self, ApplicationError> {
        let concepts = ConceptMatcher::try_from_embedded()?;
        Ok(Self { concepts })
    }

    /// Returns the process-wide shared analyzer instance initialized once.
    pub fn shared() -> Result<&'static Self, ApplicationError> {
        static SHARED: OnceLock<Result<Phase2LexicalAnalyzer, String>> = OnceLock::new();
        match SHARED.get_or_init(|| Self::try_new().map_err(|err| err.to_string())) {
            Ok(analyzer) => Ok(analyzer),
            Err(detail) => Err(ApplicationError::StoreCorrupt(detail.clone())),
        }
    }

    /// Strips matched word-boundary negative-cue spans from `text` while preserving
    /// unrelated query text so negated cues do not leak through raw FTS surface queries.
    pub fn strip_negative_spans(&self, text: &str) -> String {
        self.concepts.strip_negative_spans(text)
    }

    /// Returns concept IDs whose lexicon pattern matches `token`.
    pub fn concept_ids_for_surface(&self, token: &str) -> &[String] {
        self.concepts.concept_ids_for_surface(token)
    }

    pub(crate) fn phrases_for<'a>(
        &'a self,
        hits: &'a [ConceptHit],
    ) -> impl Iterator<Item = (&'a str, &'a [String])> {
        self.concepts.phrases_for(hits)
    }

    /// Returns concept IDs whose single-word lexicon pattern stems to `stem_token`.
    pub fn concept_ids_for_stem(&self, stem_token: &str) -> &[String] {
        self.concepts.concept_ids_for_stem(stem_token)
    }
}

impl LexicalAnalyzerPort for Phase2LexicalAnalyzer {
    fn profile(&self) -> AnalyzerProfile {
        AnalyzerProfile::pinned(RetrievalArmConfig::default())
    }

    fn analyze_query(&self, raw_query: &str, arms: RetrievalArmConfig) -> LexicalAnalysis {
        let positive_query = if arms.aho_corasick_concepts {
            self.concepts.strip_negative_spans(raw_query)
        } else {
            raw_query.to_string()
        };
        let protected_literals = if arms.protected_literals {
            extract_protected_literals(&positive_query)
        } else {
            Vec::new()
        };
        let surface_tokens = tokenize_query(&positive_query);
        let stems = if arms.morphology {
            stem_natural_tokens(&positive_query, MAX_STEM_TOKENS)
        } else {
            Vec::new()
        };
        let concept_hits = if arms.aho_corasick_concepts {
            self.concepts.match_text(raw_query)
        } else {
            Vec::new()
        };
        LexicalAnalysis {
            profile: AnalyzerProfile::pinned(arms),
            protected_literals,
            surface_tokens,
            stems,
            concept_hits,
        }
    }

    fn analyze_document(&self, fields: &DocumentTextFields<'_>) -> DocumentAnalysis {
        let primary = [
            fields.name,
            fields.description,
            fields.keywords,
            fields.headings,
        ]
        .join("\n");
        let combined = format!("{primary}\n{}", fields.body);
        let protected_literals = extract_protected_literals_bounded(&combined, MAX_DOC_LITERALS);
        let stems = stem_natural_tokens(&combined, MAX_DOC_STEMS);
        let primary_concepts = self.concepts.match_text(&primary);
        let body_concepts = self.concepts.match_text(fields.body);
        let primary_ids: BTreeSet<String> = primary_concepts
            .iter()
            .map(|hit| hit.concept_id.clone())
            .collect();
        let mut tokens = BTreeSet::new();
        for lit in &protected_literals {
            tokens.insert(lit.encoded.clone());
        }
        for stem in &stems {
            tokens.insert(stem.clone());
        }
        for hit in &primary_concepts {
            tokens.insert(hit.fts_primary_token());
        }
        for hit in &body_concepts {
            if !primary_ids.contains(&hit.concept_id) {
                tokens.insert(hit.fts_body_token());
            }
        }
        let mut merged_hits = primary_concepts;
        for hit in body_concepts {
            if !primary_ids.contains(&hit.concept_id) {
                merged_hits.push(hit);
            }
        }
        let concept_hits = skill_issue_domain::retrieval::deduplicate_concept_hits(&merged_hits);
        let encoded_analysis_text = tokens.into_iter().collect::<Vec<_>>().join(" ");
        DocumentAnalysis {
            profile: AnalyzerProfile::pinned(RetrievalArmConfig::all()),
            protected_literals,
            stems,
            concept_hits,
            encoded_analysis_text,
        }
    }
}
