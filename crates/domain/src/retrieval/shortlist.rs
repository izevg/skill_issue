//! Stage 1 shortlisting and isolated baseline substring keyword ranker (`THM-RANK-03`).

use std::cmp::Ordering;

use super::lexical::MAX_TOTAL_CONCEPT_SIGNAL_BPS;
use crate::{DomainError, activation::quantize_score_bps};

/// Default Stage 1 shortlist cap matching one `noul` chunk.
pub const DEFAULT_SHORTLIST_MAX: usize = 64;
/// Hard ceiling matching two `noul` chunks.
pub const MAX_SHORTLIST_CAP: usize = 128;
/// Frozen Stage 1 field weights (`name=8, description=3, keywords=5, headings=4, body=1`).
pub const STAGE1_FIELD_WEIGHTS: [f64; 5] = [8.0, 3.0, 5.0, 4.0, 1.0];

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

/// Computes scope-isolated Okapi/Lucene BM25 strictly over visible winner population `V`.
///
/// Each entry in `term_hits` is `(weighted_tf, visible_df)` for one query concept.
/// Returns the negated positive score (`<= 0.0`) to preserve SQLite FTS5's sign convention.
pub fn scoped_bm25_score(
    doc_len: u32,
    avgdl: f64,
    visible_doc_count: u32,
    term_hits: &[(f64, u32)],
) -> f64 {
    if visible_doc_count == 0 || term_hits.is_empty() {
        return 0.0;
    }
    let n = f64::from(visible_doc_count);
    let dl = f64::from(doc_len.max(1));
    let avg = avgdl.max(1.0);
    let length_norm = BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avg));
    let mut total = 0.0_f64;
    for &(weighted_tf, visible_df) in term_hits {
        if !weighted_tf.is_finite() || weighted_tf <= 0.0 || visible_df == 0 {
            continue;
        }
        let df = f64::from(visible_df.min(visible_doc_count));
        let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
        let tf_sat = (weighted_tf * (BM25_K1 + 1.0)) / (weighted_tf + length_norm);
        total += idf * tf_sat;
    }
    if total > 0.0 && total.is_finite() {
        -total
    } else {
        0.0
    }
}

/// Minimal candidate metadata for Stage 1 shortlisting and lexical scoring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortlistCandidate {
    /// Winning catalog root identifier.
    pub scope_root_id: String,
    /// Stable skill identifier.
    pub skill_id: String,
    /// Display name.
    pub name: String,
    /// Description text.
    pub description: String,
    /// Indexed keywords and tags.
    pub keywords: Vec<String>,
    /// Precomputed runtime FTS5/BM25 + structural + additive concept score in basis points `[0..=10_000]`.
    pub lex_score_bps: u16,
    /// Pre-concept lexical + structural score in basis points `[0..=10_000]` used to preserve baseline top-K membership.
    pub pre_concept_score_bps: u16,
    /// Positive raw lexical or concept evidence before quantization.
    pub has_raw_positive_hit: bool,
    /// True strictly when direct pre-concept lexical evidence (BM25 or exact ID) is positive.
    pub is_lexical_winner: bool,
}

/// Stage 1 evidence supplied by the FTS adapter for one candidate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LexicalEvidence {
    /// SQLite's signed BM25 result, or zero for no FTS hit.
    pub bm25: f64,
    /// Whether the skill belongs to the current project scope.
    pub project_scope_match: bool,
    /// Whether the skill has active continuity.
    pub active_continuity: bool,
    /// Whether the skill is an active prerequisite.
    pub active_prereq: bool,
    /// Deduplicated, bounded additive Aho-Corasick concept signal in basis points `[0..=7_500]`.
    pub concept_signal_bps: u16,
}

/// Distinguishes online semantic judging from full-catalog lexical pull/fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage1Mode {
    /// Online semantic judging: pass ALL `<= 64` eligible candidates; shortlist `> 64`.
    OnlineSemantic,
    /// Lexical pull/fallback: evaluate FULL eligible catalog and apply caller `limit` only.
    LexicalPull {
        /// Maximum number of lexical hits requested by caller.
        limit: usize,
    },
}

/// Outcome of Stage 1 candidate selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortlistOutcome {
    /// Small catalog (`|C| <= 64`) passed straight through with zero lexical floor.
    FullPassThrough(Vec<ShortlistCandidate>),
    /// Large online catalog (`|C| > 64`) trimmed to a bounded canonical shortlist.
    Shortlisted(Vec<ShortlistCandidate>),
    /// Full lexical pull results truncated strictly to caller `limit`.
    LexicalHits(Vec<ShortlistCandidate>),
    /// Empty lexical return scoped strictly to lexical pull/fallback or `|C| > 64` shortlist.
    EmptyLexical,
}

/// Isolated baseline `E1` substring keyword ranker (`name=8, key=8, exact_kw=10, partial_kw=5, desc=3`).
///
/// Used exclusively for offline baseline replay; runtime Stage 1 consumes FTS5/BM25 evidence.
pub fn baseline_keyword_rank(query: &str, candidate: &ShortlistCandidate) -> u32 {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 0;
    }
    let mut score = 0_u32;
    if candidate.name.to_lowercase().contains(&q) {
        score = score.saturating_add(8);
    }
    if candidate.skill_id.to_lowercase().contains(&q) {
        score = score.saturating_add(8);
    }
    for kw in &candidate.keywords {
        let lower_kw = kw.to_lowercase();
        if lower_kw == q {
            score = score.saturating_add(10);
        } else if lower_kw.contains(&q) || q.contains(&lower_kw) {
            score = score.saturating_add(5);
        }
    }
    if candidate.description.to_lowercase().contains(&q) {
        score = score.saturating_add(3);
    }
    score
}

struct RawScoreParts {
    pre_concept: f64,
    total: f64,
    is_lexical_winner: bool,
}

fn raw_score(
    query: &str,
    candidate: &ShortlistCandidate,
    evidence: LexicalEvidence,
) -> Result<RawScoreParts, DomainError> {
    if !evidence.bm25.is_finite() {
        return Err(DomainError::NonFiniteScore);
    }
    let exact_id_hit = !query.is_empty() && candidate.skill_id.to_lowercase() == query;
    let direct_lexical = (-evidence.bm25).max(0.0) + f64::from(exact_id_hit);
    let is_lexical_winner = direct_lexical > 0.0;
    let struct_bonus = 0.5 * f64::from(evidence.project_scope_match)
        + 0.25 * f64::from(evidence.active_continuity)
        + 0.25 * f64::from(evidence.active_prereq);
    let pre_concept = if is_lexical_winner {
        direct_lexical + struct_bonus
    } else {
        0.0
    };
    let concept = f64::from(
        evidence
            .concept_signal_bps
            .min(MAX_TOTAL_CONCEPT_SIGNAL_BPS),
    ) / 10_000.0;
    let total = if is_lexical_winner {
        pre_concept + concept
    } else if concept > 0.0 {
        concept
    } else {
        struct_bonus
    };
    Ok(RawScoreParts {
        pre_concept,
        total,
        is_lexical_winner,
    })
}

/// Normalizes the full set of scoped FTS observations, including structural bonuses
/// and bounded additive concept signal.
pub fn normalize_lexical_scores(
    query: &str,
    candidates: &[(ShortlistCandidate, LexicalEvidence)],
    absolute: bool,
) -> Result<Vec<ShortlistCandidate>, DomainError> {
    let query = query.trim().to_lowercase();
    let raw = candidates
        .iter()
        .map(|(candidate, evidence)| raw_score(&query, candidate, *evidence))
        .collect::<Result<Vec<_>, _>>()?;
    let pre_base = raw.iter().map(|r| r.pre_concept).fold(1.0_f64, f64::max);
    let total_base = raw.iter().map(|r| r.total).fold(1.0_f64, f64::max);
    candidates
        .iter()
        .zip(raw)
        .map(|((candidate, _), parts)| {
            let mut scored = candidate.clone();
            let pre_denom = if absolute {
                parts.pre_concept + 4.0
            } else {
                pre_base
            };
            let total_denom = if absolute {
                parts.total + 4.0
            } else {
                total_base
            };
            scored.pre_concept_score_bps = quantize_score_bps(parts.pre_concept / pre_denom)?;
            scored.lex_score_bps = quantize_score_bps(parts.total / total_denom)?;
            scored.has_raw_positive_hit = parts.total > 0.0;
            scored.is_lexical_winner = parts.is_lexical_winner;
            Ok(scored)
        })
        .collect()
}

fn compare_pre_concept(a: &ShortlistCandidate, b: &ShortlistCandidate) -> Ordering {
    b.pre_concept_score_bps
        .cmp(&a.pre_concept_score_bps)
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.skill_id.cmp(&b.skill_id))
}

fn compare_canonical(a: &ShortlistCandidate, b: &ShortlistCandidate) -> Ordering {
    b.is_lexical_winner
        .cmp(&a.is_lexical_winner)
        .then_with(|| b.lex_score_bps.cmp(&a.lex_score_bps))
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.skill_id.cmp(&b.skill_id))
}

fn select_bounded_hits(candidates: &[ShortlistCandidate], cap: usize) -> Vec<ShortlistCandidate> {
    let mut lexical: Vec<_> = candidates
        .iter()
        .filter(|cand| cand.has_raw_positive_hit && cand.is_lexical_winner)
        .cloned()
        .collect();
    lexical.sort_by(compare_pre_concept);
    lexical.truncate(cap);
    lexical.sort_by(compare_canonical);
    if lexical.len() >= cap {
        return lexical;
    }
    let mut concept_only: Vec<_> = candidates
        .iter()
        .filter(|cand| cand.has_raw_positive_hit && !cand.is_lexical_winner)
        .cloned()
        .collect();
    concept_only.sort_by(compare_canonical);
    concept_only.truncate(cap - lexical.len());
    lexical.extend(concept_only);
    lexical
}

/// Runtime Stage 1 candidate selection using FTS5/BM25 lexical scores (`THM-RANK-03`).
///
/// - `OnlineSemantic` with `|C| <= 64`: passes ALL eligible candidates with zero lexical floor.
/// - `OnlineSemantic` with `|C| > 64`: preserves exact baseline top-`K` lexical winner membership
///   before additive concept reranking, filling spare slots only with concept-only hits.
/// - `LexicalPull { limit }`: evaluates the FULL eligible catalog and applies caller `limit` only.
pub fn select_shortlist(
    query: &str,
    candidates: &[ShortlistCandidate],
    shortlist_max: usize,
    mode: Stage1Mode,
) -> ShortlistOutcome {
    if mode == Stage1Mode::OnlineSemantic && candidates.len() <= DEFAULT_SHORTLIST_MAX {
        let mut all = candidates.to_vec();
        all.sort_by(compare_canonical);
        return ShortlistOutcome::FullPassThrough(all);
    }
    if !super::tokenize::has_usable_query_terms(query) {
        return ShortlistOutcome::EmptyLexical;
    }
    let cap = match mode {
        Stage1Mode::OnlineSemantic => shortlist_max.clamp(1, MAX_SHORTLIST_CAP),
        Stage1Mode::LexicalPull { limit } => limit,
    };
    let has_any_positive = candidates.iter().any(|c| c.has_raw_positive_hit);
    if !has_any_positive {
        return ShortlistOutcome::EmptyLexical;
    }
    let selected = select_bounded_hits(candidates, cap);
    match mode {
        Stage1Mode::OnlineSemantic => ShortlistOutcome::Shortlisted(selected),
        Stage1Mode::LexicalPull { .. } => ShortlistOutcome::LexicalHits(selected),
    }
}

#[cfg(test)]
mod tests {
    use super::{ShortlistCandidate, compare_canonical};
    use std::cmp::Ordering;

    #[test]
    fn canonical_ties_prioritize_scope_before_skill_id() {
        // Arrange
        let extra = ShortlistCandidate {
            scope_root_id: "extra:b".into(),
            skill_id: "z-skill".into(),
            name: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            lex_score_bps: 3646,
            pre_concept_score_bps: 3646,
            has_raw_positive_hit: true,
            is_lexical_winner: true,
        };
        let global = ShortlistCandidate {
            scope_root_id: "global".into(),
            skill_id: "a-skill".into(),
            ..extra.clone()
        };

        // Act
        let order = compare_canonical(&extra, &global);

        // Assert
        assert_eq!(order, Ordering::Less);
    }
}
