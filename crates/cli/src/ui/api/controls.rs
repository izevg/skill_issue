use std::{
    fs::{File, TryLockError},
    sync::atomic::Ordering,
    thread,
    time::Duration,
};

use serde::Deserialize;
use serde_json::Value;
use skill_issue_adapters::sqlite_store::{
    ControlAction, ControlRequest, ControlResponse, OperationKind, SkillToggle,
};
use skill_issue_application::ports::LibraryFsPort;

use crate::{
    args::{Doctor, Repair},
    commands::{doctor, index_refresh, repair},
    output::{Failure, diagnostic},
    runtime::Runtime,
};

use super::{
    super::{
        Server,
        http::{Request, Response},
        launch::{lock_file, token},
    },
    PRINCIPAL, failure_status, missing,
};

#[cfg(test)]
#[path = "tests/controls.rs"]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepairPlan {
    scope_root_id: String,
    skill_id: String,
    #[serde(default)]
    keywords: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reindex {
    full: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveDoctor {
    probe_scorer: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invalidate {
    reason: String,
    expected_generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    pinned: bool,
    expected_generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mute {
    muted: bool,
    expected_generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    scope_root_id: String,
    skill_id: String,
    plan_id: String,
    expect_sha256: String,
    confirm_maintenance: bool,
    #[serde(default)]
    keywords: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rollback {
    scope_root_id: String,
    skill_id: String,
    backup_id: Option<String>,
    confirm_maintenance: bool,
}

fn plan_repair(runtime: &Runtime, request: &Request) -> Result<Response, Failure> {
    let input: RepairPlan = request.json()?;
    let fresh = runtime.refresh()?;
    let plan = repair(
        &fresh,
        Repair::plan_for(input.scope_root_id, input.skill_id, input.keywords),
    )?;
    Ok(Response::json(200, plan))
}

pub(super) fn submit(server: &Server, request: &Request) -> Result<Response, Failure> {
    if matches!(
        request.path.as_str(),
        "/api/v1/library/repair/plan" | "/api/v1/skills/repair/plan"
    ) {
        return plan_repair(&server.runtime, request);
    }
    let action = match action(request)? {
        Some(action) => action,
        None => return Ok(missing()),
    };
    let key = request
        .header("idempotency-key")
        .filter(|key| valid_key(key))
        .ok_or_else(|| Failure::usage("A valid Idempotency-Key is required"))?;
    reject_unconfirmed_apply(&server.runtime, &action)?;
    let principal = match action {
        ControlAction::Queue { .. } => &server.operations.principal,
        _ => PRINCIPAL,
    };
    let response = server.runtime.store.apply_ui_control(&ControlRequest {
        principal,
        key,
        action,
    })?;
    Ok(Response::json(response.status, response.body))
}

fn reject_unconfirmed_apply(runtime: &Runtime, action: &ControlAction) -> Result<(), Failure> {
    if let ControlAction::Queue {
        job:
            job @ OperationKind::RepairApply {
                confirm_maintenance: false,
                ..
            },
        ..
    } = action
    {
        let fresh = runtime.refresh()?;
        execute(&fresh, job.clone())?;
    }
    Ok(())
}

fn valid_key(key: &str) -> bool {
    key.len() == 36
        && key.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn action(request: &Request) -> Result<Option<ControlAction>, Failure> {
    let path: Vec<_> = request.path.split('/').collect();
    let action = match path.as_slice() {
        ["", "api", "v1", "sessions", pk, "invalidate"] => {
            let input: Invalidate = request.json()?;
            validate_target(&[pk, &input.reason], input.expected_generation)?;
            ControlAction::Invalidate {
                session_pk: (*pk).into(),
                expected_generation: input.expected_generation,
                reason: input.reason,
            }
        }
        [
            "",
            "api",
            "v1",
            "sessions",
            pk,
            "skills",
            root,
            skill,
            toggle @ ("pin" | "mute"),
        ] => ControlAction::Toggle(toggle_skill(request, [pk, root, skill], *toggle == "pin")?),
        _ => {
            let Some(job) = job(request)? else {
                return Ok(None);
            };
            ControlAction::Queue {
                operation_id: token()?,
                job,
            }
        }
    };
    Ok(Some(action))
}

fn toggle_skill(
    request: &Request,
    [pk, root, skill]: [&str; 3],
    pin: bool,
) -> Result<SkillToggle, Failure> {
    let (enabled, expected) = if pin {
        let value: Pin = request.json()?;
        (value.pinned, value.expected_generation)
    } else {
        let value: Mute = request.json()?;
        (value.muted, value.expected_generation)
    };
    validate_target(&[pk, root, skill], expected)?;
    Ok(SkillToggle {
        session_pk: pk.into(),
        root: root.into(),
        skill: skill.into(),
        expected_generation: expected,
        pin,
        enabled,
    })
}

fn validate_target(values: &[&str], generation: u64) -> Result<(), Failure> {
    if generation == 0
        || generation > i64::MAX as u64
        || values.iter().any(|value| value.trim().is_empty())
    {
        return Err(Failure::usage(
            "Invalid dashboard control target or generation",
        ));
    }
    Ok(())
}

fn job(request: &Request) -> Result<Option<OperationKind>, Failure> {
    let job = match request.path.as_str() {
        "/api/v1/library/reindex" => request
            .json::<Reindex>()
            .map(|input| OperationKind::Reindex { full: input.full }),
        "/api/v1/doctor/run" => request
            .json::<LiveDoctor>()
            .map(|input| OperationKind::Doctor {
                probe_scorer: input.probe_scorer,
            }),
        "/api/v1/library/repair/apply" | "/api/v1/skills/repair/apply" => {
            request.json().and_then(apply_job)
        }
        "/api/v1/library/repair/rollback" | "/api/v1/skills/repair/rollback" => {
            request.json().and_then(rollback_job)
        }
        _ => return Ok(None),
    };
    job.map(Some)
}

fn rollback_job(value: Rollback) -> Result<OperationKind, Failure> {
    validate_target(&[&value.scope_root_id, &value.skill_id], 1)?;
    Ok(OperationKind::RepairRollback {
        scope_root_id: value.scope_root_id,
        skill_id: value.skill_id,
        backup_id: value.backup_id,
        confirm_maintenance: value.confirm_maintenance,
    })
}

fn apply_job(value: Apply) -> Result<OperationKind, Failure> {
    validate_target(
        &[
            &value.scope_root_id,
            &value.skill_id,
            &value.plan_id,
            &value.expect_sha256,
        ],
        1,
    )?;
    Ok(OperationKind::RepairApply {
        scope_root_id: value.scope_root_id,
        skill_id: value.skill_id,
        plan_id: value.plan_id,
        expect_sha256: value.expect_sha256,
        confirm_maintenance: value.confirm_maintenance,
        keywords: value.keywords,
    })
}

pub(in crate::ui) struct Operations {
    pub principal: String,
    lease: Option<File>,
    owns_lease: bool,
}

impl Operations {
    pub fn new(runtime: &Runtime, isolated: bool) -> Result<Self, Failure> {
        let (principal, lease) = if isolated {
            let project = runtime.fs.sha256_hex(runtime.project().as_bytes());
            let path = runtime
                .local
                .paths
                .cache_dir
                .join("ui-sessions")
                .join(format!("operations-{project}.lock"));
            (format!("{PRINCIPAL}:{project}"), Some(lock_file(&path)?))
        } else {
            (PRINCIPAL.into(), None)
        };
        let owns_lease = acquire(runtime, &principal, lease.as_ref())?;
        Ok(Self {
            principal,
            lease,
            owns_lease,
        })
    }
}

fn acquire(runtime: &Runtime, principal: &str, lease: Option<&File>) -> Result<bool, Failure> {
    if let Some(lease) = lease {
        match lease.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    runtime.store.recover_ui_operations(principal)?;
    Ok(true)
}

fn wait_for_lease(server: &Server) -> Result<bool, Failure> {
    while !server.shutdown.load(Ordering::Relaxed) {
        if lease_ready(&server.runtime, &server.operations)? {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(120));
    }
    Ok(false)
}

fn lease_ready(runtime: &Runtime, operations: &Operations) -> Result<bool, Failure> {
    Ok(
        operations.owns_lease
            || acquire(runtime, &operations.principal, operations.lease.as_ref())?,
    )
}

pub(in crate::ui) fn work(server: &Server) -> Result<(), Failure> {
    if !wait_for_lease(server)? {
        return Ok(());
    }
    while !server.shutdown.load(Ordering::Relaxed) {
        match work_one(&server.runtime, &server.operations.principal) {
            Ok(true) => continue,
            Ok(false) => thread::sleep(Duration::from_millis(120)),
            Err(error) => {
                diagnostic(
                    error.envelope["error"]["message"]
                        .as_str()
                        .unwrap_or("Dashboard operation failed"),
                );
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
    Ok(())
}

fn work_one(runtime: &Runtime, principal: &str) -> Result<bool, Failure> {
    let Some(job) = runtime.store.claim_ui_operation(principal)? else {
        return Ok(false);
    };
    let response = match runtime
        .refresh()
        .and_then(|fresh| execute(&fresh, job.kind.clone()))
    {
        Ok(body) => ControlResponse { status: 200, body },
        Err(error) => ControlResponse {
            status: failure_status(&error),
            body: error.envelope,
        },
    };
    runtime.store.finish_ui_operation(&job, response)?;
    Ok(true)
}

fn execute(runtime: &Runtime, job: OperationKind) -> Result<Value, Failure> {
    match job {
        OperationKind::Reindex { full } => index_refresh(runtime, full),
        OperationKind::Doctor { probe_scorer } => doctor(
            runtime,
            Doctor {
                probe_scorer,
                ..Doctor::default()
            },
        ),
        OperationKind::RepairApply {
            scope_root_id,
            skill_id,
            plan_id,
            expect_sha256,
            confirm_maintenance,
            keywords,
        } => repair(
            runtime,
            Repair {
                plan: false,
                apply: true,
                plan_id: Some(plan_id),
                expect_sha256: Some(expect_sha256),
                confirm_maintenance,
                ..Repair::plan_for(scope_root_id, skill_id, keywords)
            },
        ),
        OperationKind::RepairRollback {
            scope_root_id,
            skill_id,
            backup_id,
            confirm_maintenance,
        } => repair(
            runtime,
            Repair {
                plan: false,
                rollback: true,
                backup_id,
                confirm_maintenance,
                ..Repair::plan_for(scope_root_id, skill_id, None)
            },
        ),
    }
}
