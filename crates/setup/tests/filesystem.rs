#![forbid(unsafe_code)]

mod companions;
mod discovery;
mod fixture;
mod harnesses;
mod mergers;
mod safety;

type TestResultValue<T> = Result<T, Box<dyn std::error::Error>>;
type TestResult = TestResultValue<()>;
