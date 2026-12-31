use std::{cell::RefCell, collections::BTreeMap};

use serde_json::{Value, json};
use skill_issue_application::ports::{
    ChoiceGroupRequest, DoctorProbeRequest, NoulChunkRequest, ScoredCandidateItem,
    ScorerChunkResult, ScorerWireOutcome, SystemOneScorerPort,
};
use skill_issue_application::{
    ApplicationError,
    admin::parity::{Probability, Score, Thresholds},
};
use skill_issue_domain::governor::CachedObservation;

#[derive(Default)]
pub(super) struct Trace {
    pub calls: Vec<String>,
    pub chunks: Vec<Vec<String>>,
    pub request_bodies: Vec<String>,
    pub scores: BTreeMap<String, ReplyScore>,
    pub latency: f64,
    pub tokens: usize,
}

impl Trace {
    pub fn report(&self, result: &mut Value) {
        result["scorer_calls_delta"] = json!(self.calls.len());
        result["call_sequence"] = json!(self.calls);
        result["asked_keys"] = json!(self.chunks.iter().flatten().collect::<Vec<_>>());
        result["scorer_request_chunks_exact"] = json!(self.chunks);
        result["scorer_request_bodies"] = json!(self.request_bodies);
        result["latency_ms"] = json!(self.latency);
        result["scorer_tokens"] = json!(self.tokens);
    }
}

#[derive(Clone, Copy)]
pub(super) struct ReplyScore {
    pub raw: Probability,
    pub none: Option<Probability>,
}

impl ReplyScore {
    pub fn score(self, relative: bool, thresholds: Thresholds) -> Score {
        match self.none.filter(|_| relative) {
            Some(none) => Score::choice(self.raw, none, thresholds),
            None => Score::noul(self.raw),
        }
    }
}

pub(super) struct Stub<'a> {
    requests: &'a [Value],
    active: RefCell<String>,
    trace: RefCell<Trace>,
}

impl<'a> Stub<'a> {
    pub fn new(requests: &'a [Value]) -> Self {
        Self {
            requests,
            active: RefCell::new(String::new()),
            trace: RefCell::new(Trace::default()),
        }
    }

    pub fn begin(&self, turn: &str) {
        self.active.replace(turn.to_owned());
        self.trace.replace(Trace::default());
    }

    pub fn trace(&self) -> Trace {
        self.trace.take()
    }

    pub fn responses(&self) -> impl Iterator<Item = &'a Value> + '_ {
        self.requests
            .iter()
            .filter(|row| row["turn_id"] == self.active.borrow().as_str())
    }

    pub fn send(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        group: u32,
        body: &str,
    ) -> ScorerWireOutcome {
        let response = self.responses().find(|row| valid_stage(row, kind));
        self.reply(response, kind, candidates, group, body)
    }

    pub fn reply(
        &self,
        response: Option<&Value>,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        group: u32,
        body: &str,
    ) -> ScorerWireOutcome {
        let mut trace = self.trace.borrow_mut();
        trace.chunks.push(
            candidates
                .iter()
                .map(|item| item.skill_id.clone())
                .collect(),
        );
        trace.request_bodies.push(body.into());
        trace.tokens += body.len().div_ceil(4);
        let Some(response) = response else {
            trace.calls.push(format!("{kind}_missing"));
            return parse_error();
        };
        let status = response["http_status"].as_u64().unwrap_or(200) as u16;
        trace.latency += response["latency_ms"].as_f64().unwrap_or_default();
        if response["error_kind"] == "transport" {
            trace.calls.push(format!("{kind}_transport"));
            return ScorerWireOutcome::Timeout;
        }
        trace.calls.push(format!("{kind}_{status}"));
        match status {
            400 | 404 | 405 | 415 | 422 => ScorerWireOutcome::Unsupported {
                status,
                detail: "fixture rejected primitive".into(),
            },
            408 | 500..=599 => ScorerWireOutcome::Http5xx {
                status,
                detail: "fixture HTTP failure".into(),
            },
            200 => match numeric(response, kind, candidates, group) {
                Ok((observations, scores)) => {
                    trace.scores.extend(scores);
                    ScorerWireOutcome::Scores(ScorerChunkResult { observations })
                }
                Err(_) => parse_error(),
            },
            _ => parse_error(),
        }
    }
}

fn valid_stage(row: &Value, kind: &str) -> bool {
    if let Some(stage) = row["call_stage"].as_str() {
        return stage.starts_with(kind);
    }
    if kind == "choice" {
        row.get("choice").is_some() || row.get("choice_groups").is_some()
    } else {
        row.get("choice").is_none() && row.get("choice_groups").is_none()
    }
}

type NumericReply = (Vec<CachedObservation>, BTreeMap<String, ReplyScore>);

fn numeric(
    response: &Value,
    kind: &str,
    candidates: &[ScoredCandidateItem],
    group: u32,
) -> Result<NumericReply, ApplicationError> {
    let (scores, none) = score_map(response, kind, group)?;
    let mut observations = Vec::with_capacity(candidates.len());
    let mut projected = BTreeMap::new();
    for candidate in candidates {
        let value = &scores[&candidate.skill_id];
        let raw = Probability::parse(&value.to_string())?;
        let reply = ReplyScore { raw, none };
        observations.push(CachedObservation {
            handle: candidate.handle,
            group_id: group,
            none_bps: none.map(|_| 0),
            score_bps: reply.score(true, Thresholds::default()).activation_bps()?,
        });
        projected.insert(candidate.skill_id.clone(), reply);
    }
    Ok((observations, projected))
}

fn score_map<'a>(
    response: &'a Value,
    kind: &str,
    group: u32,
) -> Result<(&'a Value, Option<Probability>), ApplicationError> {
    if kind == "noul" {
        return Ok((
            response
                .get("noul")
                .unwrap_or(&response["endpoint_a"]["noul"]),
            None,
        ));
    }
    if let Some(choices) = response.get("choice") {
        return Ok((
            choices,
            Some(Probability::parse(&choices["__none__"].to_string())?),
        ));
    }
    let group = &response["choice_groups"][group as usize];
    Ok((
        &group["scores"],
        Some(Probability::parse(&group["p_none"].to_string())?),
    ))
}

fn parse_error() -> ScorerWireOutcome {
    ScorerWireOutcome::ParseError(
        "No matching replay fixture score for the requested candidate".into(),
    )
}

impl SystemOneScorerPort for Stub<'_> {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.send("noul", &req.candidates, 0, &req.wire_body)
    }
    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.send("choice", &req.candidates, req.group_id, &req.wire_body)
    }
    fn probe_endpoint(&self, _: &DoctorProbeRequest) -> ScorerWireOutcome {
        parse_error()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{TestResult, candidate};

    #[test]
    fn fixture_replies_accumulate_latency_and_rounded_token_cost_per_post() {
        // Arrange
        let stub = Stub::new(&[]);
        let first = json!({"latency_ms": 1.5});
        let second = json!({"latency_ms": 2.75});

        // Act
        let outcomes = [
            stub.reply(Some(&first), "noul", &[], 0, "abcde"),
            stub.reply(Some(&second), "noul", &[], 0, "123456789"),
        ];
        let trace = stub.trace();

        // Assert
        assert_eq!(
            outcomes,
            [
                ScorerWireOutcome::Scores(ScorerChunkResult {
                    observations: vec![]
                }),
                ScorerWireOutcome::Scores(ScorerChunkResult {
                    observations: vec![]
                }),
            ]
        );
        assert_eq!(trace.latency, 4.25);
        assert_eq!(trace.tokens, 5);
    }

    #[test]
    fn unlabelled_noul_replies_skip_all_choice_response_shapes() -> TestResult {
        // Arrange
        let rows = [
            json!({"turn_id":"t","choice":{"__none__":0.1,"review":0.4}}),
            json!({"turn_id":"t","choice_groups":[{"p_none":0.1,"scores":{"review":0.5}}]}),
            json!({"turn_id":"t","noul":{"review":0.8}}),
        ];
        let stub = Stub::new(&rows);
        stub.begin("t");

        // Act
        let result = stub.send("noul", &[candidate(2, "review")], 0, "{}");
        let trace = stub.trace();
        let score = trace.scores.get("review").ok_or("Missing scored skill")?;

        // Assert
        assert_eq!(
            result,
            ScorerWireOutcome::Scores(ScorerChunkResult {
                observations: vec![CachedObservation {
                    handle: 2,
                    group_id: 0,
                    none_bps: None,
                    score_bps: 8000,
                }],
            })
        );
        assert_eq!(score.raw, Probability::from_bps(8000));
        Ok(())
    }
}
