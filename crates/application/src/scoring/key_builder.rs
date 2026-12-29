//! Pure builders for `AbstractCacheKey`, redacted opaque handles, and canonical wire bodies.

use std::collections::BTreeMap;

use skill_issue_domain::governor::{AbstractCacheKey, ChoiceGroup, OrderedCandidateKey};
use skill_issue_domain::retrieval::{
    ApprovedContext, JudgeContextInput, JudgeStateError, ShortlistCandidate,
    normalize_lexical_scores, pack_judge_state_with_signals, redact_secrets,
};
use skill_issue_domain::session::SessionRef;

use crate::ApplicationError;
use crate::ports::{
    ConfigPort, EndpointPrivacyPolicy, GlobalConfig, IndexedSkillRecord, ScoredCandidateItem,
    StateStorePort, SystemOneEndpointConfig,
};

/// Cache schema version stored in `AbstractCacheKey` (v2: injective scope & group-joined choice).
pub const CACHE_SCHEMA_VERSION: u32 = 2;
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
    /// Ordered redacted opaque-handle candidates.
    pub candidates: &'a [ScoredCandidateItem],
}

/// Computes the injective length-framed scope digest for a verified bound session/generation (`M10`).
pub fn scope_digest_for_bound(session: &SessionRef) -> String {
    session.canonical_bound_scope_key()
}

/// Single authoritative startup configuration validation gate (`M14`).
///
/// Validates `SYSTEMONE_MODEL_URL`, `SYSTEMONE_MODEL_PIN`, and optional credential whenever
/// online scoring is enabled (`!explicit_offline && cfg.scorer_enabled`). Explicit offline
/// mode (`scorer.enabled = false` or `--offline`) skips mandatory endpoint validation.
pub fn validate_startup_config(
    config_port: &dyn ConfigPort,
    explicit_offline: bool,
) -> Result<(GlobalConfig, Option<SystemOneEndpointConfig>), ApplicationError> {
    let cfg = config_port.load_global_config()?;
    if explicit_offline || !cfg.scorer_enabled {
        return Ok((cfg, None));
    }
    let endpoint = config_port.load_endpoint_config()?;
    Ok((cfg, Some(endpoint)))
}

/// Resolves global config plus optional endpoint for status reporting (`M14`).
///
/// Enforces mandatory endpoint config when online (`scorer_enabled == true`), and surfaces a
/// valid configured endpoint if present while degrading `ScorerConfigInvalid` to `None` when
/// explicitly offline (`scorer_enabled == false`).
pub fn load_status_config(
    config_port: &dyn ConfigPort,
) -> Result<(GlobalConfig, Option<SystemOneEndpointConfig>), ApplicationError> {
    let (cfg, validated) = validate_startup_config(config_port, false)?;
    if validated.is_some() || cfg.scorer_enabled {
        return Ok((cfg, validated));
    }
    match config_port.load_endpoint_config() {
        Ok(ep) => Ok((cfg, Some(ep))),
        Err(ApplicationError::ScorerConfigInvalid(_)) => Ok((cfg, None)),
        Err(err) => Err(err),
    }
}

/// Returns the isolated namespace digest for unbound pull searches.
pub fn scope_digest_unbound() -> &'static str {
    "unbound"
}

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Encodes one `noul` chunk request into exact deterministic wire JSON bytes.
pub fn encode_noul_wire_body(
    model_pin: &str,
    rendered_state: &str,
    chunk: &[ScoredCandidateItem],
) -> String {
    let entries: Vec<String> = chunk
        .iter()
        .map(|cand| {
            let prompt = format!(
                "Does fulfilling CURRENT REQUEST require loading skill `{}`? Scope: {}. Return false for casual conversation, brief acknowledgments, or tasks outside this scope.",
                cand.name, cand.description
            );
            format!(
                "{}:{{\"type\":\"noul\",\"instructions\":{}}}",
                json_escape(&format!("s{}", cand.handle)),
                json_escape(&prompt)
            )
        })
        .collect();
    format!(
        "{{\"model\":{},\"state\":{},\"questions\":{{{}}}}}",
        json_escape(model_pin),
        json_escape(rendered_state),
        entries.join(",")
    )
}

/// Encodes one `choice` + `__none__` group into exact deterministic wire JSON bytes.
pub fn encode_choice_wire_body(
    model_pin: &str,
    rendered_state: &str,
    group: &[ScoredCandidateItem],
) -> String {
    let mut entries: Vec<String> = group
        .iter()
        .map(|cand| {
            let text = if cand.description.is_empty() {
                cand.name.clone()
            } else {
                format!("{}. {}", cand.name, cand.description)
            };
            format!(
                "{}:{}",
                json_escape(&format!("s{}", cand.handle)),
                json_escape(&text)
            )
        })
        .collect();
    entries.push(
        "\"__none__\":\"No skill is required: casual conversation, brief acknowledgment, or general task.\""
            .to_string(),
    );
    format!(
        "{{\"model\":{},\"state\":{},\"questions\":{{\"skills\":{{\"type\":\"choice\",\"instructions\":\"Select the skill required to fulfill CURRENT REQUEST, or __none__ if no skill applies.\",\"criteria\":{{{}}}}}}}}}",
        json_escape(model_pin),
        json_escape(rendered_state),
        entries.join(",")
    )
}

/// Redacts catalog metadata under policy and drops candidates whose name or description empties.
pub fn redact_and_build_candidates(
    records: &[IndexedSkillRecord],
    privacy: &EndpointPrivacyPolicy,
) -> Result<Vec<ScoredCandidateItem>, ApplicationError> {
    if !privacy.allow_catalog_metadata {
        return Err(ApplicationError::PrivacyPolicyBlocked(
            "catalog metadata denied by endpoint privacy policy".into(),
        ));
    }
    let extra_refs: Vec<&str> = privacy.extra_secrets.iter().map(String::as_str).collect();
    let mut out = Vec::with_capacity(records.len());
    for (idx, rec) in records.iter().enumerate() {
        let name = redact_secrets(&rec.name, &extra_refs).trim().to_string();
        let description = redact_secrets(&rec.description, &extra_refs)
            .trim()
            .chars()
            .take(600)
            .collect::<String>();
        if name.is_empty() || description.is_empty() {
            continue;
        }
        out.push(ScoredCandidateItem {
            handle: u32::try_from(idx).unwrap_or(u32::MAX),
            scope_root_id: rec.key.scope_root_id.clone(),
            skill_id: rec.key.skill_id.clone(),
            name,
            description,
            fingerprint: rec.key.version_hash.clone(),
        });
    }
    Ok(out)
}

/// Returns exact wire JSON bodies for `noul` chunks (64 items/chunk).
pub fn noul_wire_bodies(
    model_pin: &str,
    rendered_state: &str,
    candidates: &[ScoredCandidateItem],
) -> Vec<String> {
    candidates
        .chunks(NOUL_CHUNK_SIZE)
        .map(|chunk| encode_noul_wire_body(model_pin, rendered_state, chunk))
        .collect()
}

/// Returns exact wire JSON bodies for `choice` + `__none__` groups (15 items/group).
pub fn choice_wire_bodies(
    model_pin: &str,
    rendered_state: &str,
    candidates: &[ScoredCandidateItem],
) -> Vec<String> {
    candidates
        .chunks(CHOICE_GROUP_SIZE)
        .map(|group| encode_choice_wire_body(model_pin, rendered_state, group))
        .collect()
}

/// Builds explicit choice group handle boundaries aligned with `choice_wire_bodies`.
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

/// Constructs an `AbstractCacheKey` embedding exact canonical wire JSON bodies.
pub fn build_mode_key(params: &KeyBuildParams<'_>) -> AbstractCacheKey {
    let is_choice = params.mode == "choice";
    let ordered_candidates = params
        .candidates
        .iter()
        .map(|c| OrderedCandidateKey {
            handle: c.handle,
            scope_root_id: c.scope_root_id.clone(),
            skill_id: c.skill_id.clone(),
            fingerprint: c.fingerprint.clone(),
            approved_prompt: format!("s{}:{}|{}", c.handle, c.name, c.description),
        })
        .collect();
    let authorized_request_bodies = if is_choice {
        choice_wire_bodies(params.model_pin, params.rendered_state, params.candidates)
    } else {
        noul_wire_bodies(params.model_pin, params.rendered_state, params.candidates)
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

/// Judge state produced by the domain privacy projection.
#[derive(Clone, PartialEq, Eq)]
pub struct ApprovedJudgeState {
    rendered: String,
    policy: EndpointPrivacyPolicy,
    used_read_domains: u64,
}

impl ApprovedJudgeState {
    pub(super) fn authorized_by(&self, policy: &EndpointPrivacyPolicy) -> bool {
        self.policy == *policy
    }

    /// Exact strong domain bitmask emitted into the `READ DOMAINS:` section (`M05`).
    pub fn used_read_domains(&self) -> u64 {
        self.used_read_domains
    }
}

impl std::ops::Deref for ApprovedJudgeState {
    type Target = str;

    fn deref(&self) -> &str {
        &self.rendered
    }
}

/// Redacts and packs policy-approved context fields strictly honoring per-section allow flags.
pub fn pack_approved_state(
    query: &str,
    project_instructions: Option<&str>,
    dialogue_turns: &[&str],
    read_mask: u64,
    privacy: &EndpointPrivacyPolicy,
    max_chars: usize,
) -> Result<ApprovedJudgeState, JudgeStateError> {
    let extra_refs: Vec<&str> = privacy.extra_secrets.iter().map(String::as_str).collect();
    let req_field = privacy.allow_current_request.then_some(query);
    let instr_field = privacy
        .allow_project_instructions
        .then_some(project_instructions)
        .flatten();
    let turns: &[&str] = if privacy.allow_dialogue_history {
        dialogue_turns
    } else {
        &[]
    };
    pack_judge_state_with_signals(&JudgeContextInput {
        approved: ApprovedContext {
            current_request: req_field,
            project_instructions: instr_field,
            dialogue_turns: turns,
            read_domain_mask: if privacy.allow_read_signals {
                read_mask
            } else {
                0
            },
            allow_read_signals: privacy.allow_read_signals,
            extra_secrets: &extra_refs,
        },
        state_max_chars: max_chars,
    })
    .map(|(rendered, used_read_domains)| ApprovedJudgeState {
        rendered,
        policy: privacy.clone(),
        used_read_domains,
    })
}

/// Selects the real Stage 1 workload for an online semantic batch.
pub(crate) fn select_semantic_shortlist(
    store: &dyn StateStorePort,
    project_root: &str,
    query: &str,
    shortlist_max: usize,
    records: Vec<IndexedSkillRecord>,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};

    let inputs = if records.len() <= NOUL_CHUNK_SIZE {
        records.iter().map(record_to_shortlist).collect()
    } else {
        score_lexical_candidates(store, project_root, query, &records)?
    };
    let chosen = match select_shortlist(query, &inputs, shortlist_max, Stage1Mode::OnlineSemantic) {
        ShortlistOutcome::FullPassThrough(items)
        | ShortlistOutcome::Shortlisted(items)
        | ShortlistOutcome::LexicalHits(items) => items,
        ShortlistOutcome::EmptyLexical => Vec::new(),
    };
    let mut records: BTreeMap<_, _> = records
        .into_iter()
        .map(|rec| (rec.key.slot_id(), rec))
        .collect();
    Ok(chosen
        .into_iter()
        .filter_map(|candidate| records.remove(&(candidate.scope_root_id, candidate.skill_id)))
        .collect())
}
