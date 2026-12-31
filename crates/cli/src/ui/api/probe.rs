use std::time::Instant;

use serde::Deserialize;
use serde_json::json;
use skill_issue_application::pull::{SearchRequest, search_skills};
use skill_issue_domain::activation::Tier;

use crate::{output::Failure, runtime::id};

#[cfg(test)]
#[path = "tests/probe.rs"]
mod tests;

use super::super::{
    Server,
    http::{Request, Response},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LookupInput {
    query: String,
    project_key: Option<String>,
    #[serde(default)]
    offline: bool,
    limit: Option<usize>,
}

pub(super) fn handle(server: &Server, request: &Request) -> Option<Result<Response, Failure>> {
    match request.path.as_str() {
        "/api/v1/auth/browser-handoff" => Some(browser_handoff(server, request)),
        "/api/v1/skills/lookup" => Some(lookup(server, request)),
        _ => None,
    }
}

fn browser_handoff(server: &Server, request: &Request) -> Result<Response, Failure> {
    if !server
        .credentials
        .authorizes_ipc(request.header("authorization"))
    {
        return Ok(Response::problem(
            403,
            "FORBIDDEN",
            "Browser handoff requires local IPC authorization",
        ));
    }
    let handoff = server.credentials.mint_handoff(&server.origin)?;
    Ok(Response::json(
        200,
        json!({"schema_version": "1", "url": handoff.url}),
    ))
}

fn lookup(server: &Server, request: &Request) -> Result<Response, Failure> {
    let input: LookupInput = request.json()?;
    if input.query.trim().is_empty() {
        return Err(Failure::usage("Lookup requires a nonblank query"));
    }
    let limit = input.limit.unwrap_or(10);
    if !(1..=25).contains(&limit) {
        return Err(Failure::usage("Lookup limit must be between 1 and 25"));
    }
    let fresh = server.runtime.refresh()?;
    let project_root = input
        .project_key
        .filter(|value| !value.trim().is_empty())
        .map(|value| crate::project::normalize_project_key(&value))
        .unwrap_or_else(|| fresh.project().to_owned());
    let started = Instant::now();
    let result = search_skills(
        &fresh.search(),
        &SearchRequest {
            query: input.query,
            limit,
            offline: input.offline,
            include_delivered: true,
            session: None,
            project_root,
            operation_id: format!("ui-lookup:{}", id(getrandom::fill)?),
            turn_seq: None,
        },
    )?;
    let latency_ms = started.elapsed().as_millis();
    let results: Vec<_> = result
        .results
        .iter()
        .map(|hit| {
            json!({
                "scope_root_id": hit.scope_root_id,
                "skill_id": hit.skill_id,
                "name": hit.name,
                "description": hit.description,
                "score_bps": hit.score_bps,
                "tier": tier_label(hit.tier),
                "content_fingerprint": hit.content_fingerprint,
            })
        })
        .collect();
    Ok(Response::json(
        200,
        json!({
            "schema_version": "1",
            "query": result.query,
            "count": results.len(),
            "results": results,
            "method": result.method,
            "ranker": result.ranker,
            "degraded_reason": result.degraded_reason,
            "latency_ms": latency_ms,
        }),
    ))
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::None => "none",
        Tier::Optional => "optional",
        Tier::Required => "required",
    }
}
