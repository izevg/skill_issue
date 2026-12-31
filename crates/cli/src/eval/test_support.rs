use serde_json::Value;

use crate::output::Failure;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn success<T>(result: Result<T, Failure>) -> TestResult<T> {
    result.map_err(|error| error.envelope.to_string().into())
}

pub(super) fn failure<T>(result: Result<T, Failure>) -> TestResult<Value> {
    let error = result.err().ok_or("Evaluation should have failed")?;
    Ok(error.envelope["error"].clone())
}

pub(super) fn named_row(fixture: &str, key: &str, value: &str) -> TestResult<Value> {
    let field = format!("\"{key}\":\"{value}\"");
    let line = fixture
        .lines()
        .find(|line| line.contains(&field))
        .ok_or_else(|| format!("Fixture entry {value} is missing"))?;
    Ok(serde_json::from_str(line)?)
}
