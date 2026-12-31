mod observations;
mod paired;

use serde_json::Value;
use skill_issue_application::{
    admin::parity::{Partition, Thresholds, classify},
    ports::{ScoredCandidateItem, ScorerWireOutcome},
    scoring::key_builder::{
        CHOICE_GROUP_SIZE, NOUL_CHUNK_SIZE, encode_choice_wire_body, encode_noul_wire_body,
    },
};
use skill_issue_domain::breaker::{
    BreakerMode, BreakerParams, BreakerState, FailureClass, claim_probe, record_failure,
    record_success,
};

use super::super::{data::Engine, stub::Trace};
use super::{Failure, field};

pub(super) use observations::{ranked_metrics, record_partition, thresholds};
pub(in crate::eval::replay::engine) use paired::observe_pair;

pub(super) struct WireTurn<'a> {
    pub engine: &'a Engine<'a>,
    pub model: &'a str,
    pub state: &'a str,
    pub candidates: &'a [ScoredCandidateItem],
}

impl WireTurn<'_> {
    pub fn score(
        &self,
        event: &Value,
        breaker: &mut TransportBreaker,
    ) -> Result<Option<&'static str>, Failure> {
        let now = event["timestamp_ms"]
            .as_i64()
            .ok_or_else(|| Failure::usage("Invalid replay clock"))?;
        let Some(owner) = breaker.admit(now) else {
            return Ok(Some("breaker_open"));
        };
        let reason =
            if let Some(groups) = event["payload"]["input_request_body"]["questions"].as_object() {
                self.native_choice(groups)?
            } else {
                self.noul()?
            };
        breaker.complete(reason, owner, now)?;
        Ok(reason)
    }

    fn noul(&self) -> Result<Option<&'static str>, Failure> {
        for chunk in self.candidates.chunks(NOUL_CHUNK_SIZE) {
            let body = encode_noul_wire_body(self.model, self.state, chunk);
            match self.engine.send_wire("noul", chunk, 0, &body) {
                ScorerWireOutcome::Scores(_) => {}
                ScorerWireOutcome::Unsupported { .. } => return self.choice_fallback(),
                failure => return wire_failure(failure),
            }
        }
        Ok(None)
    }

    fn choice_fallback(&self) -> Result<Option<&'static str>, Failure> {
        for (group, chunk) in self.candidates.chunks(CHOICE_GROUP_SIZE).enumerate() {
            let body = encode_choice_wire_body(self.model, self.state, chunk);
            let reply = self.engine.send_wire("choice", chunk, group as u32, &body);
            if let Some(reason) = wire_failure(reply)? {
                return Ok(Some(reason));
            }
        }
        Ok(None)
    }

    fn native_choice(
        &self,
        groups: &serde_json::Map<String, Value>,
    ) -> Result<Option<&'static str>, Failure> {
        for (index, (group, question)) in groups.iter().enumerate() {
            let options = question["options"].as_array().ok_or_else(invalid_choice)?;
            let mut chunk = Vec::new();
            for option in options {
                let id = field(option, "key")?;
                if id != "__none__" {
                    chunk.push(
                        self.candidates
                            .iter()
                            .find(|item| item.skill_id == id)
                            .ok_or_else(invalid_choice)?
                            .clone(),
                    );
                }
            }
            let body = serde_json::json!({"model":self.model, "state":self.state,"questions":{group:question}});
            if let Some(reason) = wire_failure(self.engine.send_wire(
                "choice",
                &chunk,
                index as u32,
                &body.to_string(),
            ))? {
                return Ok(Some(reason));
            }
        }
        Ok(None)
    }
}

fn invalid_choice() -> Failure {
    Failure::usage("Replay Choice request options do not match the indexed catalog")
}

fn wire_failure(outcome: ScorerWireOutcome) -> Result<Option<&'static str>, Failure> {
    Ok(match outcome {
        ScorerWireOutcome::Scores(_) => None,
        ScorerWireOutcome::Skipped(reason) => return super::super::live::skip_reason(reason),
        ScorerWireOutcome::TransportPolicyDenied(_) => Some("transport_policy_denied"),
        ScorerWireOutcome::Http429 { .. } => Some("rate_limited"),
        ScorerWireOutcome::Timeout | ScorerWireOutcome::Transport(_) => Some("transport"),
        _ => Some("bad_response"),
    })
}

pub(super) fn partition(trace: &Trace, relative: bool, thresholds: Thresholds) -> Partition {
    let scores = trace
        .scores
        .iter()
        .map(|(id, reply)| (id.clone(), reply.score(relative, thresholds)))
        .collect();
    classify(&scores, thresholds)
}

pub(super) struct TransportBreaker {
    state: BreakerState,
    params: BreakerParams,
}

impl TransportBreaker {
    pub fn new(params: BreakerParams) -> Self {
        Self {
            state: BreakerState::closed(),
            params,
        }
    }

    pub fn is_open(&self) -> bool {
        !matches!(self.state.mode, BreakerMode::Closed)
    }

    fn admit(&mut self, now: i64) -> Option<Option<&'static str>> {
        if !self.is_open() {
            return Some(None);
        }
        let owner = "replay-transport-probe";
        self.state = claim_probe(&self.state, self.params, owner, now)?;
        Some(Some(owner))
    }

    fn complete(
        &mut self,
        reason: Option<&str>,
        owner: Option<&str>,
        now: i64,
    ) -> Result<(), Failure> {
        let epoch = self.state.epoch;
        let next = if reason == Some("transport") {
            record_failure(
                &self.state,
                self.params,
                FailureClass::Transport,
                owner,
                epoch,
                now,
            )
        } else {
            record_success(&self.state, owner, epoch, now)
        };
        self.state = next.ok_or_else(|| {
            Failure::unavailable("Replay breaker completion lost its admission fence")
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{TestResult, require};

    #[test]
    fn a_429_response_reports_rate_limiting() -> TestResult {
        // Arrange
        let response = ScorerWireOutcome::Http429 {
            retry_after_raw: Some("3".into()),
        };

        // Act
        let reason = require(wire_failure(response))?;

        // Assert
        assert_eq!(reason, Some("rate_limited"));
        Ok(())
    }
}
