//! Diagnostic `doctor` and online parity evaluation use cases.

pub mod doctor;
pub mod eval;
pub mod parity;
pub mod replay;

pub use doctor::{
    DoctorDeps, DoctorReadinessWarning, DoctorReport, DoctorRequest, HarnessReadinessRecord,
    ProbeStatus, run_doctor,
};
pub use eval::{
    EvalArmMode, EvalDeps, OnlineEvalRequest, ParityCaseRequest, ParityCaseResult,
    ParityComparisonSummary, check_eval_budget_preflight, run_online_eval, run_parity_case,
};
