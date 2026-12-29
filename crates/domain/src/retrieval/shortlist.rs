//! Stage 1 shortlisting and baseline substring keyword ranking (`THM-RANK-03`).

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
    /// Precomputed lexical score from FTS5/BM25 when available.
    pub lex_score_bps: u16,
}

/// Outcome of Stage 1 candidate selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortlistOutcome {
    /// Small catalog (`|C| <= 64`) passed straight through with zero lexical floor.
    FullPassThrough(Vec<ShortlistCandidate>),
    /// Large catalog (`|C| > 64`) trimmed to bounded shortlist preserving exact ID hits.
    Shortlisted(Vec<ShortlistCandidate>),
    /// Empty lexical return scoped strictly to lexical pull/fallback or `|C| > 64` shortlist.
    EmptyLexical,
}

/// Baseline substring keyword ranker (`name=8, key=8, exact_kw=10, partial_kw=5, desc=3`).
pub fn keyword_rank_score(query: &str, candidate: &ShortlistCandidate) -> u32 {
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

fn compare_shortlist(
    a: &(bool, u32, &ShortlistCandidate),
    b: &(bool, u32, &ShortlistCandidate),
) -> Ordering {
    b.0.cmp(&a.0)
        .then_with(|| b.1.cmp(&a.1))
        .then_with(|| b.2.lex_score_bps.cmp(&a.2.lex_score_bps))
        .then_with(|| a.2.scope_root_id.cmp(&b.2.scope_root_id))
        .then_with(|| a.2.skill_id.cmp(&b.2.skill_id))
}

/// Selects candidates for Stage 2 semantic judging or lexical pull (`THM-RANK-03`).
///
/// For online calls with `|C| <= 64`, returns ALL candidates with zero lexical floor.
/// For `|C| > 64` or explicit lexical pull, filters to positive lexical hits capped at
/// `shortlist_max.min(MAX_SHORTLIST_CAP)` while preserving exact ID hits first.
pub fn select_shortlist(
    query: &str,
    candidates: &[ShortlistCandidate],
    shortlist_max: usize,
    is_lexical_pull: bool,
) -> ShortlistOutcome {
    let cap = shortlist_max.clamp(1, MAX_SHORTLIST_CAP);
    if !is_lexical_pull && candidates.len() <= DEFAULT_SHORTLIST_MAX {
        return ShortlistOutcome::FullPassThrough(candidates.to_vec());
    }
    let enriched = super::tokenize::enrich_tokens_ru_en(&super::tokenize::tokenize_query(query));
    if enriched.is_empty() {
        return ShortlistOutcome::EmptyLexical;
    }
    let mut scored: Vec<(bool, u32, &ShortlistCandidate)> = candidates
        .iter()
        .filter_map(|cand| {
            let exact = is_exact_id_hit(query, cand);
            let kw_score = keyword_rank_score(query, cand);
            let total = kw_score.max(u32::from(cand.lex_score_bps));
            (exact || total > 0).then_some((exact, total, cand))
        })
        .collect();
    if scored.is_empty() {
        return ShortlistOutcome::EmptyLexical;
    }
    scored.sort_by(compare_shortlist);
    let selected = scored
        .into_iter()
        .take(cap)
        .map(|(_, _, cand)| cand.clone())
        .collect();
    ShortlistOutcome::Shortlisted(selected)
}
