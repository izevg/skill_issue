use serde_json::{Map, Value};
use skill_issue_application::ports::{
    ProbeMode, ScoredCandidateItem, ScorerChunkResult, ScorerWireOutcome,
};
use skill_issue_domain::{activation::quantize_json_decimal_bps, governor::CachedObservation};

fn quantize(value: Option<&Value>) -> Option<u16> {
    let number = value?.as_number()?;
    number.as_f64().filter(|value| value.is_finite())?;
    match quantize_json_decimal_bps(&number.to_string()) {
        Ok(basis_points) => Some(basis_points),
        Err(_) => {
            eprintln!("SystemOne returned an invalid numeric score");
            None
        }
    }
}

fn observations(
    answers: &Map<String, Value>,
    mode: ProbeMode,
    group_id: u32,
    candidates: &[ScoredCandidateItem],
) -> Result<Vec<CachedObservation>, ScorerWireOutcome> {
    let mut result = match mode {
        ProbeMode::Noul => collect(candidates, group_id, |key| {
            let answer = answers.get(key)?;
            (answer.get("type")?.as_str()? == "noul").then_some(())?;
            quantize(answer.get("noul"))
        }),
        ProbeMode::Choice => {
            let answer = answers
                .get("skills")
                .filter(|answer| answer.get("type").and_then(Value::as_str) == Some("choice"))
                .ok_or_else(|| parse_error("SystemOne choice answer is missing or malformed"))?;
            let choice = answer
                .get("probabilities")
                .and_then(Value::as_object)
                .or_else(|| answer.get("choice").and_then(Value::as_object))
                .ok_or_else(|| parse_error("SystemOne choice answer is missing or malformed"))?;
            let sentinel = quantize(choice.get("__none__")).ok_or_else(|| {
                eprintln!("choice_sentinel_invalid group_id={group_id}");
                parse_error("SystemOne choice sentinel is missing or invalid")
            })?;
            let mut rows = collect(candidates, group_id, |key| quantize(choice.get(key)));
            for row in &mut rows {
                row.none_bps = Some(sentinel);
            }
            rows
        }
    };
    result.shrink_to_fit();
    Ok(result)
}

fn collect(
    candidates: &[ScoredCandidateItem],
    group_id: u32,
    score: impl Fn(&str) -> Option<u16>,
) -> Vec<CachedObservation> {
    candidates
        .iter()
        .filter_map(|candidate| {
            let score_bps = score(&format!("s{}", candidate.handle))?;
            Some(CachedObservation {
                handle: candidate.handle,
                score_bps,
                group_id,
                none_bps: None,
            })
        })
        .collect()
}

fn parse_error(message: &str) -> ScorerWireOutcome {
    ScorerWireOutcome::ParseError(message.into())
}

pub(super) fn decode(
    body: Result<Vec<u8>, ScorerWireOutcome>,
    mode: ProbeMode,
    group_id: u32,
    candidates: &[ScoredCandidateItem],
) -> ScorerWireOutcome {
    let decoded = body.and_then(|bytes| {
        let payload = serde_json::from_slice::<Value>(&bytes)
            .map_err(|_| parse_error("SystemOne response is malformed JSON"))?;
        if payload.get("error").is_some_and(|value| !value.is_null()) {
            return Err(parse_error("SystemOne returned an upstream error"));
        }
        let answers = payload
            .get("answers")
            .and_then(Value::as_object)
            .ok_or_else(|| parse_error("SystemOne response is missing an answers object"))?;
        observations(answers, mode, group_id, candidates)
    });
    match decoded {
        Ok(observations) => ScorerWireOutcome::Scores(ScorerChunkResult { observations }),
        Err(wire) => wire,
    }
}
