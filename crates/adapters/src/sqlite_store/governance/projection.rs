//! Store compiled decisions without the raw overlay document or its untrusted extra fields.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;
use skill_issue_domain::governance::{
    CompiledAliasEntry, EffectiveEvidenceStatus, OverlayCompilation, QuarantineReason,
    QuarantinedAliasEntry, canonical_alias_set_payload,
};

#[derive(Serialize, Deserialize)]
#[serde(remote = "EffectiveEvidenceStatus", rename_all = "snake_case")]
enum Evidence {
    OperatorReviewedUntested,
    LocalReplayVerified,
    StaleUnverified,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "QuarantineReason", rename_all = "SCREAMING_SNAKE_CASE")]
enum Reason {
    UnsupportedSchemaVersion,
    InvalidNamespace,
    UnmappedNamespace,
    AmbiguousNamespace,
    InvalidSkillId,
    MissingSkill,
    DuplicateEntryKey,
    InvalidTextDigest,
    TextDigestMismatch,
    InvalidAliases,
    InvalidFacets,
    InvalidApproval,
    MalformedEntry,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "CompiledAliasEntry")]
struct Active {
    namespace: String,
    scope_root_id: String,
    skill_id: String,
    expected_text_digest: String,
    aliases: Vec<String>,
    roles: Vec<String>,
    domain: Option<String>,
    #[serde(with = "Evidence")]
    evidence_status: EffectiveEvidenceStatus,
    approved_at_ms: u64,
    alias_digest: String,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "QuarantinedAliasEntry")]
struct Rejected {
    namespace: String,
    scope_root_id: Option<String>,
    skill_id: String,
    #[serde(with = "Reason")]
    reason: QuarantineReason,
    message: String,
}

#[derive(Serialize, Deserialize)]
struct ActiveRow(#[serde(with = "Active")] CompiledAliasEntry);

#[derive(Serialize, Deserialize)]
struct RejectedRow(#[serde(with = "Rejected")] QuarantinedAliasEntry);

#[derive(Serialize, Deserialize)]
struct Projection {
    schema_version: u32,
    active: Vec<ActiveRow>,
    quarantined: Vec<RejectedRow>,
    ambiguous_namespaces: BTreeMap<String, Vec<String>>,
}

pub(in crate::sqlite_store) fn write(
    compiled: &OverlayCompilation,
) -> Result<String, ApplicationError> {
    super::encode(&Projection {
        schema_version: compiled.schema_version,
        active: compiled.active.values().cloned().map(ActiveRow).collect(),
        quarantined: compiled
            .quarantined
            .iter()
            .cloned()
            .map(RejectedRow)
            .collect(),
        ambiguous_namespaces: compiled.ambiguous_namespaces.clone(),
    })
}

pub(super) fn read(raw: &str, digest: &str) -> Result<OverlayCompilation, ApplicationError> {
    let projection: Projection = super::decode(raw)?;
    let active = projection
        .active
        .into_iter()
        .map(|ActiveRow(entry)| ((entry.scope_root_id.clone(), entry.skill_id.clone()), entry))
        .collect();
    let hash = crate::digest::sha256_hex(&canonical_alias_set_payload(&active));
    if digest != format!("sha256:{hash}") {
        return Err(ApplicationError::StoreCorrupt(
            "Published overlay digest mismatch".into(),
        ));
    }
    Ok(OverlayCompilation {
        schema_version: projection.schema_version,
        active,
        quarantined: projection
            .quarantined
            .into_iter()
            .map(|row| row.0)
            .collect(),
        ambiguous_namespaces: projection.ambiguous_namespaces,
        alias_set_digest: digest.to_owned(),
    })
}
