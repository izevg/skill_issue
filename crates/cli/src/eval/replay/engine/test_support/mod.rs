use std::path::Path;

use serde_json::Value;
use skill_issue_application::ports::ScoredCandidateItem;

use crate::{eval::test_support::named_row, output::Failure, runtime::test_local};

pub(super) use crate::eval::test_support::{TestResult, success as require};

use super::data::Engine;

pub(super) fn error_code<T>(result: Result<T, Failure>) -> Value {
    result
        .err()
        .map_or(Value::Null, |error| error.envelope["error"]["code"].clone())
}

pub(super) fn fixture(scenario: &str) -> TestResult<Value> {
    let rows = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/benchmarks/fixtures/replay-v1.jsonl"
    ));
    named_row(rows, "scenario_id", scenario)
}

pub(super) fn candidate(handle: u32, skill: &str) -> ScoredCandidateItem {
    ScoredCandidateItem {
        handle,
        skill_id: skill.into(),
        scope_root_id: "catalog".into(),
        name: skill.into(),
        description: "Fixture skill description".into(),
        fingerprint: format!("content-{skill}"),
    }
}

pub(super) fn engine<'a>(base: &Path, row: &'a Value) -> TestResult<Engine<'a>> {
    require(Engine::new(&test_local(base), row, None))
}
