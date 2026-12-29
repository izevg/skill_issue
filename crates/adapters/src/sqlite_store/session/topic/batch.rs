use serde::{Deserialize, Serialize};
use skill_issue_domain::governor::{AbstractCacheKey, ChoiceGroup, OrderedCandidateKey};

#[derive(Clone, Serialize, Deserialize)]
#[serde(remote = "OrderedCandidateKey")]
struct CandidateData {
    handle: u32,
    scope_root_id: String,
    skill_id: String,
    fingerprint: String,
    approved_prompt: String,
}

#[derive(Serialize, Deserialize)]
struct Candidate(#[serde(with = "CandidateData")] OrderedCandidateKey);

#[derive(Clone, Serialize, Deserialize)]
#[serde(remote = "ChoiceGroup")]
struct GroupData {
    id: u32,
    handles: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
struct Group(#[serde(with = "GroupData")] ChoiceGroup);

#[derive(Serialize, Deserialize)]
pub(super) struct Batch {
    schema_version: u32,
    endpoint_key: String,
    model_pin: String,
    policy_revision: u32,
    scope_digest: String,
    catalog_fingerprint: String,
    mode: String,
    template_revision: u32,
    rendered_state: String,
    ordered_candidates: Vec<Candidate>,
    authorized_request_bodies: Vec<String>,
    choice_groups: Vec<Group>,
}

impl From<&AbstractCacheKey> for Batch {
    fn from(key: &AbstractCacheKey) -> Self {
        Self {
            schema_version: key.schema_version,
            endpoint_key: key.endpoint_key.clone(),
            model_pin: key.model_pin.clone(),
            policy_revision: key.policy_revision,
            scope_digest: key.scope_digest.clone(),
            catalog_fingerprint: key.catalog_fingerprint.clone(),
            mode: key.mode.clone(),
            template_revision: key.template_revision,
            rendered_state: key.rendered_state.clone(),
            ordered_candidates: key
                .ordered_candidates
                .iter()
                .cloned()
                .map(Candidate)
                .collect(),
            authorized_request_bodies: key.authorized_request_bodies.clone(),
            choice_groups: key.choice_groups.iter().cloned().map(Group).collect(),
        }
    }
}

impl From<Batch> for AbstractCacheKey {
    fn from(key: Batch) -> Self {
        Self {
            schema_version: key.schema_version,
            endpoint_key: key.endpoint_key,
            model_pin: key.model_pin,
            policy_revision: key.policy_revision,
            scope_digest: key.scope_digest,
            catalog_fingerprint: key.catalog_fingerprint,
            mode: key.mode,
            template_revision: key.template_revision,
            rendered_state: key.rendered_state,
            ordered_candidates: key
                .ordered_candidates
                .into_iter()
                .map(|row| row.0)
                .collect(),
            authorized_request_bodies: key.authorized_request_bodies,
            choice_groups: key.choice_groups.into_iter().map(|row| row.0).collect(),
        }
    }
}
