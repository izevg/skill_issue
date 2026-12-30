//! Resolve the requested winner before considering either a bound or a gateway terminal.
use crate::ApplicationError;
use crate::ports::IndexedSkillRecord;
use crate::pull::resolve_skill_record;
use skill_issue_domain::governor::{
    McpDegradedDisposition, McpDegradedFacts, McpLoadFacts, VerifiedMcpLoadWitness,
    classify_mcp_degraded, verify_mcp_load_promotion,
};

use super::mcp_commit::{ObservationTarget, commit_observation};
use super::mcp_types::{McpLoadPayload, McpLoadSkillObservation, McpVisibilityReceipt};
use super::{ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest, stat_active_artifact};

pub(super) fn handle_mcp_load_observed(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    obs: &McpLoadSkillObservation,
    receipt: Option<&McpVisibilityReceipt>,
) -> ToolObserveOutcome {
    match resolve_target(deps, req, obs) {
        Ok(Some(target)) => commit_observation(deps, req, target, receipt)
            .unwrap_or_else(|err| ToolObserveOutcome::Degraded(err.to_string())),
        Ok(None) => ToolObserveOutcome::NoOp,
        Err(err) => ToolObserveOutcome::Degraded(err.to_string()),
    }
}

fn classify_request<'a>(
    obs: &'a McpLoadSkillObservation,
    tool_id: &str,
) -> Option<(&'a str, McpDegradedDisposition)> {
    let requested = obs.requested_skill.as_deref()?;
    let disposition = classify_mcp_degraded(McpDegradedFacts {
        input_conflict: obs.input_conflict,
        is_error: obs.is_error,
        has_range: obs.has_range,
        truncated: obs.truncated == Some(true),
        ranged_or_partial: obs.ranged_or_partial == Some(true),
        has_raw_response: obs.has_raw_response,
        tool_id,
    });
    // A present but undecodable response has unknown provenance. It cannot authorize a
    // gateway request, even if an outer error flag or a selector survived decoding.
    if disposition == McpDegradedDisposition::Ignore
        || (obs.has_raw_response && obs.response.is_none())
    {
        return None;
    }
    Some((requested, disposition))
}

fn resolve_target(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    obs: &McpLoadSkillObservation,
) -> Result<Option<ObservationTarget>, ApplicationError> {
    let Some((requested, disposition)) = classify_request(obs, &req.tool_id) else {
        return Ok(None);
    };
    let Some(record) =
        resolve_skill_record(deps.store, &req.session.scope.project_root, requested)?
    else {
        return Ok(None);
    };
    let Some(bound_id) = invocation(obs, &record, req.session.generation) else {
        return Ok(None);
    };
    let Some(root) = deps.store.load_skill_root(&record.key.scope_root_id)? else {
        return Ok(None);
    };
    let witness = obs
        .response
        .as_ref()
        .filter(|_| !obs.is_error)
        .and_then(|payload| verify(deps, req, obs, payload, &record));
    if witness.is_some() && !live_artifact_matches(deps, &record)? {
        return Ok(None);
    }
    Ok(Some(ObservationTarget {
        record,
        root,
        bound_id,
        witness,
        disposition,
    }))
}

fn live_artifact_matches(
    deps: &ToolObserveDeps<'_>,
    record: &IndexedSkillRecord,
) -> Result<bool, ApplicationError> {
    Ok(stat_active_artifact(deps.fs, deps.store, record)?
        .is_some_and(|stat| stat.digest == record.digest && stat.utf8_bytes == record.bytes))
}

fn invocation(
    obs: &McpLoadSkillObservation,
    record: &IndexedSkillRecord,
    generation: u64,
) -> Option<Option<u64>> {
    let pin_matches = obs
        .expected_fingerprint
        .as_ref()
        .is_none_or(|fp| *fp == record.key.version_hash);
    let Some(payload) = obs.response.as_ref() else {
        return pin_matches.then_some(None);
    };
    if !same_skill(payload, record) {
        return None;
    }
    match (
        payload.session_binding.as_str(),
        payload.invocation_id,
        payload.context_generation,
    ) {
        ("unbound", None, None) => Some(None),
        ("bound", Some(id), Some(origin))
            if id != 0
                && origin == generation
                && pin_matches
                && payload.file_sha256 == record.digest
                && payload.total_bytes == record.bytes =>
        {
            Some(Some(id))
        }
        _ => None,
    }
}

fn verify(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    obs: &McpLoadSkillObservation,
    payload: &McpLoadPayload,
    record: &IndexedSkillRecord,
) -> Option<VerifiedMcpLoadWitness> {
    let computed_digest = format!("sha256:{}", deps.fs.sha256_hex(payload.content.as_bytes()));
    let facts = McpLoadFacts {
        success: Some(!obs.is_error),
        input_conflict: obs.input_conflict,
        has_range: obs.has_range,
        truncated: obs.truncated == Some(true) || payload.truncated,
        ranged_or_partial: obs.ranged_or_partial == Some(true),
        expected_fingerprint: obs.expected_fingerprint.as_deref(),
        offset_bytes: payload.offset_bytes,
        next_offset: payload.next_offset,
        returned_bytes: payload.returned_bytes,
        total_bytes: payload.total_bytes,
        content_bytes: payload.content.len() as u64,
        computed_digest: &computed_digest,
        reported_digest: &payload.file_sha256,
        reported_fingerprint: &payload.content_fingerprint,
        reported_root_id: &payload.scope_root_id,
        reported_skill_id: &payload.skill_id,
        schema_version: &payload.schema_version,
        expected_key: &record.key,
        expected_digest: &record.digest,
        expected_bytes: record.bytes,
        session: &req.session,
        tool_id: &req.tool_id,
    };
    verify_mcp_load_promotion(&facts)
}

fn same_skill(payload: &McpLoadPayload, record: &IndexedSkillRecord) -> bool {
    payload.schema_version == "1"
        && payload.skill_id == record.key.skill_id
        && payload.scope_root_id == record.key.scope_root_id
        && payload.content_fingerprint == record.key.version_hash
}
