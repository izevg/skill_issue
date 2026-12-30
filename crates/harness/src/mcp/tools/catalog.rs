use serde::Deserialize;
use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, RootKind, ScopedSkillRoot},
    pull::{
        SearchHit, SearchRequest, SearchResponse, SkillStatusRequest, StatusDeps, get_skill_status,
        list_skills, search_skills,
    },
};
use skill_issue_domain::{activation::Tier, breaker::TripOrigin, session::DeliveryChannel};

use super::{Scope, Tool, invalid, nonblank};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchArgs {
    query: String,
    limit: Option<usize>,
    include_delivered: Option<bool>,
    session_token: Option<String>,
}

fn validate_search(input: &SearchArgs, legacy: bool) -> Result<usize, ApplicationError> {
    nonblank(&input.query)?;
    let limit = input.limit.unwrap_or(10);
    let legacy_forbidden =
        legacy && (input.include_delivered.is_some() || input.session_token.is_some());
    if !(1..=25).contains(&limit) || legacy_forbidden {
        return Err(invalid());
    }
    Ok(limit)
}

pub(super) fn search(
    scope: &Scope<'_>,
    tool: Tool,
    input: SearchArgs,
) -> Result<Value, ApplicationError> {
    let legacy = matches!(tool, Tool::LegacySearch);
    let limit = validate_search(&input, legacy)?;
    let resolved = scope.resolve_with_token(input.session_token.as_deref())?;
    let effective = Scope {
        server: scope.server,
        session: resolved.session.as_ref(),
    };
    let deps = &effective.server.deps.search;
    let result = search_skills(
        deps,
        &SearchRequest {
            query: input.query,
            limit,
            include_delivered: input.include_delivered.unwrap_or(true),
            offline: false,
            session: effective.session.cloned(),
            project_root: effective.project().into(),
            operation_id: format!("mcp:{}", (effective.server.context.next_invocation_id)()),
            turn_seq: None,
        },
    )?;
    let options = effective.server.options;
    let records = if legacy && !options.compat_extended_fields {
        Vec::new()
    } else {
        list_skills(deps.store, effective.project())?
    };
    let mut value = search_json(result, &records, legacy, &effective);
    if resolved.token_stale {
        value["session_token_stale"] = json!(true);
    }
    Ok(value)
}

fn search_json(
    result: SearchResponse,
    records: &[IndexedSkillRecord],
    legacy: bool,
    scope: &Scope<'_>,
) -> Value {
    let options = scope.server.options;
    let hits: Vec<_> = result
        .results
        .iter()
        .map(|hit| hit_json(hit, records, legacy, scope))
        .collect();
    let mut value = json!({ "query": result.query, "count": hits.len(), "results": hits });
    if !legacy || options.compat_extended_fields {
        value["schema_version"] = json!("1");
        value["method"] = json!(result.method);
        value["degraded_reason"] = json!(result.degraded_reason);
        value["session_binding"] = json!(scope.binding_label());
    }
    if !legacy || options.expose_ranker {
        value["ranker"] = json!(result.ranker);
    }
    value
}

fn hit_json(
    hit: &SearchHit,
    records: &[IndexedSkillRecord],
    legacy: bool,
    scope: &Scope<'_>,
) -> Value {
    let mut value =
        json!({"name": hit.name, "description": hit.description, "score_bps": hit.score_bps});
    value[if legacy { "skill_key" } else { "skill_id" }] = json!(hit.skill_id);
    if legacy && !scope.server.options.compat_extended_fields {
        return value;
    }
    value["scope_root_id"] = json!(hit.scope_root_id);
    value["tier"] = json!(tier(hit.tier));
    value["content_fingerprint"] = json!(hit.content_fingerprint);
    let hit_key = (&hit.scope_root_id, &hit.skill_id, &hit.content_fingerprint);
    if let Some(record) = records.iter().find(|record| {
        (
            &record.key.scope_root_id,
            &record.key.skill_id,
            &record.key.version_hash,
        ) == hit_key
    }) {
        value["version"] = json!(record.version);
        value["keywords"] = json!(record.keywords);
        value["token_estimate"] = json!(record.token_estimate);
        value["resource_count"] = json!(record.resource_count);
    }
    if let Some(state) = hit
        .delivery_state
        .as_ref()
        .filter(|_| scope.session.is_some())
    {
        value["delivery_state"] = json!(state);
    }
    value
}

fn tier(tier: Tier) -> &'static str {
    match tier {
        Tier::Required => "required",
        Tier::Optional => "optional",
        Tier::None => "none",
    }
}

pub(super) fn list(scope: &Scope<'_>) -> Result<Value, ApplicationError> {
    let skills: Vec<_> = list_skills(scope.server.deps.search.store, scope.project())?.into_iter()
        .map(|record| json!({"skill_id":record.key.skill_id,"skill_key":record.key.skill_id,"keywords":record.keywords}))
        .collect();
    Ok(json!({"count":skills.len(),"skills":skills}))
}

pub(super) fn status(scope: &Scope<'_>) -> Result<Value, ApplicationError> {
    let deps = &scope.server.deps.search;
    let result = get_skill_status(
        &StatusDeps {
            store: deps.store,
            config: deps.config,
            clock: deps.clock,
        },
        &SkillStatusRequest {
            project_root: scope.project().into(),
            session: scope.session.cloned(),
        },
    )?;
    let (config, endpoint) =
        skill_issue_application::scoring::validate_startup_config(deps.config)?;
    let context = scope.server.context;
    let roots: Vec<_> = context.scoped_roots.iter().map(root_json).collect();
    let origin = result.trip_origin.map(|origin| match origin {
        TripOrigin::Auth => "auth",
        TripOrigin::Transport => "transport",
    });
    let privacy = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())?;
    let mut value = json!({
        "schema_version":"1", "session_binding":scope.binding_label(),
        "library_root": context.library_root.root_path, "scoped_roots":roots,
        "store_healthy":result.store_healthy, "catalog_revision":result.catalog_revision,
        "indexed_skills":result.indexed_skills, "issue_count":result.issue_count,
        "scorer": {
            "configured":config.scorer_enabled,
            "endpoint_host":endpoint_host(endpoint.base_url()),
            "model_pin":endpoint.model_pin(),
            "circuit_breaker":result.breaker_state,
            "last_error_kind":origin, "retry_until_ms":result.retry_until_ms,
            "privacy_allowlist": {
                "current_request": privacy.allow_current_request,
                "catalog_metadata": privacy.allow_catalog_metadata,
                "project_instructions": privacy.allow_project_instructions,
                "dialogue_history": privacy.allow_dialogue_history,
                "changed_paths": privacy.allow_changed_paths,
                "read_signals": privacy.allow_read_signals,
                "doctor_probe": privacy.allow_doctor_probe,
                "auth": privacy.allow_auth
            }
        },
        "degraded_reasons":degraded(result.store_healthy, config.scorer_enabled, origin)
    });
    if let Some(session) = scope.session {
        let skills: Vec<_> = result.bindings.into_iter().map(|entry| {
            let mut value = json!({"scope_root_id":entry.scope_root_id,"skill_id":entry.skill_id,"delivery_state":entry.state});
            if let Some(channel) = entry.delivered_via { value["delivered_via"] = json!(channel_name(channel)); }
            value
        }).collect();
        value["session"] = json!({"context_generation":session.generation,"skills":skills});
    }
    Ok(value)
}

fn degraded(healthy: bool, enabled: bool, origin: Option<&str>) -> Vec<&str> {
    [
        (!healthy).then_some("store_unhealthy"),
        (!enabled).then_some("scorer_disabled"),
        origin,
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn channel_name(channel: DeliveryChannel) -> &'static str {
    match channel {
        DeliveryChannel::Mcp => "mcp",
        DeliveryChannel::Cli => "cli",
        DeliveryChannel::Native => "native",
    }
}

fn endpoint_host(url: &str) -> Option<&str> {
    url.split_once("://")
        .map(|(_, authority)| authority.split('/').next().unwrap_or(authority))
}

pub(super) fn root_kind(kind: RootKind) -> &'static str {
    match kind {
        RootKind::Global => "global",
        RootKind::Project => "project",
        RootKind::Extra => "extra",
    }
}

fn root_json(root: &ScopedSkillRoot) -> Value {
    json!({"scope_root_id":root.scope_root_id,"scope_kind":root_kind(root.scope_kind),"root_path":root.root_path})
}
