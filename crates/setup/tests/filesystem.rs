#![forbid(unsafe_code)]

mod companions;
mod fixture;
mod harnesses;
mod safety;

type TestResultValue<T> = Result<T, Box<dyn std::error::Error>>;
type TestResult = TestResultValue<()>;
