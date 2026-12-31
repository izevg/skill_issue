use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::{
    admin::parity::Score,
    ports::{ConfigPort, IndexedSkillRecord, StateStorePort},
    scoring::key_builder::{pack_approved_state, redact_and_build_candidates},
};
use skill_issue_domain::activation::{
    Candidate, ScoreProvenance, Tier, evaluate_push, render_full_frame,
};

use super::super::stub::Trace;
use super::{
    Engine, Failure, field, policy, project,
    retrieval::Selection,
    scoring::{self, TransportBreaker, WireTurn},
};

pub(in crate::eval::replay::engine) struct Evaluation<'a> {
    pub event: &'a Value,
    pub catalog: &'a [IndexedSkillRecord],
    pub selection: Selection,
    pub instructions: Option<&'a str>,
}

pub(in crate::eval::replay::engine) fn read_only(
    engine: &Engine<'_>,
    event: &Value,
    catalog: &[IndexedSkillRecord],
    production: bool,
) -> Result<Value, Failure> {
    let instructions = engine.project_instructions(event)?;
    let config = engine.config.load_global_config()?;
    let mut breaker = TransportBreaker::new(config.breaker);
    let input = Evaluation {
        event,
        catalog,
        selection: Selection::full(catalog),
        instructions: instructions.as_deref(),
    };
    execute(engine, input, production, production, &mut breaker)
}

pub(in crate::eval::replay::engine) fn evaluate(
    engine: &Engine<'_>,
    input: Evaluation<'_>,
    relative: bool,
    breaker: &mut TransportBreaker,
) -> Result<Value, Failure> {
    execute(engine, input, relative, false, breaker)
}

fn execute(
    engine: &Engine<'_>,
    input: Evaluation<'_>,
    relative: bool,
    push_policy: bool,
    breaker: &mut TransportBreaker,
) -> Result<Value, Failure> {
    let options = engine.config.load_global_config()?;
    let ScoredTurn {
        trace,
        context,
        degraded,
    } = score_request(engine, &input, options.state_max_chars, breaker)?;
    let Evaluation {
        event,
        catalog,
        selection,
        ..
    } = input;
    let thresholds = scoring::thresholds(options.policy)?;
    let partition = scoring::partition(&trace, relative, thresholds);
    let mut observed = selection.evidence;
    scoring::record_partition(&partition, &mut observed);
    trace.report(&mut observed);
    observed["highest_scoring_skill"] = json!(partition.top3.first());
    observed["keyed_partition"] = json!(partition.classes);
    observed["context_text"] = json!(context);
    observed["breaker_open"] = json!(breaker.is_open());
    observed["degraded_reason"] = json!(degraded);
    if degraded.is_some() {
        observed["verdict_status"] = json!("ERROR");
    }
    observed["false_activation_rate"] = json!(f64::from(!partition.top3.is_empty()));
    observed["full_catalog_passed_no_shortlist"] = json!(
        trace
            .chunks
            .iter()
            .flatten()
            .eq(catalog.iter().map(|record| &record.key.skill_id))
    );
    if let Some(gold) = event["payload"]["gold_skill_ids"]
        .as_array()
        .filter(|ids| !ids.is_empty())
    {
        let order = observed
            .get("lexical_query_tokens")
            .map(|_| selection.keys.as_slice());
        scoring::ranked_metrics(&trace, order, gold, &mut observed);
    }
    let frame = if push_policy {
        production_frame(catalog, &trace, thresholds, options.policy, &mut observed)?
    } else {
        render_full_frame(
            &frame_records(catalog, &partition.required),
            &frame_records(catalog, &partition.optional),
        )
    };
    merge(&mut observed, policy::render(event, &frame)?);
    Ok(observed)
}

struct ScoredTurn {
    trace: Trace,
    context: String,
    degraded: Option<&'static str>,
}

fn score_request(
    engine: &Engine<'_>,
    input: &Evaluation<'_>,
    state_max_chars: usize,
    breaker: &mut TransportBreaker,
) -> Result<ScoredTurn, Failure> {
    let endpoint = engine.config.load_endpoint_config()?;
    let privacy = engine
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())?;
    let prompt = field(input.event, "prompt")?;
    let state = pack_approved_state(
        prompt,
        input.instructions,
        &[],
        0,
        &privacy,
        state_max_chars,
    )
    .map_err(|error| Failure::usage(&format!("Replay context could not be packed: {error:?}")))?;
    let selected = ordered_candidates(input.catalog, &input.selection.keys, &privacy)?;
    engine.begin_turn(field(input.event, "turn_id")?);
    let reason = WireTurn {
        engine,
        model: endpoint.model_pin(),
        state: &state,
        candidates: &selected,
    }
    .score(input.event, breaker)?;
    Ok(ScoredTurn {
        trace: engine.take_trace(),
        context: state.to_string(),
        degraded: reason,
    })
}

fn ordered_candidates(
    catalog: &[IndexedSkillRecord],
    keys: &[String],
    privacy: &skill_issue_application::ports::EndpointPrivacyPolicy,
) -> Result<Vec<skill_issue_application::ports::ScoredCandidateItem>, Failure> {
    let mut by_id: BTreeMap<_, _> = redact_and_build_candidates(catalog, privacy)?
        .into_iter()
        .map(|item| (item.skill_id.clone(), item))
        .collect();
    Ok(keys.iter().filter_map(|id| by_id.remove(id)).collect())
}

fn production_frame(
    catalog: &[IndexedSkillRecord],
    trace: &Trace,
    thresholds: skill_issue_application::admin::parity::Thresholds,
    params: skill_issue_domain::activation::PolicyParams,
    observed: &mut Value,
) -> Result<String, Failure> {
    let candidates = catalog
        .iter()
        .filter_map(|record| {
            trace
                .scores
                .get(&record.key.skill_id)
                .map(|score| (record, score))
        })
        .map(|(record, score)| {
            let mut candidate = frame_candidate(record);
            candidate.raw_bps = Score::noul(score.raw).activation_bps()?;
            candidate.ema_bps = score.score(true, thresholds).activation_bps()?;
            candidate.score_prov = Some(match score.none {
                Some(none) => ScoreProvenance::Choice {
                    none_bps: Score::noul(none).activation_bps()?,
                },
                None => ScoreProvenance::Noul,
            });
            Ok(candidate)
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    let result = evaluate_push(params, true, &candidates);
    observed["required"] = json!(
        result
            .required
            .iter()
            .map(|skill| &skill.skill_id)
            .collect::<Vec<_>>()
    );
    observed["optional"] = json!(
        result
            .optional
            .iter()
            .map(|skill| &skill.skill_id)
            .collect::<Vec<_>>()
    );
    observed["recommended"] = json!(
        result
            .required
            .iter()
            .chain(&result.optional)
            .map(|skill| &skill.skill_id)
            .collect::<Vec<_>>()
    );
    Ok(result.frame)
}

pub(super) fn paired(engine: &Engine<'_>, row: &Value, event: &Value) -> Result<Value, Failure> {
    let root = project(&engine.base, event)?;
    let catalog = engine.store.list_eligible_skills(&root.to_string_lossy())?;
    let candidates = redact_and_build_candidates(&catalog, &Default::default())?;
    scoring::observe_pair(
        &engine.stub,
        field(event, "turn_id")?,
        field(row, "scenario_id")?,
        &candidates,
    )
}

pub(super) fn frame_records(catalog: &[IndexedSkillRecord], ids: &[String]) -> Vec<Candidate> {
    ids.iter()
        .filter_map(|id| catalog.iter().find(|record| record.key.skill_id == *id))
        .map(frame_candidate)
        .collect()
}

fn frame_candidate(record: &IndexedSkillRecord) -> Candidate {
    Candidate {
        scope_root_id: record.key.scope_root_id.clone(),
        skill_id: record.key.skill_id.clone(),
        rel_path: record.rel_path.clone(),
        scope_priority: record.scope_priority,
        name: record.name.clone(),
        ema_bps: 0,
        raw_bps: 0,
        score_prov: None,
        prev_tier: Tier::None,
        eligible_base: true,
        workflow_only: record.workflow_only,
        push_emission_eligible: true,
        pinned: record.pinned,
        muted: record.muted,
        requires: record.requires.clone(),
        conflicts_with: record.conflicts_with.clone(),
    }
}

fn merge(target: &mut Value, fields: Value) {
    if let (Some(target), Value::Object(fields)) = (target.as_object_mut(), fields) {
        target.extend(fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::{
        stub::ReplyScore,
        test_support::{TestResult, engine, fixture, require},
    };
    use skill_issue_application::admin::parity::Probability;

    #[test]
    fn read_only_production_frame_renders_the_skill_selected_by_policy() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let engine = engine(dir.path(), &row)?;
        let catalog = engine
            .store
            .list_eligible_skills(&engine.base.to_string_lossy())?;
        let policy = engine.config.load_global_config()?.policy;
        let thresholds = require(scoring::thresholds(policy))?;
        let trace = Trace {
            scores: BTreeMap::from([(
                "sql-migrate".into(),
                ReplyScore {
                    raw: Probability::from_bps(9900),
                    none: None,
                },
            )]),
            ..Trace::default()
        };
        let mut observed = json!({});

        // Act
        let frame = require(production_frame(
            &catalog,
            &trace,
            thresholds,
            policy,
            &mut observed,
        ))?;

        // Assert
        assert_eq!(observed["required"], json!(["sql-migrate"]));
        assert_eq!(
            frame,
            "Relevant skills:\n- Required: sql-migrate — sql-migrate\nLoad with load_skill(skill_id).\n"
        );
        Ok(())
    }

    #[test]
    fn a_selected_frame_key_resolves_its_indexed_skill_metadata() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let engine = engine(dir.path(), &row)?;
        let catalog = engine
            .store
            .list_eligible_skills(&engine.base.to_string_lossy())?;
        let keys = ["sql-migrate".into()];

        // Act
        let candidates = frame_records(&catalog, &keys);
        let names = candidates
            .iter()
            .map(|candidate| candidate.name.as_str())
            .collect::<Vec<_>>();

        // Assert
        assert_eq!(names, ["sql-migrate"]);
        Ok(())
    }
}
