use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_adapters::sqlite_store::ReplayLoadWriter;
use skill_issue_application::{
    ApplicationError,
    admin::parity::{Probability, Score, Thresholds, classify},
    ports::{LoadStageCommit, LoadTerminalCommit, StateStorePort},
};
use skill_issue_domain::session::{
    DeliveryChannel, HostIdentity, PendingSlot, SessionRef, TerminalPayload,
};

use crate::output::Failure;

use super::{
    super::super::fixtures::{array, field},
    Replay,
    data::{Engine, project},
    metrics,
};

pub(super) fn replay(
    engine: &mut Engine<'_>,
    plan: &Value,
    events: &[Value],
) -> Result<Replay, Failure> {
    let schedule = array(plan, "schedule")?;
    let first = operation(schedule, events, "begin_immediate_and_stage_write")?;
    let second = operation(schedule, events, "queue_writer_until_busy")?;
    let reader = operation(schedule, events, "run_reader_while_writer_held")?;
    let writers = [writer(engine, first)?, writer(engine, second)?];
    let root = project(engine.dir.path(), reader)?.join("AGENTS.md");
    let probe = engine.store.replay_wal(&writers[0], &writers[1], || {
        std::fs::read_to_string(root).map_err(|error| ApplicationError::IoError(error.to_string()))
    })?;
    let mut values = events.iter().map(|_| json!({})).collect::<Vec<_>>();
    populate(&mut values, engine, probe, reader)?;
    Ok(Replay {
        metrics: metrics(&values, &json!({})),
        events: values,
    })
}

fn operation<'a>(
    schedule: &[Value],
    events: &'a [Value],
    action: &str,
) -> Result<&'a Value, Failure> {
    let id = schedule
        .iter()
        .find(|row| row["action"] == action)
        .and_then(|row| row["event_id"].as_str())
        .ok_or_else(invalid)?;
    events
        .iter()
        .find(|event| event["event_id"] == id)
        .ok_or_else(invalid)
}

fn writer(engine: &mut Engine<'_>, event: &Value) -> Result<ReplayLoadWriter, Failure> {
    let time = event["timestamp_ms"].as_i64().ok_or_else(invalid)?;
    engine
        .clock
        .set(u64::try_from(time).map_err(|_| invalid())?);
    let session = engine.ensure_session(event)?;
    let skill = field(event, "skill_id")?;
    let record = engine
        .store
        .load_skill_record(&session.scope.project_root, skill)?
        .ok_or_else(invalid)?;
    let root = engine
        .store
        .load_skill_root(&record.key.scope_root_id)?
        .ok_or_else(invalid)?;
    let invocation = event["seq"].as_u64().ok_or_else(invalid)?;
    let stage = LoadStageCommit {
        session: session.clone(),
        key: record.key.clone(),
        rel_path: record.rel_path,
        root,
        resources: record.resources,
        event_ts_ms: time,
        slot: PendingSlot {
            invocation_id: invocation,
            channel: DeliveryChannel::Mcp,
            version_hash: record.key.version_hash.clone(),
            generation: session.generation,
            expected_bytes: record.bytes,
            expected_digest: record.digest.clone(),
            deadline_ms: time.saturating_add(30_000),
            whole_file: true,
            tool_id: None,
        },
    };
    let receipt = LoadTerminalCommit {
        session,
        key: record.key,
        invocation_id: invocation,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::FullSuccess {
            digest: record.digest,
            bytes: record.bytes,
            receipt_ts_ms: time,
            whole_untransformed: true,
        },
        native_witness: None,
        event_ts_ms: time,
    };
    Ok(ReplayLoadWriter { stage, receipt })
}

fn populate(
    values: &mut [Value],
    engine: &Engine<'_>,
    probe: skill_issue_adapters::sqlite_store::WalReplay<String>,
    reader: &Value,
) -> Result<(), Failure> {
    let [first, _, read, before, busy, middle, after] = values else {
        return Err(invalid());
    };
    first["journal_mode"] = json!(probe.journal_mode);
    engine.stub.begin(field(reader, "turn_id")?);
    let scores = engine
        .stub
        .responses()
        .find_map(|row| row["noul"].as_object())
        .ok_or_else(invalid)?;
    let scores = scores
        .iter()
        .map(|(id, score)| {
            Ok((
                id.clone(),
                Score::noul(Probability::parse(&score.to_string())?),
            ))
        })
        .collect::<Result<BTreeMap<_, _>, Failure>>()?;
    let ranked = classify(&scores, Thresholds::default());
    read["recommended"] = json!([ranked.required, ranked.optional].concat());
    read["context_text"] = json!(probe.read_while_held);
    busy["writer_waiting_for_release"] = json!(probe.writer_waiting_for_release);
    for (output, states) in [before, middle, after].into_iter().zip(probe.snapshots) {
        output["storage_rows_by_scope"] = scope_rows(engine, states)?;
    }
    values[6]["sqlite_wal_errors"] = json!(0);
    Ok(())
}

fn scope_rows(
    engine: &Engine<'_>,
    states: Vec<(SessionRef, Vec<String>)>,
) -> Result<Value, Failure> {
    let mut scopes = BTreeMap::<String, BTreeMap<String, Vec<String>>>::new();
    for (session, skills) in states {
        let project = std::path::Path::new(&session.scope.project_root)
            .strip_prefix(engine.dir.path())
            .map_err(|_| invalid())?;
        let scope = scopes
            .entry(format!("/fixture/{}", project.display()))
            .or_default();
        if !skills.is_empty()
            && let HostIdentity::Root(id) = session.key.host
        {
            scope.insert(id, skills);
        }
    }
    Ok(json!(scopes))
}

fn invalid() -> Failure {
    Failure::usage("Replay WAL schedule does not match its fixture events")
}
