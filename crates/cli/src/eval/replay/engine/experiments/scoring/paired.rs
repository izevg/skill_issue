use serde_json::{Value, json};
use skill_issue_application::ports::{ScoredCandidateItem, ScorerWireOutcome};

use super::super::super::{super::super::fixtures::hash, stub::Stub};
use super::{Failure, field};

pub(in crate::eval::replay::engine) fn observe_pair(
    stub: &Stub<'_>,
    turn: &str,
    scenario: &str,
    candidates: &[ScoredCandidateItem],
) -> Result<Value, Failure> {
    stub.begin(turn);
    let pair = stub.responses().next().ok_or_else(invalid)?;
    let a = invoke(stub, &pair["endpoint_a"], candidates)?;
    let b = invoke(stub, &pair["endpoint_b"], candidates)?;
    let verified = attests(
        &pair["endpoint_a"],
        scenario,
        "endpoint_a",
        "openrouter-upstream",
    ) && attests(
        &pair["endpoint_b"],
        scenario,
        "endpoint_b",
        "plumb-inference-runtime",
    );
    Ok(json!({
        "top1_agreement":a["winner"] == b["winner"],
        "served_revision_verified":verified,
        "input_content_sha256_match":a["content_sha256"] == b["content_sha256"],
        "endpoints":[a,b],
    }))
}

fn invoke(
    stub: &Stub<'_>,
    endpoint: &Value,
    candidates: &[ScoredCandidateItem],
) -> Result<Value, Failure> {
    let body = &endpoint["wire_request_body"];
    let questions = body["questions"].as_object().ok_or_else(invalid)?;
    let keys = questions
        .keys()
        .map(|id| {
            candidates
                .iter()
                .find(|item| &item.skill_id == id)
                .cloned()
                .ok_or_else(invalid)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let reply = stub.reply(Some(endpoint), "noul", &keys, 0, &body.to_string());
    if !matches!(reply, ScorerWireOutcome::Scores(_)) || body["model"] != field(endpoint, "pin")? {
        return Err(invalid());
    }
    let trace = stub.trace();
    let content = json!({"state":body["state"],"questions":body["questions"]});
    let winner = trace
        .scores
        .iter()
        .max_by(|(id, score), (other, value)| score.raw.cmp(&value.raw).then_with(|| other.cmp(id)))
        .map(|(id, _)| id)
        .ok_or_else(invalid)?;
    let mut report = json!({"content_sha256":hash(content.to_string()),"winner":winner});
    trace.report(&mut report);
    Ok(report)
}

fn attests(arm: &Value, scenario: &str, side: &str, issuer: &str) -> bool {
    let evidence = &arm["revision_attestation"];
    evidence["upstream_request_id"] == format!("{scenario}:{side}")
        && evidence["issuer"] == issuer
        && evidence["resolved_revision"] == arm["served_revision"]
        && arm["served_revision"] == arm["pin"]
}

fn invalid() -> Failure {
    Failure::usage("Replay parity request could not be scored by its endpoint stub")
}

#[cfg(test)]
mod tests;
