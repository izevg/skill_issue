use serde_json::{Value, json};
use skill_issue_application::{
    admin::{DoctorReport, DoctorRequest, ProbeStatus, doctor::run_doctor_diagnostic},
    ports::ProbeMode,
};
use skill_issue_domain::governor::{InvocationConfig, InvocationProfile, PostLimit};

use crate::{
    VERSION,
    args::{Doctor, Primitive},
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime, build_target, id},
};

pub(in crate::commands) fn doctor_command(args: Doctor) -> Result<ResultOutput, Failure> {
    let strict = args.strict;
    let result = Local::gated()
        .and_then(Runtime::open)
        .and_then(|runtime| doctor(&runtime, args))
        .map(ResultOutput::from);
    result.map_err(|mut error| {
        if strict && error.envelope["error"]["details"].get("report").is_none() {
            error.envelope["error"]["details"]["report"] = unavailable_report(&error);
        }
        error
    })
}

pub(crate) fn doctor(runtime: &Runtime, args: Doctor) -> Result<Value, Failure> {
    let mode = args.probe_mode.map(|mode| match mode {
        Primitive::Noul => ProbeMode::Noul,
        Primitive::Choice => ProbeMode::Choice,
    });
    let request = DoctorRequest {
        project_root: runtime.project().into(),
        operation_id: format!("doctor:{}", id()?),
        strict: args.strict,
        probe_scorer: args.probe_scorer,
        probe_mode: mode,
    };
    let diagnostic = run_doctor_diagnostic(&runtime.doctor(), &request)?;
    let mut report = report_json(diagnostic.report);
    if let Some(error) = diagnostic.failure {
        let mut failure = Failure::from(error);
        report["probe"]["reason"] = probe_reason(&failure);
        if args.strict {
            failure.envelope["error"]["details"]["report"] = report;
        }
        return Err(failure);
    }
    Ok(report)
}

fn probe_reason(failure: &Failure) -> Value {
    let error = &failure.envelope["error"];
    error["details"]
        .get("reason")
        .unwrap_or(&error["code"])
        .clone()
}

fn unavailable_report(failure: &Failure) -> Value {
    json!({
        "schema_version":"1","version":VERSION,"target":build_target(),
        "config_path":null,"model_pin":null,"store_healthy":null,
        "indexed_skills":null,"issue_count":null,"effective_invocation":null,
        "posts_sent":0,"probe":{"status":"not_run","reason":probe_reason(failure)},
    })
}

fn report_json(result: DoctorReport) -> Value {
    json!({
        "schema_version":"1", "version":VERSION, "target":build_target(),
        "config_path":result.config_path,"model_pin":result.model_pin,
        "store_healthy":result.store_healthy,"indexed_skills":result.indexed_skills,
        "issue_count":result.issue_count,"posts_sent":result.posts_sent,
        "effective_invocation":invocation_json(result.effective_invocation),
        "probe":probe_json(result.probe_status),
    })
}

fn invocation_json(config: InvocationConfig) -> Value {
    let profile = match config.profile {
        InvocationProfile::PullOnly => "pull_only",
        InvocationProfile::Adaptive => "adaptive",
        InvocationProfile::EveryTurn => "every_turn",
    };
    let limit = |cap| match cap {
        PostLimit::AtMost(value) => json!(value.get()),
        PostLimit::Unlimited => json!("unlimited"),
    };
    json!({
        "profile":profile,"max_posts_per_turn":limit(config.max_posts_per_turn),
        "max_posts_per_minute":limit(config.max_posts_per_minute),
        "max_posts_per_session":limit(config.max_posts_per_session),
        "debounce_ms":config.debounce_ms,"cache_ttl_ms":config.cache_ttl_ms,
    })
}

fn probe_json(status: ProbeStatus) -> Value {
    match status {
        ProbeStatus::NotRun => json!({"status":"not_run"}),
        ProbeStatus::SkippedUnhealthyStore => {
            json!({"status":"skipped","reason":"store_unhealthy"})
        }
        ProbeStatus::SkippedDisabled => json!({"status":"skipped","reason":"scorer_disabled"}),
        ProbeStatus::Ok(mode) => json!({
            "status":"ok", "mode": match mode { ProbeMode::Noul => "noul", ProbeMode::Choice => "choice" },
        }),
        ProbeStatus::NoulUnsupported { status } => {
            json!({"status":"degraded","reason":"noul_unsupported","http_status":status})
        }
        ProbeStatus::Degraded { reason, .. } => json!({"status":"degraded","reason":reason}),
    }
}
