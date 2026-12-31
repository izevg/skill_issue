mod assertions;
mod delivery;
mod engine;
mod validation;

#[cfg(test)]
mod tests;

use std::{collections::BTreeSet, io};

use serde_json::{Value, json};

use crate::{
    args::{Eval, ReplayMode},
    output::{Carrier, Failure, write_json},
    runtime::Local,
};

use super::fixtures::{field, load};

const SCHEMA: &str =
    include_str!("../../../../../docs/benchmarks/schemas/replay-scenario.schema.json");

pub(super) fn run(args: Eval, carrier: Carrier) -> Result<(), Failure> {
    let path = args
        .cases
        .ok_or_else(|| Failure::usage("Replay requires --cases"))?;
    let mode = args
        .mode
        .ok_or_else(|| Failure::usage("Replay requires --mode"))?;
    let local = Local::gated()?;
    let rows = load(&path, SCHEMA)?;
    let cases = replay_cases(&rows, &local, mode, args.offline, carrier)?;
    // Each scenario runs against its own synthetic catalog. It cannot attest operator state.
    finish(mode, args.offline, &cases)
}

fn verify_row<'a>(row: &'a Value, ids: &mut BTreeSet<&'a str>) -> Result<(), Failure> {
    if !ids.insert(field(row, "scenario_id")?) {
        return Err(Failure::usage("Duplicate replay scenario identifier"));
    }
    validation::verify(row)
}

fn verify_rows(rows: &[Value]) -> Result<(), Failure> {
    let mut ids = BTreeSet::new();
    for row in rows {
        verify_row(row, &mut ids)?;
    }
    Ok(())
}

fn prepare_budget(
    rows: &[Value],
    local: &Local,
    mode: ReplayMode,
    offline: bool,
) -> Result<Option<std::sync::Arc<engine::OnlineBudget>>, Failure> {
    if offline {
        return Ok(None);
    }
    verify_rows(rows)?;
    Ok(Some(std::sync::Arc::new(engine::OnlineBudget::preflight(
        local, rows, mode,
    )?)))
}

fn replay_cases(
    rows: &[Value],
    local: &Local,
    mode: ReplayMode,
    offline: bool,
    carrier: Carrier,
) -> Result<Vec<Value>, Failure> {
    let budget = prepare_budget(rows, local, mode, offline)?;
    let mut ids = BTreeSet::new();
    let mut cases = Vec::with_capacity(rows.len());
    for row in rows {
        if offline {
            verify_row(row, &mut ids)?;
        }
        let result = engine::replay(row, local, mode, budget.clone())?;
        let case = assertions::report(row, mode, &result)?;
        if carrier == Carrier::EvalJsonl {
            write_json(io::stdout().lock(), &case)?;
        }
        cases.push(case);
    }
    Ok(cases)
}

fn finish(mode: ReplayMode, offline: bool, cases: &[Value]) -> Result<(), Failure> {
    let passed = cases.iter().filter(|case| case["passed"] == true).count();
    let skipped = cases.iter().filter(|case| case["skipped"] == true).count();
    let report = summary(mode, offline, cases, passed, skipped);
    if passed + skipped != cases.len() || passed == 0 {
        let mut error = Failure::new(
            6,
            "FIXTURE_ASSERTION_FAILED",
            "Replay assertions did not all pass",
        );
        error.envelope["error"]["details"]["report"] = report;
        return Err(error);
    }
    write_json(io::stdout().lock(), &report)?;
    Ok(())
}

fn summary(
    mode: ReplayMode,
    offline: bool,
    cases: &[Value],
    passed: usize,
    skipped: usize,
) -> Value {
    let mode = match mode {
        ReplayMode::BaselinePush => "baseline_push",
        ReplayMode::BaselineSearch => "baseline_search",
        ReplayMode::Hybrid => "hybrid",
    };
    json!({
        "schema_version":"1","type":"summary","mode":mode,"offline":offline,
        "total":cases.len(),"passed":passed,"skipped":skipped,"cases":cases,
        "choice_score_policy":if offline { "E1_raw_E4_E5_none_relative" } else { "runtime_margin" },
    })
}
