use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_adapters::sqlite_store::ReplayLoadWriter;
use skill_issue_application::{
    ApplicationError,
    ports::{LoadStageCommit, LoadTerminalCommit, StateStorePort},
};
use skill_issue_domain::session::{
    DeliveryChannel, HostIdentity, PendingSlot, SessionRef, TerminalPayload,
};

use crate::{args::ReplayMode, output::Failure};

use super::{
    super::super::fixtures::{array, field},
    Replay,
    data::Engine,
    experiments, expose_primary, metrics,
};

pub(super) fn replay(
    engine: &mut Engine<'_>,
    row: &Value,
    plan: &Value,
    events: &[Value],
    mode: ReplayMode,
) -> Result<Replay, Failure> {
    let [first, second, reader] = operations(plan, events)?;
    let writers = [writer(engine, first)?, writer(engine, second)?];
    let mut values = events.iter().map(|_| json!({})).collect::<Vec<_>>();
    let session = engine.ensure_session(reader)?;
    if reader["payload"]["observation_only"] != true {
        return Err(invalid());
    }
    let probe = engine
        .store
        .replay_wal(&writers[0], &writers[1], |snapshot| {
            let catalog = snapshot.eligible_catalog(&session)?;
            Ok(observe_hooks(engine, reader, &catalog, mode))
        });
    let outcome = match probe {
        Ok(probe) => populate(&mut values, engine, probe),
        Err(error) => observe_error(&mut values, error),
    };
    outcome?;
    Ok(report(row, mode, values))
}

fn report(row: &Value, mode: ReplayMode, mut values: Vec<Value>) -> Replay {
    let primary = if matches!(mode, ReplayMode::Hybrid) {
        "E5"
    } else {
        "E1"
    };
    for value in &mut values {
        expose_primary(value, &value[primary].clone());
    }
    Replay {
        metrics: metrics(&values, row),
        events: values,
    }
}

type HookRead = Result<Value, Failure>;

fn observe_hooks(
    engine: &Engine<'_>,
    reader: &Value,
    catalog: &[skill_issue_application::ports::IndexedSkillRecord],
    mode: ReplayMode,
) -> HookRead {
    let mut hooks = json!({});
    if matches!(mode, ReplayMode::Hybrid | ReplayMode::BaselinePush) {
        hooks["E1"] = experiments::read_only(engine, reader, catalog, false)?;
    }
    if matches!(mode, ReplayMode::Hybrid) {
        hooks["E5"] = experiments::read_only(engine, reader, catalog, true)?;
    }
    Ok(hooks)
}

fn operations<'a>(plan: &Value, events: &'a [Value]) -> Result<[&'a Value; 3], Failure> {
    let schedule = array(plan, "schedule")?;
    let expected = [
        ("assert_wal_on_all_connections", "storage_checkpoint", None),
        ("begin_immediate_and_stage_write", "mcp_load", Some(1)),
        ("run_reader_while_writer_held", "hook_event", Some(2)),
        ("snapshot_before_commit", "storage_checkpoint", None),
        ("queue_writer_until_busy", "mcp_load", Some(4)),
        (
            "commit_first_then_snapshot_before_releasing_second",
            "storage_checkpoint",
            Some(1),
        ),
        (
            "release_second_commit_then_snapshot",
            "storage_checkpoint",
            Some(4),
        ),
    ];
    if plan["journal_mode"] != "wal"
        || events.len() != expected.len()
        || schedule.len() != expected.len()
    {
        return Err(invalid());
    }
    for ((step, event), (action, kind, reference)) in schedule.iter().zip(events).zip(expected) {
        let id = reference.and_then(|index| events[index]["event_id"].as_str());
        if step["action"] != action
            || step["at_seq"] != event["seq"]
            || event["type"] != kind
            || step["event_id"].as_str() != id
        {
            return Err(invalid());
        }
    }
    Ok([&events[1], &events[4], &events[2]])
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
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: time,
    };
    Ok(ReplayLoadWriter { stage, receipt })
}

fn populate(
    values: &mut [Value],
    engine: &Engine<'_>,
    probe: skill_issue_adapters::sqlite_store::WalReplay<HookRead>,
) -> Result<(), Failure> {
    let [first, _, read, before, busy, middle, after] = values else {
        return Err(invalid());
    };
    first["E5"]["journal_mode"] = json!(probe.journal_mode);
    let errors = match probe.read_while_held {
        Ok(hooks) => {
            *read = hooks?;
            Vec::new()
        }
        Err(error) => vec![wal_error(error)?],
    };
    busy["E5"]["writer_waiting_for_release"] = json!(probe.writer_waiting_for_release);
    for (output, states) in [before, middle, after].into_iter().zip(probe.snapshots) {
        output["E5"]["storage_rows_by_scope"] = scope_rows(engine, states)?;
    }
    values[6]["E5"]["sqlite_wal_errors"] = json!(errors.len());
    values[6]["E5"]["sqlite_wal_diagnostics"] = json!(errors);
    Ok(())
}

fn observe_error(values: &mut [Value], error: ApplicationError) -> Result<(), Failure> {
    let last = values.last_mut().ok_or_else(invalid)?;
    let errors = [wal_error(error)?];
    last["E5"]["sqlite_wal_errors"] = json!(errors.len());
    last["E5"]["sqlite_wal_diagnostics"] = json!(errors);
    Ok(())
}

fn wal_error(error: ApplicationError) -> Result<String, Failure> {
    match error {
        ApplicationError::StoreUnavailable(detail) | ApplicationError::StoreCorrupt(detail) => {
            Ok(detail)
        }
        other => Err(other.into()),
    }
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
