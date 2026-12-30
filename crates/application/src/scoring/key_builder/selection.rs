//! Scope-fenced Stage 1 selection and materialization.
use super::NOUL_CHUNK_SIZE;
use crate::{
    ApplicationError,
    ports::{IndexedSkillRecord, RetrievalSkill, StateStorePort},
};
use skill_issue_domain::retrieval::{
    RetrievalArmConfig, ShortlistCandidate, normalize_lexical_scores,
};
use skill_issue_domain::session::SkillKey;
use std::collections::BTreeMap;

/// Hard eligibility for online semantic judging (push, online pull, online eval).
pub fn is_semantic_eligible(rec: &RetrievalSkill) -> bool {
    rec.available && rec.recommendable && !rec.muted && !rec.workflow_only
}

/// Hard eligibility for lexical pull (offline pull and transient-outage fallback).
pub fn is_lexical_pull_eligible(rec: &RetrievalSkill) -> bool {
    rec.available && !rec.muted && !rec.workflow_only
}

/// Converts an indexed skill record into a Stage 1 `ShortlistCandidate`.
pub fn record_to_shortlist(rec: &IndexedSkillRecord) -> ShortlistCandidate {
    ShortlistCandidate {
        scope_root_id: rec.key.scope_root_id.clone(),
        skill_id: rec.key.skill_id.clone(),
        name: rec.name.clone(),
        description: rec.description.clone(),
        keywords: rec.keywords.clone(),
        lex_score_bps: 0,
        pre_concept_score_bps: 0,
        has_raw_positive_hit: false,
        is_lexical_winner: false,
    }
}

/// Joins eligible records with FTS5/BM25 lexical evidence and normalizes scores.
pub fn score_lexical_candidates(
    store: &dyn StateStorePort,
    project_root: &str,
    query: &str,
    eligible: &[IndexedSkillRecord],
) -> Result<Vec<ShortlistCandidate>, ApplicationError> {
    let hits = store.query_lexical_candidates(project_root, query)?;
    let candidates = eligible.iter().map(|r| (&r.key, record_to_shortlist(r)));
    join_and_normalize(query, candidates, hits)
}

pub use crate::ports::DualLexicalQuery as DualStage1Query;

/// Joins eligible records with revision-fenced scope-isolated lexical evidence.
pub fn score_lexical_candidates_at_revision(
    store: &dyn StateStorePort,
    project_root: &str,
    query: &str,
    eligible: &[RetrievalSkill],
    expected_revision: u64,
    pull_scope: bool,
) -> Result<Vec<ShortlistCandidate>, ApplicationError> {
    let req = DualStage1Query::plain(query, RetrievalArmConfig::default(), pull_scope);
    score_lexical_candidates_at_revision_with_arms(
        store,
        project_root,
        req,
        eligible,
        expected_revision,
    )
}

/// Joins eligible records with revision-fenced lexical evidence using explicit Phase 2 arms
/// and dual raw/enriched query representation (exact ID match uses `req.raw`).
pub fn score_lexical_candidates_at_revision_with_arms(
    store: &dyn StateStorePort,
    project_root: &str,
    req: DualStage1Query<'_>,
    eligible: &[RetrievalSkill],
    expected_revision: u64,
) -> Result<Vec<ShortlistCandidate>, ApplicationError> {
    let hits =
        store.query_lexical_candidates_dual_at_revision(project_root, req, expected_revision)?;
    let candidates = eligible.iter().map(|r| (&r.key, ranking_key(r)));
    join_and_normalize(req.raw, candidates, hits)
}

fn join_and_normalize<'a>(
    query: &str,
    eligible: impl Iterator<Item = (&'a SkillKey, ShortlistCandidate)>,
    hits: Vec<crate::ports::LexicalCandidateHit>,
) -> Result<Vec<ShortlistCandidate>, ApplicationError> {
    let ev_map: BTreeMap<_, _> = hits
        .into_iter()
        .map(|h| (h.record.key, h.evidence))
        .collect();
    let pairs: Vec<_> = eligible
        .map(|(key, candidate)| (candidate, ev_map.get(key).copied().unwrap_or_default()))
        .collect();
    Ok(normalize_lexical_scores(query, &pairs, false)?)
}

/// Selects the real Stage 1 workload for an online semantic batch.
pub fn select_semantic_shortlist(
    store: &dyn StateStorePort,
    project_root: &str,
    query: &str,
    shortlist_max: usize,
    catalog_rev: u64,
    records: Vec<RetrievalSkill>,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    select_semantic_shortlist_dual(
        store,
        project_root,
        DualStage1Query::plain(query, RetrievalArmConfig::default(), false),
        shortlist_max,
        catalog_rev,
        records,
    )
}

/// Selects the Stage 1 online semantic shortlist keeping `req.raw` intact for exact ID
/// equality and literal extraction while allowing `req.fts` to carry weak touch tags.
pub fn select_semantic_shortlist_dual(
    store: &dyn StateStorePort,
    project_root: &str,
    req: DualStage1Query<'_>,
    shortlist_max: usize,
    catalog_rev: u64,
    records: Vec<RetrievalSkill>,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};

    let inputs = if records.len() <= NOUL_CHUNK_SIZE {
        records.iter().map(ranking_key).collect()
    } else {
        score_lexical_candidates_at_revision_with_arms(
            store,
            project_root,
            req,
            &records,
            catalog_rev,
        )?
    };
    let chosen = match select_shortlist(req.fts, &inputs, shortlist_max, Stage1Mode::OnlineSemantic)
    {
        ShortlistOutcome::FullPassThrough(items)
        | ShortlistOutcome::Shortlisted(items)
        | ShortlistOutcome::LexicalHits(items) => items,
        ShortlistOutcome::EmptyLexical => Vec::new(),
    };
    hydrate_selection(store, project_root, catalog_rev, records, &chosen)
}

// Runtime ordering uses only the scoped key. Text fields belong to the offline E1 ranker.
fn ranking_key(record: &RetrievalSkill) -> ShortlistCandidate {
    ShortlistCandidate {
        scope_root_id: record.key.scope_root_id.clone(),
        skill_id: record.key.skill_id.clone(),
        name: String::new(),
        description: String::new(),
        keywords: Vec::new(),
        lex_score_bps: 0,
        pre_concept_score_bps: 0,
        has_raw_positive_hit: false,
        is_lexical_winner: false,
    }
}

pub(crate) fn hydrate_selection(
    store: &dyn StateStorePort,
    project: &str,
    revision: u64,
    records: Vec<RetrievalSkill>,
    chosen: &[ShortlistCandidate],
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    let mut by_slot: BTreeMap<_, _> = records.into_iter().map(|r| (r.key.slot_id(), r)).collect();
    let selected = chosen
        .iter()
        .map(|item| {
            by_slot
                .remove(&(item.scope_root_id.clone(), item.skill_id.clone()))
                .ok_or_else(|| ApplicationError::StoreCorrupt("Invalid selected slot".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let keys = selected.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    let mut payloads = store.hydrate_winners_at_revision(project, revision, &keys)?;
    if payloads.iter().map(|r| &r.key).ne(keys.iter()) {
        return Err(ApplicationError::SessionBindingConflict(
            "Catalog winner changed".into(),
        ));
    }
    for (payload, winner) in payloads.iter_mut().zip(selected) {
        payload.pinned = winner.pinned;
        payload.muted = winner.muted;
    }
    Ok(payloads)
}
