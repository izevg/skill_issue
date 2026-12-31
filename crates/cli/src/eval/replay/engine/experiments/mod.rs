mod policy;
mod retrieval;
mod scoring;
mod turn;

pub(super) use turn::read_only;

use std::{collections::BTreeMap, sync::Arc};

use serde_json::{Value, json};
use skill_issue_application::ports::{ConfigPort, IndexedSkillRecord, StateStorePort};
use skill_issue_domain::session::should_suppress;

use crate::{args::ReplayMode, output::Failure, runtime::Local};

use super::super::{super::fixtures::field, validation::optional_array};
use super::data::{Engine, project};
use super::live::OnlineBudget;
use scoring::TransportBreaker;

pub(super) fn run(
    local: &Local,
    row: &Value,
    events: &[Value],
    arm: &str,
    budget: Option<Arc<OnlineBudget>>,
) -> Result<Vec<Value>, Failure> {
    let mut engine = Engine::new(local, row, budget)?;
    if arm == "E5" {
        return production(&mut engine, row, events);
    }
    incremental(&mut engine, row, events, arm)
}

fn incremental(
    engine: &mut Engine<'_>,
    row: &Value,
    events: &[Value],
    arm: &str,
) -> Result<Vec<Value>, Failure> {
    let config = engine.config.load_global_config()?;
    let mut breaker = TransportBreaker::new(config.breaker);
    let mut continuity = Continuity::default();
    let mut delivery = super::super::delivery::DeliveryReplay::default();
    let mut output = Vec::with_capacity(events.len());
    for event in events {
        let mut observed = if event["type"] == "hook_event" {
            let mut result = experiment(engine, row, event, arm, &mut breaker)?;
            continuity.observe(event, arm, &mut result)?;
            result
        } else {
            engine.event(event, ReplayMode::BaselinePush)?
        };
        if arm == "E2" {
            delivery.observe(row, event, &engine.sessions, &mut observed)?;
        }
        output.push(observed);
    }
    Ok(output)
}

pub(super) fn production(
    engine: &mut Engine<'_>,
    row: &Value,
    events: &[Value],
) -> Result<Vec<Value>, Failure> {
    let mut context = super::context::ContextReplay::new(&engine.base);
    let mut delivery = super::super::delivery::DeliveryReplay::default();
    let mut observations = Vec::with_capacity(events.len());
    for event in events {
        let mut observed = if row["scorer_stub"]["mode"] == "parity_pair" {
            turn::paired(engine, row, event)?
        } else {
            engine.event(event, ReplayMode::Hybrid)?
        };
        policy::production(engine, event, &observations, &mut observed)?;
        context.observe(engine, event, &mut observed)?;
        delivery.observe(row, event, &engine.sessions, &mut observed)?;
        observations.push(observed);
    }
    Ok(observations)
}

fn experiment(
    engine: &mut Engine<'_>,
    row: &Value,
    event: &Value,
    arm: &str,
    breaker: &mut TransportBreaker,
) -> Result<Value, Failure> {
    if row["scorer_stub"]["mode"] == "parity_pair" {
        return turn::paired(engine, row, event);
    }
    let (root, catalog) = eligible_catalog(engine, event)?;
    let selection = if arm == "E3" {
        retrieval::shortlist(engine, row, event, &catalog, &root)?
    } else {
        retrieval::Selection::full(&catalog)
    };
    let instructions = engine.project_instructions(event)?;
    let mut observed = turn::evaluate(
        engine,
        turn::Evaluation {
            event,
            catalog: &catalog,
            selection,
            instructions: instructions.as_deref(),
        },
        arm == "E4",
        breaker,
    )?;
    verify_retrieval_scores(&row["runtime_config"], &observed)?;
    if arm == "E2" {
        observed["delivery_state_by_session"] = engine.delivery()?;
    }
    Ok(observed)
}

fn verify_retrieval_scores(config: &Value, observed: &Value) -> Result<(), Failure> {
    if config["retrieval_fixture_boundary"].is_string() && observed["degraded_reason"].is_string() {
        return Err(Failure::usage(
            "Replay ranked retrieval requires a score for every requested skill",
        ));
    }
    Ok(())
}

fn eligible_catalog(
    engine: &mut Engine<'_>,
    event: &Value,
) -> Result<(String, Vec<IndexedSkillRecord>), Failure> {
    engine.set_time(event)?;
    let session = engine.ensure_session(event)?;
    let registry = engine.store.load_registry()?;
    let active = registry
        .sessions
        .get(&session.key)
        .ok_or_else(|| Failure::unavailable("Replay session missing from the delivery registry"))?;
    let root = project(&engine.base, event)?;
    let root = root.to_string_lossy().into_owned();
    let mut catalog = engine.store.list_eligible_skills(&root)?;
    catalog.retain(|skill| {
        !matches!(
            should_suppress(active, &skill.key),
            skill_issue_domain::session::SuppressionDecision::Suppress(
                skill_issue_domain::session::SuppressionReason::AlreadyDelivered
            )
        )
    });
    catalog.sort_by(|a, b| a.key.skill_id.cmp(&b.key.skill_id));
    Ok((root, catalog))
}

#[derive(Default)]
struct Continuity {
    anchors: BTreeMap<String, String>,
    original_choice: Option<Value>,
}

impl Continuity {
    fn observe(&mut self, event: &Value, arm: &str, result: &mut Value) -> Result<(), Failure> {
        if arm == "E2" {
            let session = field(event, "session_id")?;
            if let Some(winner) = result["highest_scoring_skill"].as_str()
                && self
                    .anchors
                    .get(session)
                    .is_some_and(|anchor| anchor == winner)
            {
                result["active_anchor_retained"] = json!([winner]);
            }
            if let Some(current) = optional_array(result, "required")
                .first()
                .and_then(Value::as_str)
            {
                self.anchors.insert(session.into(), current.into());
            }
        }
        if arm == "E4"
            && let Some(classes) = result["keyed_partition"].as_object()
        {
            let original = self.original_choice.get_or_insert_with(|| json!(classes));
            let flipped = classes
                .iter()
                .filter(|(id, class)| original[*id] != **class)
                .count();
            result["keyed_flip_rate_vs_seq1"] = json!(flipped as f64 / classes.len().max(1) as f64);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{
        TestResult, engine, error_code, fixture, require,
    };

    #[test]
    fn replay_arm_two_exposes_the_session_delivery_snapshot() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let mut engine = engine(dir.path(), &row)?;
        require(engine.event(&row["events"][1], ReplayMode::BaselinePush))?;
        let mut breaker = TransportBreaker::new(Default::default());

        // Act
        let report = require(experiment(
            &mut engine,
            &row,
            &row["events"][2],
            "E2",
            &mut breaker,
        ))?;

        // Assert
        assert_eq!(
            report["delivery_state_by_session"]["sess-r08"]["sql-migrate"],
            "delivered"
        );
        Ok(())
    }

    #[test]
    fn an_incomplete_fixture_ranked_retrieval_is_not_a_valid_sample() {
        // Arrange
        let config = json!({"retrieval_fixture_boundary":"fts5_alias_rank"});
        let observed = json!({"degraded_reason":"bad_response"});

        // Act
        let code = error_code(verify_retrieval_scores(&config, &observed));

        // Assert
        assert_eq!(code, "INVALID_ARGS");
    }
}
