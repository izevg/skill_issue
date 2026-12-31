//! Deterministic word-boundary Aho-Corasick multi-pattern concept matcher.

use std::collections::{BTreeMap, BTreeSet};

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use serde::Deserialize;
use skill_issue_application::ApplicationError;
use skill_issue_domain::retrieval::{
    ConceptEvidenceKind, ConceptHit, MAX_CONCEPT_WEIGHT_BPS, deduplicate_concept_hits,
};

use super::stemmer::{normalize_for_lexical, stem_single_token};

const EMBEDDED_LEXICON_JSON: &str = include_str!("lexicon_v1.json");

#[cfg(test)]
#[path = "tests/concepts.rs"]
mod tests;

#[derive(Debug, Deserialize)]
struct LexiconFile {
    concepts: Vec<ConceptRule>,
}

#[derive(Debug, Deserialize)]
struct ConceptRule {
    id: String,
    weight_bps: u16,
    #[serde(default)]
    direct: Vec<String>,
    #[serde(default)]
    conditional: Vec<String>,
    #[serde(default)]
    context_cues: Vec<String>,
    #[serde(default)]
    negative_cues: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
enum PatternRole {
    Direct,
    Conditional,
    ContextCue,
    NegativeCue,
}

#[derive(Debug, Clone)]
struct PatternTarget {
    concept_idx: usize,
    role: PatternRole,
    surface: String,
}

#[derive(Debug, Default)]
struct MatchFlags {
    direct_term: Option<String>,
    conditional_spans: Vec<(usize, String)>,
    context_spans: BTreeSet<usize>,
    has_negative_cue: bool,
}

/// Compiled Aho-Corasick automaton with strict Unicode word-boundary and contextual checks.
pub struct ConceptMatcher {
    rules: Vec<ConceptRule>,
    targets: Vec<PatternTarget>,
    automaton: AhoCorasick,
    pattern_concepts: BTreeMap<String, Vec<String>>,
    stem_concepts: BTreeMap<String, Vec<String>>,
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || is_combining_mark(ch)
}

fn has_unicode_word_boundaries(text: &str, start: usize, end: usize) -> bool {
    let before_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_word_char(ch));
    let after_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_word_char(ch));
    before_ok && after_ok
}

fn sentence_boundaries(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        let is_hard = matches!(ch, '\n' | '\r' | '!' | '?' | ';');
        let is_period_end = ch == '.' && chars.peek().is_none_or(|(_, next)| next.is_whitespace());
        if is_hard || is_period_end {
            ends.push(idx + ch.len_utf8());
        }
    }
    ends
}

fn span_of(boundaries: &[usize], pos: usize) -> usize {
    boundaries.partition_point(|&end| end <= pos)
}

fn push_unique_id(map: &mut BTreeMap<String, Vec<String>>, key: String, concept_id: &str) {
    let entry = map.entry(key).or_default();
    if !entry.iter().any(|existing| existing == concept_id) {
        entry.push(concept_id.to_string());
    }
}

fn index_rule_provenance(
    rule: &ConceptRule,
    pattern_concepts: &mut BTreeMap<String, Vec<String>>,
    stem_concepts: &mut BTreeMap<String, Vec<String>>,
) {
    for raw in rule.direct.iter().chain(&rule.conditional) {
        let normalized = normalize_for_lexical(raw.trim());
        if normalized.is_empty() {
            continue;
        }
        push_unique_id(pattern_concepts, normalized.clone(), &rule.id);
        if !normalized.contains(' ')
            && let Some(stem) = stem_single_token(&normalized)
        {
            push_unique_id(stem_concepts, stem, &rule.id);
        }
    }
}

fn push_patterns(
    patterns: &mut Vec<String>,
    targets: &mut Vec<PatternTarget>,
    concept_idx: usize,
    role: PatternRole,
    entries: &[String],
) {
    for raw in entries {
        let normalized = normalize_for_lexical(raw.trim());
        if normalized.is_empty() {
            continue;
        }
        patterns.push(normalized.clone());
        targets.push(PatternTarget {
            concept_idx,
            role,
            surface: normalized,
        });
    }
}

fn compile_rules(rules: Vec<ConceptRule>) -> Result<ConceptMatcher, ApplicationError> {
    let mut patterns = Vec::new();
    let mut targets = Vec::new();
    let mut pattern_concepts = BTreeMap::new();
    let mut stem_concepts = BTreeMap::new();
    for (idx, rule) in rules.iter().enumerate() {
        index_rule_provenance(rule, &mut pattern_concepts, &mut stem_concepts);
        push_patterns(
            &mut patterns,
            &mut targets,
            idx,
            PatternRole::Direct,
            &rule.direct,
        );
        push_patterns(
            &mut patterns,
            &mut targets,
            idx,
            PatternRole::Conditional,
            &rule.conditional,
        );
        push_patterns(
            &mut patterns,
            &mut targets,
            idx,
            PatternRole::ContextCue,
            &rule.context_cues,
        );
        push_patterns(
            &mut patterns,
            &mut targets,
            idx,
            PatternRole::NegativeCue,
            &rule.negative_cues,
        );
    }
    let automaton = AhoCorasickBuilder::new()
        .match_kind(MatchKind::Standard)
        .build(&patterns)
        .map_err(|err| ApplicationError::StoreCorrupt(format!("AC build failed: {err}")))?;
    Ok(ConceptMatcher {
        rules,
        targets,
        automaton,
        pattern_concepts,
        stem_concepts,
    })
}

fn apply_pattern_match(state: &mut MatchFlags, target: &PatternTarget, span: usize) {
    match target.role {
        PatternRole::Direct => {
            state
                .direct_term
                .get_or_insert_with(|| target.surface.clone());
        }
        PatternRole::Conditional => {
            state.conditional_spans.push((span, target.surface.clone()));
        }
        PatternRole::ContextCue => {
            state.context_spans.insert(span);
        }
        PatternRole::NegativeCue => state.has_negative_cue = true,
    }
}

fn finalize_concept_hits(rules: &[ConceptRule], states: Vec<MatchFlags>) -> Vec<ConceptHit> {
    let raw_hits: Vec<ConceptHit> = rules
        .iter()
        .zip(states)
        .filter(|(_, state)| !state.has_negative_cue)
        .filter_map(|(rule, state)| {
            let matched_term = state.direct_term.or_else(|| {
                state
                    .conditional_spans
                    .into_iter()
                    .find(|(span, _)| state.context_spans.contains(span))
                    .map(|(_, term)| term)
            })?;
            Some(ConceptHit {
                concept_id: rule.id.clone(),
                matched_term,
                evidence_kind: ConceptEvidenceKind::Concept,
                weight_bps: rule.weight_bps.min(MAX_CONCEPT_WEIGHT_BPS),
            })
        })
        .collect();
    deduplicate_concept_hits(&raw_hits)
}

fn merge_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
    }
    merged
}

// AC offsets refer to the normalized text. Lowercasing can expand a character,
// while the Cyrillic ё → е fold preserves byte width. Copy unmatched raw text
// so protected literals keep their spelling even beside a negative cue.
fn mask_negative_spans(text: &str, spans: Vec<(usize, usize)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    let mut offset = 0;
    for (start, end) in merge_spans(spans) {
        for ch in chars.by_ref() {
            if offset < start {
                out.push(ch);
            }
            offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            if offset >= end {
                break;
            }
        }
        out.push(' ');
    }
    out.push_str(chars.as_str());
    out
}

impl ConceptMatcher {
    /// Compiles the embedded reviewed EN/RU concept lexicon once.
    pub fn try_from_embedded() -> Result<Self, ApplicationError> {
        let parsed: LexiconFile = serde_json::from_str(EMBEDDED_LEXICON_JSON).map_err(|err| {
            ApplicationError::StoreCorrupt(format!("Invalid lexicon JSON: {err}"))
        })?;
        compile_rules(parsed.concepts)
    }

    /// Scans `text` for strict word-boundary concept matches with local sentence-window
    /// conditional disambiguation and negative-cue suppression.
    pub fn match_text(&self, text: &str) -> Vec<ConceptHit> {
        let normalized = normalize_for_lexical(text);
        if normalized.is_empty() {
            return Vec::new();
        }
        let boundaries = sentence_boundaries(&normalized);
        let mut states: Vec<MatchFlags> = (0..self.rules.len())
            .map(|_| MatchFlags::default())
            .collect();
        for found in self.automaton.find_overlapping_iter(&normalized) {
            if !has_unicode_word_boundaries(&normalized, found.start(), found.end()) {
                continue;
            }
            if let Some(target) = self.targets.get(found.pattern().as_usize())
                && let Some(state) = states.get_mut(target.concept_idx)
            {
                let span = span_of(&boundaries, found.start());
                apply_pattern_match(state, target, span);
            }
        }
        finalize_concept_hits(&self.rules, states)
    }

    /// Replaces matched word-boundary negative-cue spans with spaces while preserving
    /// unrelated query text so negated terms do not leak through raw FTS surface queries.
    pub fn strip_negative_spans(&self, text: &str) -> String {
        let normalized = normalize_for_lexical(text);
        if normalized.is_empty() {
            return String::new();
        }
        let mut spans = Vec::new();
        for found in self.automaton.find_overlapping_iter(&normalized) {
            if !has_unicode_word_boundaries(&normalized, found.start(), found.end()) {
                continue;
            }
            if let Some(target) = self.targets.get(found.pattern().as_usize())
                && matches!(target.role, PatternRole::NegativeCue)
            {
                spans.push((found.start(), found.end()));
            }
        }
        mask_negative_spans(text, spans)
    }

    /// Returns concept IDs whose direct or conditional lexicon surface equals `token`.
    pub fn concept_ids_for_surface(&self, token: &str) -> &[String] {
        let normalized = normalize_for_lexical(token);
        self.pattern_concepts
            .get(&normalized)
            .map_or(&[], Vec::as_slice)
    }

    // A concept hit retains only one trigger. Other phrases for the same concept may
    // independently have earned BM25 credit in a particular document.
    pub(super) fn phrases_for<'a>(
        &'a self,
        hits: &'a [ConceptHit],
    ) -> impl Iterator<Item = (&'a str, &'a [String])> {
        self.pattern_concepts.iter().filter_map(|(term, ids)| {
            (term.contains(' ') && hits.iter().any(|hit| ids.contains(&hit.concept_id)))
                .then_some((term.as_str(), ids.as_slice()))
        })
    }

    /// Returns concept IDs whose single-word lexicon pattern stems to `stem_token`.
    pub fn concept_ids_for_stem(&self, stem_token: &str) -> &[String] {
        self.stem_concepts
            .get(stem_token)
            .map_or(&[], Vec::as_slice)
    }
}
