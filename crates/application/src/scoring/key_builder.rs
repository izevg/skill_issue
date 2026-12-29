//! Pure builders for `AbstractCacheKey`, opaque handles, and authorized request bodies.

use std::collections::BTreeMap;

use skill_issue_domain::governor::{AbstractCacheKey, ChoiceGroup, OrderedCandidateKey};
use skill_issue_domain::retrieval::{
    ApprovedContext, JudgeContextInput, JudgeStateError, ShortlistCandidate,
    normalize_lexical_scores, pack_judge_state,
};
use skill_issue_domain::session::SessionRef;

use crate::ApplicationError;
use crate::ports::{
    ConfigPort, GlobalConfig, IndexedSkillRecord, ScoredCandidateItem, StateStorePort,
};

/// Cache schema version stored in `AbstractCacheKey`.
pub const CACHE_SCHEMA_VERSION: u32 = 1;
/// Prompt template revision stored in `AbstractCacheKey`.
pub const PROMPT_TEMPLATE_REVISION: u32 = 1;
/// Maximum candidates packed into a single `noul` POST request.
pub const NOUL_CHUNK_SIZE: usize = 64;
/// Maximum candidates packed into a single `choice` + `__none__` POST request.
pub const CHOICE_GROUP_SIZE: usize = 15;

/// Parameters for building a typed 11-field `AbstractCacheKey`.
pub struct KeyBuildParams<'a> {
    /// Canonical endpoint identity string.
    pub endpoint_key: &'a str,
    /// Trimmed non-floating model pin.
    pub model_pin: &'a str,
    /// Effective privacy policy revision.
    pub policy_revision: u32,
    /// Session/generation scope digest or `"unbound"`.
    pub scope_digest: &'a str,
    /// Scoped catalog fingerprint.
    pub catalog_fingerprint: &'a str,
    /// Scoring mode (`"noul"` or `"choice"`).
    pub mode: &'a str,
    /// Exact rendered judge state bytes.
    pub rendered_state: &'a str,
    /// Ordered opaque-handle candidates.
    pub candidates: &'a [ScoredCandidateItem],
}

/// Computes the isolated scope digest for a verified bound session/generation.
pub fn scope_digest_for_bound(session: &SessionRef) -> String {
    let host_label = format!("{:?}", session.key.host);
    let harness_label = format!("{:?}", session.key.harness);
    format!(
        "bound:{}:{}:{}:{}:{}",
        session.scope.project_root,
        session.scope.worktree_id,
        harness_label,
        host_label,
        session.generation
    )
}

/// Returns the isolated namespace digest for unbound pull searches.
pub fn scope_digest_unbound() -> &'static str {
    "unbound"
}

/// Assigns opaque `s<handle>` identifiers to ordered candidate records.
pub fn build_scored_candidates(records: &[IndexedSkillRecord]) -> Vec<ScoredCandidateItem> {
    records
        .iter()
        .enumerate()
        .map(|(idx, rec)| ScoredCandidateItem {
            handle: u32::try_from(idx).unwrap_or(u32::MAX),
            scope_root_id: rec.key.scope_root_id.clone(),
            skill_id: rec.key.skill_id.clone(),
            name: rec.name.clone(),
            description: rec.description.clone(),
            fingerprint: rec.key.version_hash.clone(),
        })
        .collect()
}

fn format_candidate_prompt(cand: &ScoredCandidateItem) -> String {
    format!("s{}:{}|{}", cand.handle, cand.name, cand.description)
}

/// Builds deterministic chunk body descriptors for `noul` mode (64 items/chunk).
pub fn noul_request_bodies(candidates: &[ScoredCandidateItem]) -> Vec<String> {
    candidates
        .chunks(NOUL_CHUNK_SIZE)
        .enumerate()
        .map(|(idx, chunk)| {
            let items: Vec<String> = chunk.iter().map(format_candidate_prompt).collect();
            format!("noul:{idx}:{}", items.join(";"))
        })
        .collect()
}

/// Builds deterministic group body descriptors for `choice` + `__none__` mode (15 items/group).
pub fn choice_request_bodies(candidates: &[ScoredCandidateItem]) -> Vec<String> {
    candidates
        .chunks(CHOICE_GROUP_SIZE)
        .enumerate()
        .map(|(idx, group)| {
            let items: Vec<String> = group.iter().map(format_candidate_prompt).collect();
            format!("choice:{idx}:{};__none__", items.join(";"))
        })
        .collect()
}

/// Builds explicit choice group handle boundaries aligned with `choice_request_bodies`.
pub fn build_choice_groups(candidates: &[ScoredCandidateItem]) -> Vec<ChoiceGroup> {
    candidates
        .chunks(CHOICE_GROUP_SIZE)
        .enumerate()
        .map(|(idx, group)| ChoiceGroup {
            id: u32::try_from(idx).unwrap_or(u32::MAX),
            handles: group.iter().map(|c| c.handle).collect(),
        })
        .collect()
}

/// Constructs an `AbstractCacheKey` for either `"noul"` or `"choice"` mode.
pub fn build_noul_key(params: &KeyBuildParams<'_>) -> AbstractCacheKey {
    let is_choice = params.mode == "choice";
    let ordered_candidates = params
        .candidates
        .iter()
        .map(|c| OrderedCandidateKey {
            handle: c.handle,
            scope_root_id: c.scope_root_id.clone(),
            skill_id: c.skill_id.clone(),
            fingerprint: c.fingerprint.clone(),
            approved_prompt: format_candidate_prompt(c),
        })
        .collect();
    let authorized_request_bodies = if is_choice {
        choice_request_bodies(params.candidates)
    } else {
        noul_request_bodies(params.candidates)
    };
    let choice_groups = if is_choice {
        build_choice_groups(params.candidates)
    } else {
        Vec::new()
    };
    AbstractCacheKey {
        schema_version: CACHE_SCHEMA_VERSION,
        endpoint_key: params.endpoint_key.to_string(),
        model_pin: params.model_pin.to_string(),
        policy_revision: params.policy_revision,
        scope_digest: params.scope_digest.to_string(),
        catalog_fingerprint: params.catalog_fingerprint.to_string(),
        mode: params.mode.to_string(),
        template_revision: PROMPT_TEMPLATE_REVISION,
        rendered_state: params.rendered_state.to_string(),
        ordered_candidates,
        authorized_request_bodies,
        choice_groups,
    }
}

/// Loads global config and applies any tightening-only override for `project_root`.
pub fn load_scoped_config(
    config_port: &dyn ConfigPort,
    project_root: &str,
) -> Result<GlobalConfig, ApplicationError> {
    let mut cfg = config_port.load_global_config()?;
    if let Some(proj) = config_port.load_project_override(project_root)? {
        cfg.invocation = cfg.invocation.tighten_for_project(&proj)?;
    }
    Ok(cfg)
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
        has_raw_positive_hit: false,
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
    let ev_map: BTreeMap<_, _> = hits
        .into_iter()
        .map(|h| (h.record.key.slot_id(), h.evidence))
        .collect();
    let pairs: Vec<_> = eligible
        .iter()
        .map(|r| {
            let ev = ev_map.get(&r.key.slot_id()).copied().unwrap_or_default();
            (record_to_shortlist(r), ev)
        })
        .collect();
    Ok(normalize_lexical_scores(query, &pairs, false)?)
}

/// Redacts and packs policy-approved context fields into a bounded judge state string.
pub fn pack_approved_state(
    query: &str,
    project_instructions: Option<&str>,
    dialogue_turns: &[&str],
    read_signals: (bool, u64),
    extra_secrets: &[String],
    max_chars: usize,
) -> Result<String, JudgeStateError> {
    let extra_refs: Vec<&str> = extra_secrets.iter().map(String::as_str).collect();
    pack_judge_state(&JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some(query),
            project_instructions,
            dialogue_turns,
            read_domain_mask: read_signals.1,
            allow_read_signals: read_signals.0,
            extra_secrets: &extra_refs,
        },
        state_max_chars: max_chars,
    })
}
