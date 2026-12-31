use std::path::Path;

use serde_json::{Value, json};
use skill_issue_application::{
    admin::{
        DoctorReport, DoctorRequest, ProbeStatus,
        doctor::{DoctorReadinessWarning, HarnessReadinessRecord, run_doctor_diagnostic},
    },
    ports::{ConfigPort, ProbeMode, StateStorePort},
};
use skill_issue_domain::governor::{InvocationConfig, InvocationProfile, PostLimit};

use crate::{
    VERSION,
    args::{Doctor, Primitive},
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime, build_target, id},
};

#[cfg(test)]
#[path = "doctor_tests.rs"]
mod tests;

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
        operation_id: format!("doctor:{}", id(getrandom::fill)?),
        strict: args.strict,
        probe_scorer: args.probe_scorer,
        probe_mode: mode,
    };
    let mut diagnostic = run_doctor_diagnostic(&runtime.doctor(), &request)?;
    diagnostic
        .report
        .set_harness_readiness(harness_readiness(runtime)?);
    let endpoint = runtime.local.config.load_endpoint_config()?;
    let breaker = runtime.store.load_breaker(endpoint.canonical_identity())?;
    let mut report = report_json(diagnostic.report, super::breaker_label(breaker.mode));
    if let Some(error) = diagnostic.failure {
        let mut failure = Failure::from(error);
        report["probe"]["reason"] = probe_reason(&failure);
        failure.envelope["error"]["details"]["report"] = report;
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
        "global_root_present":null,"harnesses":[],"divergent_skill_roots":[],
        "remediation_hints":[],"readiness_warnings":[],"duplicate_skill_ids":[],
        "circuit_breaker":null,
        "posts_sent":0,"probe":{"status":"not_run","reason":probe_reason(failure)},
    })
}

fn harness_readiness(runtime: &Runtime) -> Result<Vec<HarnessReadinessRecord>, Failure> {
    let env = runtime.local.setup_env()?;
    let detections = skill_issue_setup::detect(&env, Path::new(runtime.project()))?;
    Ok(detections.iter().map(readiness).collect())
}

fn readiness(entry: &skill_issue_setup::io::Detection) -> HarnessReadinessRecord {
    use skill_issue_setup::Scope;

    let project = entry.project.iter().any(|file| file.exists);
    let user = entry.user.iter().any(|file| file.exists);
    let divergent = !entry.divergent_skill_roots.is_empty();
    let scope = match (project, user) {
        (true, true) => "both",
        (true, false) => "project",
        (false, true) => "user",
        (false, false) => Scope::default_for(entry.harness).as_str(),
    };
    HarnessReadinessRecord {
        harness_id: entry.harness.as_str().into(),
        detected: project || user || divergent,
        installed: entry.installed(Scope::Project) || entry.installed(Scope::User),
        scope: scope.into(),
        divergent_skill_roots: entry.divergent_skill_roots.iter()
            .map(|path| path.to_string_lossy().into_owned()).collect(),
        remediation_hint: divergent.then(|| format!(
            "Review native {} skills and use skill-issue library isolate for a reversible migration to ~/.agents.",
            entry.harness.as_str()
        )),
    }
}

fn harness_json(harness: &HarnessReadinessRecord) -> Value {
    json!({
        "harness_id":harness.harness_id,"detected":harness.detected,"installed":harness.installed,
        "scope":harness.scope,"divergent_skill_roots":harness.divergent_skill_roots,
        "remediation_hint":harness.remediation_hint,
    })
}

fn report_json(result: DoctorReport, breaker: &str) -> Value {
    let harnesses: Vec<_> = result.harnesses.iter().map(harness_json).collect();
    let warnings: Vec<_> = result
        .readiness_warnings
        .iter()
        .map(|warning| match warning {
            DoctorReadinessWarning::MissingGlobalRoot => "MISSING_GLOBAL_ROOT",
            DoctorReadinessWarning::DivergentSkillRoot => "DIVERGENT_SKILL_ROOT",
            DoctorReadinessWarning::DuplicateSkillId => "DUPLICATE_SKILL_ID",
        })
        .collect();
    let duplicates: Vec<_> = result
        .duplicate_skill_ids
        .iter()
        .map(|dup| {
            json!({
                "code":dup.code,"scope_root_id":dup.scope_root_id,
                "skill_id":dup.skill_id,"paths":dup.paths,
            })
        })
        .collect();
    json!({
        "schema_version":"1", "version":VERSION, "target":build_target(),
        "config_path":result.config_path,"model_pin":result.model_pin,
        "store_healthy":result.store_healthy,"indexed_skills":result.indexed_skills,
        "issue_count":result.issue_count,"posts_sent":result.posts_sent,
        "effective_invocation":invocation_json(result.effective_invocation),
        "probe":probe_json(result.probe_status),"circuit_breaker":breaker,
        "global_root_present":result.global_root_present,"harnesses":harnesses,
        "divergent_skill_roots":result.divergent_skill_roots,"remediation_hints":result.remediation_hints,
        "readiness_warnings":warnings,"duplicate_skill_ids":duplicates,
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
