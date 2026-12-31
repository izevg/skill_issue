//! Authenticated governance and enriched status read endpoints (`/api/v1/governance`, `/api/v1/status`).

use serde_json::{Value, json};
use skill_issue_application::ports::{IndexedSkillRecord, StateStorePort};

use crate::{
    commands::{audit_report_json, index_status, skill_governance_fields},
    output::Failure,
    runtime::Runtime,
};

use super::Request;

#[cfg(test)]
#[path = "tests/governance.rs"]
mod tests;

pub(super) fn project_param(runtime: &Runtime, request: &Request) -> String {
    request
        .query
        .get("project_root")
        .or_else(|| request.query.get("project_key"))
        .map(|value| crate::project::normalize_project_key(value))
        .unwrap_or_else(|| runtime.project().to_owned())
}

pub(super) fn try_read(runtime: &Runtime, request: &Request) -> Option<Result<Value, Failure>> {
    match request.path.as_str() {
        "/api/v1/status" => Some(runtime.refresh().and_then(|r| read_status(&r, request))),
        "/api/v1/governance" => Some(runtime.refresh().and_then(|r| read_governance(&r, request))),
        _ => None,
    }
}

pub(super) fn read_governance(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let project = project_param(runtime, request);
    let report = runtime.audit(&project)?;
    Ok(audit_report_json(&report))
}

pub(super) fn read_status(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let project = project_param(runtime, request);
    let mut status = index_status(runtime)?;
    let winners = runtime.store.list_visible_winners(&project)?;
    let skills: Vec<Value> = winners.iter().map(status_skill_json).collect();
    status["project_root"] = json!(project);
    status["skills"] = json!(skills);
    Ok(status)
}

pub(super) fn attach_governance(mut item: Value, record: &IndexedSkillRecord) -> Value {
    if let (Some(dst), Some(src)) = (
        item.as_object_mut(),
        skill_governance_fields(record).as_object(),
    ) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    item
}

fn status_skill_json(record: &IndexedSkillRecord) -> Value {
    attach_governance(
        json!({
            "scope_root_id": record.key.scope_root_id,
            "path": record.rel_path,
            "skill_id": record.key.skill_id,
            "name": record.name,
            "description": record.description,
            "version": record.version,
            "keywords": record.keywords,
            "available": record.available && record.recommendable,
            "content_fingerprint": record.key.version_hash,
            "token_estimate": record.token_estimate,
            "resource_count": record.resource_count,
        }),
        record,
    )
}
