use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use skill_issue_application::{
    admin::parity::{Probability, Score, Thresholds},
    ports::SystemOneEndpointConfig,
};

use crate::output::Failure;

use super::super::fixtures::{array, field, verify};

pub(super) type Groups = BTreeMap<String, Vec<String>>;

pub(super) struct Wire {
    pub canonical: Value,
    pub ordered: Vec<String>,
    pub groups: Groups,
}

struct Questions {
    canonical: Map<String, Value>,
    order: Vec<String>,
    members: BTreeMap<String, String>,
    groups: Groups,
}

pub(super) fn wire(case: &Value, arm: &Value) -> Result<Wire, Failure> {
    let canonical = &arm["wire_request_body"];
    let pin = field(arm, "model_pin")?;
    SystemOneEndpointConfig::validate_new("https://scorer.invalid", pin, None)?;
    if canonical["model"] != pin || canonical["state"] != case["state"] {
        return Err(invalid());
    }
    let primitive = field(arm, "primitive")?;
    let questions = read_questions(case, &canonical["questions"], primitive)?;
    let model_free = validate_digests(case, arm, pin, &questions)?;
    Ok(Wire {
        canonical: model_free,
        ordered: questions.order,
        groups: questions.groups,
    })
}

fn validate_digests(
    case: &Value,
    arm: &Value,
    pin: &str,
    questions: &Questions,
) -> Result<Value, Failure> {
    let model_free = json!({"state":case["state"],"questions":questions.canonical});
    let full = json!({"model":pin,"state":case["state"],"questions":questions.canonical});
    verify(full.to_string(), &arm["wire_payload_sha256"])?;
    if let Some(digest) = case.get("input_content_sha256") {
        verify(model_free.to_string(), digest)?;
    }
    let candidates = semantic_candidates(case, questions)?;
    let semantic =
        json!({"state":case["state"],"instructions":case["instructions"],"candidates":candidates});
    verify(semantic.to_string(), &case["semantic_input_sha256"])?;
    Ok(model_free)
}

fn read_questions(case: &Value, value: &Value, primitive: &str) -> Result<Questions, Failure> {
    let mut result = Questions {
        canonical: Map::new(),
        order: Vec::new(),
        members: BTreeMap::new(),
        groups: BTreeMap::new(),
    };
    for (key, spec) in object(value)? {
        if spec["type"] != primitive || spec["instructions"] != case["instructions"] {
            return Err(invalid());
        }
        let canonical = match primitive {
            "noul" => {
                result.add(key, field(spec, "scope")?)?;
                json!({"type":"noul","instructions":spec["instructions"],"scope":spec["scope"]})
            }
            "choice" => read_options(&mut result, key, spec)?,
            _ => return Err(invalid()),
        };
        result.canonical.insert(key.clone(), canonical);
    }
    Ok(result)
}

impl Questions {
    fn add(&mut self, key: &str, description: &str) -> Result<(), Failure> {
        if key == "__none__"
            || self
                .members
                .insert(key.into(), description.into())
                .is_some()
        {
            return Err(invalid());
        }
        self.order.push(key.into());
        Ok(())
    }
}

fn read_options(result: &mut Questions, group: &str, spec: &Value) -> Result<Value, Failure> {
    let options = array(spec, "options")?;
    let (last, candidates) = options.split_last().ok_or_else(invalid)?;
    if last["key"] != "__none__" {
        return Err(invalid());
    }
    let mut keys = Vec::new();
    let mut canonical = Vec::new();
    for option in candidates {
        let key = field(option, "key")?;
        let text = field(option, "text")?;
        result.add(key, text)?;
        keys.push(key.into());
        canonical.push(json!({"key":key,"text":text}));
    }
    keys.push("__none__".into());
    canonical.push(json!({"key":"__none__","text":field(last, "text")?}));
    result.groups.insert(group.into(), keys);
    Ok(json!({"type":"choice","instructions":spec["instructions"],"options":canonical}))
}

fn semantic_candidates(case: &Value, questions: &Questions) -> Result<Vec<Value>, Failure> {
    let expected_order = strings(array(case, "option_order")?)?;
    if questions.order != expected_order {
        return Err(invalid());
    }
    let gold = strings(array(case, "gold_skill_ids")?)?;
    if !gold.iter().all(|id| questions.members.contains_key(id)) {
        return Err(invalid());
    }
    extract_candidates(array(case, "candidates")?, questions.members.clone())
}

fn extract_candidates(
    entries: &[Value],
    mut extracted: BTreeMap<String, String>,
) -> Result<Vec<Value>, Failure> {
    let mut candidates = Vec::new();
    for candidate in entries {
        let id = field(candidate, "skill_id")?;
        let description = extracted.remove(id).ok_or_else(invalid)?;
        if candidate["description"] != description {
            return Err(invalid());
        }
        candidates.push(json!({"skill_id":id,"description":description}));
    }
    if !extracted.is_empty() {
        return Err(invalid());
    }
    Ok(candidates)
}

pub(super) fn object(value: &Value) -> Result<&Map<String, Value>, Failure> {
    value.as_object().ok_or_else(invalid)
}

pub(super) fn strings(values: &[Value]) -> Result<Vec<String>, Failure> {
    values
        .iter()
        .map(|value| value.as_str().map(str::to_owned).ok_or_else(invalid))
        .collect()
}

pub(super) fn probability(value: &Value) -> Result<Probability, Failure> {
    if !value.is_number() {
        return Err(invalid());
    }
    Ok(Probability::parse(&value.to_string())?)
}

#[derive(Default)]
pub(super) struct ArmScores {
    pub values: BTreeMap<String, Score>,
    pub invalid: Vec<String>,
    pub missing: Vec<String>,
    pub null_score: bool,
}

pub(super) fn scores(
    arm: &Value,
    wire: &Wire,
    thresholds: Thresholds,
) -> Result<ArmScores, Failure> {
    let result = if wire.groups.is_empty() {
        noul(arm, wire)?
    } else {
        choice(arm, wire, thresholds)?
    };
    if !result.invalid.is_empty() && arm["expect_invalid"] != true {
        return Err(invalid());
    }
    Ok(result)
}

fn noul(arm: &Value, wire: &Wire) -> Result<ArmScores, Failure> {
    let mut result = ArmScores::default();
    let values = object(&arm["scores"])?;
    membership(values, &wire.ordered)?;
    for id in &wire.ordered {
        match values.get(id) {
            None => result.missing.push(id.clone()),
            Some(value) if value.is_null() => result.null_score = true,
            Some(value) => {
                result
                    .values
                    .insert(id.clone(), Score::noul(probability(value)?));
            }
        }
    }
    if result.values.len() != wire.ordered.len() {
        result.values.clear();
        result.invalid.push("noul".into());
    }
    Ok(result)
}

fn choice(arm: &Value, wire: &Wire, thresholds: Thresholds) -> Result<ArmScores, Failure> {
    let mut result = ArmScores::default();
    let mut seen = BTreeSet::new();
    for group in array(arm, "groups")? {
        let id = field(group, "group_id")?;
        let options = wire.groups.get(id).ok_or_else(invalid)?;
        if !seen.insert(id) || strings(array(group, "options")?)? != *options {
            return Err(invalid());
        }
        choice_group(group, options, &mut result, thresholds)?;
    }
    result.invalid.extend(
        wire.groups
            .keys()
            .filter(|id| !seen.contains(id.as_str()))
            .cloned(),
    );
    result.invalid.sort_unstable();
    Ok(result)
}

fn choice_group(
    group: &Value,
    options: &[String],
    result: &mut ArmScores,
    thresholds: Thresholds,
) -> Result<(), Failure> {
    let id = field(group, "group_id")?;
    let (_, candidates) = options.split_last().ok_or_else(invalid)?;
    let values = object(&group["scores"])?;
    membership(values, candidates)?;
    let scores = candidates
        .iter()
        .map(|key| probability(&group["scores"][key]))
        .collect::<Result<Vec<_>, _>>();
    let (Ok(scores), Ok(none)) = (scores, probability(&group["p_none"])) else {
        result.invalid.push(id.into());
        return Ok(());
    };
    if !Probability::simplex(scores.iter().copied().chain([none])) {
        return Err(invalid());
    }
    result.values.extend(
        candidates.iter().cloned().zip(
            scores
                .into_iter()
                .map(|score| Score::choice(score, none, thresholds)),
        ),
    );
    Ok(())
}

fn membership(scores: &Map<String, Value>, candidates: &[String]) -> Result<(), Failure> {
    if scores.keys().any(|id| !candidates.contains(id)) {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn attestation(
    case: &Value,
    arm: &Value,
    id: &str,
    suffix: &str,
) -> Result<Option<&'static str>, Failure> {
    let expected = field(arm, "model_pin")?;
    let allowed = case["alias_revision_map"][expected]
        .as_str()
        .unwrap_or(expected);
    let Some(revision) = arm["served_revision"].as_str() else {
        return Ok(Some("missing_served_revision"));
    };
    let evidence = &arm["revision_attestation"];
    if evidence.is_null() {
        return Ok(Some("missing_revision_attestation"));
    }
    let expected_issuer = match field(arm, "logical_name")? {
        "openrouter-proxy" => "openrouter-upstream",
        "colab-plumb" => "plumb-inference-runtime",
        _ => return Err(invalid()),
    };
    if evidence["issuer"] != expected_issuer
        || evidence["upstream_request_id"] != format!("{id}:{suffix}")
    {
        return Err(invalid());
    }
    Ok(
        (evidence["resolved_revision"] != revision || revision != allowed)
            .then_some("served_revision_mismatch"),
    )
}

pub(super) fn invalid() -> Failure {
    Failure::usage("Parity fixture request, response, or assertion is inconsistent")
}
