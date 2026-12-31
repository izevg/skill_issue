use std::{collections::BTreeMap, env, fs};

use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    admin::parity::{Probability, Thresholds},
    ports::SystemOneEndpointConfig,
    scoring::load_scoped_config,
};
use skill_issue_domain::governor::InvocationConfig;

use crate::{
    args::{Parity, Primitive},
    output::Failure,
    runtime::{Local, current_project},
};

use super::super::fixtures::{array, strict_value};
use super::{emit, invalid};

#[cfg(test)]
mod tests;

pub(super) fn reject_unattested(args: &Parity, rows: &[Value]) -> Result<(), Failure> {
    let same_endpoint = validate_arguments(args)?;
    let local = Local::discover()?;
    let project = current_project()?;
    let cfg = load_scoped_config(&local.config, &project.to_string_lossy())?;
    let counts = plan(args, rows)?;
    budget(cfg.invocation, counts, same_endpoint)?;
    let report = json!({
        "schema_version":"1","verdict":"REJECT_UNSAFE","reason":"missing_authoritative_revision_attestation_channel",
        "planned_posts_per_endpoint":counts.0,"posts_sent":0,
    });
    emit(args.out.as_deref(), &report)?;
    Err(Failure::new(
        7,
        "SCORER_UNAVAILABLE",
        "Live parity requires an authenticated served-revision attestation channel",
    ))
}

fn validate_arguments(args: &Parity) -> Result<bool, Failure> {
    let a = endpoint(args.endpoint_a.as_deref())?;
    let b = endpoint(args.endpoint_b.as_deref())?;
    revision_map(args)?;
    thresholds(args.thresholds_a.as_deref())?;
    thresholds(args.thresholds_b.as_deref())?;
    Ok(a.canonical_identity() == b.canonical_identity())
}

fn parameters(raw: &str) -> Result<BTreeMap<&str, &str>, Failure> {
    let mut parameters = BTreeMap::new();
    for parameter in raw.split(',') {
        let (key, value) = parameter.split_once('=').ok_or_else(invalid)?;
        if value.trim().is_empty() || parameters.insert(key, value).is_some() {
            return Err(invalid());
        }
    }
    Ok(parameters)
}

fn endpoint(raw: Option<&str>) -> Result<SystemOneEndpointConfig, Failure> {
    let mut fields = parameters(raw.ok_or_else(invalid)?)?;
    fields.remove("name").ok_or_else(invalid)?;
    let url = fields.remove("url").ok_or_else(invalid)?;
    let pin = fields.remove("pin").ok_or_else(invalid)?;
    let key = fields
        .remove("key_env")
        .map(|name| {
            env::var(name).map_err(|_| {
                ApplicationError::ScorerConfigInvalid(
                    "Endpoint credential environment variable is missing".into(),
                )
            })
        })
        .transpose()?;
    if !fields.is_empty() {
        return Err(invalid());
    }
    Ok(SystemOneEndpointConfig::validate_new(
        url,
        pin,
        key.as_deref(),
    )?)
}

fn revision_map(args: &Parity) -> Result<(), Failure> {
    let path = args
        .revision_map
        .as_deref()
        .ok_or_else(|| Failure::usage("Live parity requires --revision-map"))?;
    let value = strict_value(&fs::read(path)?).map_err(|_| invalid())?;
    for (pin, revision) in super::wire::object(&value)? {
        for value in [pin.as_str(), revision.as_str().ok_or_else(invalid)?] {
            SystemOneEndpointConfig::validate_new("https://scorer.invalid", value, None)?;
        }
    }
    Ok(())
}

fn thresholds(raw: Option<&str>) -> Result<(), Failure> {
    let Some(raw) = raw else { return Ok(()) };
    let fields = parameters(raw)?;
    let parse = |key| {
        fields
            .get(key)
            .ok_or_else(invalid)
            .and_then(|value| Ok(Probability::parse(value)?))
    };
    if fields.len() != 3 {
        return Err(invalid());
    }
    Thresholds::new(
        parse("required")?,
        parse("optional")?,
        parse("none_max")?,
        [3, 3],
    )?;
    Ok(())
}

fn plan(args: &Parity, rows: &[Value]) -> Result<(u64, u64), Failure> {
    let mut per_endpoint = 5_u64;
    let mut max_case = 1;
    let mut matched_holdout = false;
    for row in rows.iter().filter(|row| row["split"] == "holdout") {
        let primitive = |mode| match mode {
            Primitive::Choice => "choice",
            Primitive::Noul => "noul",
        };
        if !args
            .modes
            .iter()
            .any(|&mode| row["mode"] == primitive(mode))
        {
            continue;
        }
        let count = array(row, "candidates")?.len() as u64;
        let posts = if row["mode"] == "noul" {
            count.div_ceil(64)
        } else {
            count.div_ceil(15)
        };
        max_case = max_case.max(posts);
        per_endpoint = per_endpoint.saturating_add(posts);
        matched_holdout = true;
    }
    if !matched_holdout {
        return Err(Failure::usage(
            "Live parity fixtures must contain matching holdout turns",
        ));
    }
    Ok((per_endpoint, max_case))
}

fn budget(
    config: InvocationConfig,
    (per_endpoint, case): (u64, u64),
    same: bool,
) -> Result<(), Failure> {
    let total = per_endpoint.saturating_mul(2);
    let minute = if same { total } else { per_endpoint };
    let caps = [
        (config.max_posts_per_session, total),
        (config.max_posts_per_minute, minute),
        (config.max_posts_per_turn, case),
    ];
    if caps
        .into_iter()
        .all(|(cap, needed)| cap.allows(needed.saturating_sub(1)))
    {
        return Ok(());
    }
    Err(ApplicationError::ScorerUnavailable {
        reason: "invocation_budget".into(),
        detail: "Effective cap does not cover the locked parity plan".into(),
    }
    .into())
}
