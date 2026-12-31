use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::ports::{IndexedSkillRecord, RootKind, StateStorePort};

use crate::{commands::issue_json, output::Failure, runtime::Runtime};

use super::{Request, governance::attach_governance};

type Issues = BTreeMap<(String, String), Vec<Value>>;

#[cfg(test)]
#[path = "tests/catalog.rs"]
mod tests;

pub(super) fn read(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let project = request
        .query
        .get("project_key")
        .map(|value| crate::project::normalize_project_key(value))
        .unwrap_or_else(|| runtime.project().to_owned());
    let query = request
        .query
        .get("q")
        .filter(|query| !query.trim().is_empty())
        .map(String::as_str);
    let issues_only = request
        .query
        .get("issues_only")
        .map(|value| value.parse::<bool>())
        .transpose()
        .map_err(|_| Failure::usage("Invalid issues_only parameter"))?
        .unwrap_or_default();
    let issues = group_issues(runtime, &project)?;
    let skills = if issues_only {
        inspect_issues(runtime, &project, query, issues)?
    } else {
        active(runtime, &project, query, issues)?
    };
    Ok(json!({"skills":skills}))
}

fn group_issues(runtime: &Runtime, project: &str) -> Result<Issues, Failure> {
    let mut grouped = Issues::new();
    for issue in runtime.store.list_skill_issues(None)? {
        if visible_root(runtime, project, &issue.scope_root_id) {
            let diagnostic = issue_json(&issue);
            grouped
                .entry((issue.scope_root_id, issue.path))
                .or_default()
                .push(diagnostic);
        }
    }
    Ok(grouped)
}

fn visible_root(runtime: &Runtime, project: &str, id: &str) -> bool {
    runtime.roots.iter().any(|root| {
        root.scope_root_id == id
            && match root.scope_kind {
                RootKind::Global => true,
                RootKind::Extra => root.project_key.as_deref().is_none_or(|key| key == project),
                RootKind::Project => root.project_key.as_deref() == Some(project),
            }
    })
}

fn active(
    runtime: &Runtime,
    project: &str,
    query: Option<&str>,
    mut issues: Issues,
) -> Result<Vec<Value>, Failure> {
    let records = match query {
        Some(query) => {
            let revision = runtime.store.health_check()?.catalog_revision;
            let keys = runtime
                .store
                .query_lexical_candidates_at_revision(project, query, revision)?
                .into_iter()
                .map(|hit| hit.record.key)
                .collect::<Vec<_>>();
            runtime
                .store
                .hydrate_winners_at_revision(project, revision, &keys)?
        }
        None => runtime.store.list_eligible_skills(project)?,
    };
    Ok(records
        .iter()
        .map(|record| skill(record, &mut issues))
        .collect())
}

fn inspect_issues(
    runtime: &Runtime,
    project: &str,
    query: Option<&str>,
    mut issues: Issues,
) -> Result<Vec<Value>, Failure> {
    let records = runtime.store.list_catalog_records_with_issues(project)?;
    let mut skills: Vec<_> = records
        .iter()
        .filter_map(|record| take_issues(record, &mut issues).map(|rows| skill_json(record, rows)))
        .collect();
    skills.extend(issues.into_iter().map(|((root, path), diagnostics)| {
        let repairable = is_repairable(&diagnostics);
        json!({
            "scope_root_id":root, "path":path,
            "skill_id":diagnostics.first().and_then(|issue| issue.get("skill_id")),
            "name":null,"description":null,"version":null,"token_estimate":null,
            "keywords":[],"content_fingerprint":null,"resource_count":0,"available":false,
            "repairable":repairable,"validation_issues":diagnostics,
        })
    }));
    if let Some(query) = query {
        let query = query.to_lowercase();
        skills.retain(|record| {
            ["skill_id", "name", "description", "path"]
                .iter()
                .any(|key| {
                    record[key]
                        .as_str()
                        .is_some_and(|value| value.to_lowercase().contains(&query))
                })
        });
    }
    Ok(skills)
}

fn skill(record: &IndexedSkillRecord, issues: &mut Issues) -> Value {
    skill_json(record, take_issues(record, issues).unwrap_or_default())
}

fn take_issues(record: &IndexedSkillRecord, issues: &mut Issues) -> Option<Vec<Value>> {
    issues.remove(&(record.key.scope_root_id.clone(), record.rel_path.clone()))
}

fn skill_json(record: &IndexedSkillRecord, diagnostics: Vec<Value>) -> Value {
    let repairable = is_repairable(&diagnostics);
    attach_governance(
        json!({
            "scope_root_id":record.key.scope_root_id,"path":record.rel_path,
            "skill_id":record.key.skill_id,"name":record.name,"available":record.available && record.recommendable,
            "description":record.description,"version":record.version,"token_estimate":record.token_estimate,
            "keywords":record.keywords,"content_fingerprint":record.key.version_hash,"resource_count":record.resource_count,
            "repairable":repairable,"validation_issues":diagnostics,
        }),
        record,
    )
}

fn is_repairable(diagnostics: &[Value]) -> bool {
    diagnostics.iter().any(|issue| {
        matches!(
            issue.get("code").and_then(Value::as_str),
            Some("MISSING_NAME" | "MISSING_DESCRIPTION" | "INVALID_FRONTMATTER")
        )
    })
}
