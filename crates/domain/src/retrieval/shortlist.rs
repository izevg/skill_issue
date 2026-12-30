//! Stage 1 shortlisting and isolated baseline substring keyword ranker (`THM-RANK-03`).

use std::cmp::Ordering;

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
    /// Precomputed runtime FTS5/BM25 + structural score in basis points `[0..=10_000]`.
    pub lex_score_bps: u16,
    /// Positive raw lexical evidence before quantization.
    pub has_raw_positive_hit: bool,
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

fn raw_score(
    query: &str,
    candidate: &ShortlistCandidate,
    evidence: LexicalEvidence,
) -> Result<f64, DomainError> {
    if !evidence.bm25.is_finite() {
        return Err(DomainError::NonFiniteScore);
    }
    let exact_id_hit = !query.is_empty() && candidate.skill_id.to_lowercase() == query;
    Ok((-evidence.bm25).max(0.0)
        + f64::from(exact_id_hit)
        + 0.5 * f64::from(evidence.project_scope_match)
        + 0.25 * f64::from(evidence.active_continuity)
        + 0.25 * f64::from(evidence.active_prereq))
}

/// Normalizes the full set of scoped FTS observations, including structural bonuses.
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
    let base = raw.iter().copied().fold(1.0_f64, f64::max);
    candidates
        .iter()
        .zip(raw)
        .map(|((candidate, _), score)| {
            let mut scored = candidate.clone();
            let denominator = if absolute { score + 4.0 } else { base };
            scored.lex_score_bps = quantize_score_bps(score / denominator)?;
            scored.has_raw_positive_hit = score > 0.0;
            Ok(scored)
        })
        .collect()
}

fn compare_canonical(a: &ShortlistCandidate, b: &ShortlistCandidate) -> Ordering {
    b.lex_score_bps
        .cmp(&a.lex_score_bps)
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.skill_id.cmp(&b.skill_id))
}

fn rank_positive_hits(candidates: &[ShortlistCandidate]) -> Vec<ShortlistCandidate> {
    let mut scored: Vec<_> = candidates
        .iter()
        .filter(|cand| cand.has_raw_positive_hit)
        .cloned()
        .collect();
    scored.sort_by(compare_canonical);
    scored
}

/// Runtime Stage 1 candidate selection using FTS5/BM25 lexical scores (`THM-RANK-03`).
///
/// - `OnlineSemantic` with `|C| <= 64`: passes ALL eligible candidates with zero lexical floor.
/// - `OnlineSemantic` with `|C| > 64`: keeps positive lexical/exact-ID hits capped at `shortlist_max.clamp(1, 128)`.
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
    let fts_terms = super::tokenize::build_fts_terms(query);
    if fts_terms.is_empty() {
        return ShortlistOutcome::EmptyLexical;
    }
    let mut ranked = rank_positive_hits(candidates);
    if ranked.is_empty() {
        return ShortlistOutcome::EmptyLexical;
    }
    match mode {
        Stage1Mode::OnlineSemantic => {
            let cap = shortlist_max.clamp(1, MAX_SHORTLIST_CAP);
            ranked.truncate(cap);
            ShortlistOutcome::Shortlisted(ranked)
        }
        Stage1Mode::LexicalPull { limit } => {
            ranked.truncate(limit);
            ShortlistOutcome::LexicalHits(ranked)
        }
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
            has_raw_positive_hit: true,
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
