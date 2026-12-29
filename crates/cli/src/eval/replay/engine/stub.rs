use std::cell::RefCell;

use serde_json::Value;
use skill_issue_application::ports::{
    ChoiceGroupRequest, DoctorProbeRequest, NoulChunkRequest, ScoredCandidateItem,
    ScorerChunkResult, ScorerWireOutcome, SystemOneScorerPort,
};
use skill_issue_application::{
    ApplicationError,
    admin::parity::{Probability, Score, Thresholds},
};
use skill_issue_domain::{activation::quantize_json_decimal_bps, governor::CachedObservation};

#[derive(Default)]
pub(super) struct Trace {
    pub calls: Vec<String>,
    pub asked: Vec<String>,
    pub latency: f64,
    pub tokens: usize,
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

    fn send(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        group: u32,
        body: &str,
    ) -> ScorerWireOutcome {
        let response = self.responses().find(|row| valid_stage(row, kind));
        let Some(response) = response else {
            return parse_error();
        };
        let status = response["http_status"].as_u64().unwrap_or(200) as u16;
        let mut trace = self.trace.borrow_mut();
        trace.calls.push(format!("{kind}_{status}"));
        trace
            .asked
            .extend(candidates.iter().map(|item| item.skill_id.clone()));
        trace.latency += response["latency_ms"].as_f64().unwrap_or_default();
        trace.tokens += body.len().div_ceil(4);
        match (response["error_kind"].as_str(), status) {
            (Some("transport"), _) => ScorerWireOutcome::Timeout,
            (_, 400 | 404 | 405 | 415 | 422) => ScorerWireOutcome::Unsupported {
                status,
                detail: "fixture rejected primitive".into(),
            },
            (_, 408 | 500..=599) => ScorerWireOutcome::Http5xx {
                status,
                detail: "fixture HTTP failure".into(),
            },
            (_, 200) => numeric(response, kind, candidates, group),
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

fn numeric(
    response: &Value,
    kind: &str,
    candidates: &[ScoredCandidateItem],
    group: u32,
) -> ScorerWireOutcome {
    let Ok((scores, none)) = score_map(response, kind, group) else {
        return parse_error();
    };
    let observations = candidates
        .iter()
        .map(|candidate| {
            Ok(CachedObservation {
                handle: candidate.handle,
                group_id: group,
                none_bps: none.map(|_| 0),
                score_bps: number(&scores[&candidate.skill_id], none)?,
            })
        })
        .collect::<Result<Vec<_>, ApplicationError>>();
    match observations {
        Ok(observations) => ScorerWireOutcome::Scores(ScorerChunkResult { observations }),
        Err(_) => parse_error(),
    }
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

fn number(value: &Value, none: Option<Probability>) -> Result<u16, ApplicationError> {
    let raw = value.to_string();
    match none {
        Some(none) => {
            Score::choice(Probability::parse(&raw)?, none, Thresholds::default()).activation_bps()
        }
        None => Ok(quantize_json_decimal_bps(&raw)?),
    }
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
