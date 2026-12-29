//! Stage 1 shortlisting and isolated baseline substring keyword ranker (`THM-RANK-03`).

use std::cmp::Ordering;

/// Default Stage 1 shortlist cap matching one `noul` chunk.
pub const DEFAULT_SHORTLIST_MAX: usize = 64;
/// Hard ceiling matching two `noul` chunks.
pub const MAX_SHORTLIST_CAP: usize = 128;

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
    /// Large online catalog (`|C| > 64`) trimmed to bounded shortlist preserving exact ID hits.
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

fn is_exact_id_hit(query: &str, candidate: &ShortlistCandidate) -> bool {
    let q = query.trim().to_lowercase();
    !q.is_empty() && candidate.skill_id.to_lowercase() == q
}

fn compare_canonical(a: &ShortlistCandidate, b: &ShortlistCandidate) -> Ordering {
    b.lex_score_bps
        .cmp(&a.lex_score_bps)
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.skill_id.cmp(&b.skill_id))
}

fn rank_positive_hits(query: &str, candidates: &[ShortlistCandidate]) -> Vec<ShortlistCandidate> {
    let mut scored: Vec<(bool, &ShortlistCandidate)> = candidates
        .iter()
        .filter_map(|cand| {
            let exact = is_exact_id_hit(query, cand);
            (exact || cand.lex_score_bps > 0).then_some((exact, cand))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| compare_canonical(a.1, b.1)));
    scored.into_iter().map(|(_, c)| c.clone()).collect()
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
    let mut ranked = rank_positive_hits(query, candidates);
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
