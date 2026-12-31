use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use serde_json::Value;
use skill_issue_adapters::{
    clock::SystemClock, library_fs::ContainedLibraryFs, sqlite_store::SqliteStore,
};
use skill_issue_application::ports::{
    BackupCreateRequest, ClockPort, LibraryFsPort, LifecycleTransition, RootKind, ScopedSkillRoot,
    SessionEventMeta, SkillFileTarget, StateStorePort,
};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};

use crate::support::{Sandbox, TestResult, json_response};

const REPAIR: &[&str] = &[
    "skills",
    "repair",
    "--root",
    "global",
    "--skill",
    "repair-fixture",
];
const ORIGINAL: &str = "---\ndescription: Test repair.\n---\n\n# Repair fixture\n";

struct TestClock(AtomicU64);

impl ClockPort for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

fn repair_args(plan: &Value) -> TestResult<Vec<&str>> {
    Ok([
        REPAIR,
        &[
            "--apply",
            "--plan-id",
            plan["plan_id"].as_str().ok_or("Missing plan ID")?,
            "--expect-sha256",
            plan["pre_image_sha256"]
                .as_str()
                .ok_or("Missing pre-image")?,
        ],
    ]
    .concat())
}

fn plan(sandbox: &Sandbox) -> TestResult<Value> {
    json_response(&sandbox.run(&[REPAIR, &["--plan"]].concat())?)
}

fn apply(sandbox: &Sandbox) -> TestResult<Value> {
    let plan = plan(sandbox)?;
    let mut args = repair_args(&plan)?;
    args.push("--confirm-maintenance");
    json_response(&sandbox.run(&args)?)
}

#[test]
fn repair_apply_without_confirmation_reports_plan_and_preserves_bytes() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let skill = sandbox.write(".agents/skills/repair-fixture/SKILL.md", ORIGINAL)?;
    let plan = plan(&sandbox)?;
    let args = repair_args(&plan)?;

    // Act
    let output = sandbox.run(&args)?;
    let error = String::from_utf8(output.stderr)?;
    let live = fs::read_to_string(skill)?;

    // Assert
    assert_eq!(output.status.code(), Some(6));
    assert!(output.stdout.is_empty());
    assert!(error.contains("GUARDED_WRITE_REQUIRED"));
    assert!(
        ["plan_id", "pre_image_sha256", "post_image_sha256"]
            .iter()
            .all(|field| {
                plan[field]
                    .as_str()
                    .is_some_and(|value| !value.is_empty() && error.contains(value))
            })
    );
    assert_eq!(live, ORIGINAL);
    assert!(!sandbox.path().join("data/backups/repair").exists());
    Ok(())
}

#[test]
fn rollback_selects_the_latest_matching_backup_and_rejects_a_changed_image() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let skill = sandbox.write(".agents/skills/repair-fixture/SKILL.md", ORIGINAL)?;
    let first = apply(&sandbox)?;
    let old = first["backup_id"].as_str().ok_or("First backup ID")?;
    sandbox.run(
        &[
            REPAIR,
            &["--rollback", "--backup-id", old, "--confirm-maintenance"],
        ]
        .concat(),
    )?;
    let second = apply(&sandbox)?;
    let latest = second["backup_id"].as_str().ok_or("Latest backup ID")?;
    let approved = fs::read_to_string(&skill)?;
    let changed = format!("{approved}\nIndependent edit.\n");

    // Act
    let fallback = sandbox.run(&[REPAIR, &["--rollback"]].concat())?;
    let untouched = fs::read_to_string(&skill)?;
    fs::write(&skill, &changed)?;
    let mismatch = sandbox.run(
        &[
            REPAIR,
            &["--rollback", "--backup-id", latest, "--confirm-maintenance"],
        ]
        .concat(),
    )?;

    // Assert
    assert_ne!(old, latest);
    assert_eq!(fallback.status.code(), Some(6));
    let error = String::from_utf8(fallback.stderr)?;
    assert!(error.contains("GUARDED_WRITE_REQUIRED") && error.contains(latest));
    assert_eq!(untouched, approved);
    assert_eq!(mismatch.status.code(), Some(6));
    assert!(String::from_utf8(mismatch.stderr)?.contains("PRE_IMAGE_MISMATCH"));
    assert_eq!(fs::read_to_string(skill)?, changed);
    Ok(())
}

fn backup_revisions(sandbox: &Sandbox) -> TestResult<Vec<String>> {
    let root = ScopedSkillRoot {
        scope_root_id: "global".into(),
        scope_kind: RootKind::Global,
        project_key: None,
        root_path: sandbox
            .path()
            .join(".agents")
            .to_string_lossy()
            .into_owned(),
        priority: 10,
        portable_namespace: Some("global".into()),
    };
    let library = ContainedLibraryFs::new(vec![root], sandbox.path().join("data/backups"))?
        .with_cache_dir(sandbox.path().join("cache/skill-issue"))?;
    let req = BackupCreateRequest {
        target: SkillFileTarget {
            scope_root_id: "global".into(),
            skill_id: "repair-fixture".into(),
            target_rel_path: "skills/repair-fixture/SKILL.md".into(),
        },
        original_content: ORIGINAL.into(),
        pre_image_sha256: library.sha256_hex(ORIGINAL.as_bytes()),
        post_image_sha256: library.sha256_hex(b"replacement"),
        backup_dir_label: "repair".into(),
    };
    Ok((0..11)
        .map(|_| library.create_durable_backup(&req))
        .collect::<Result<_, _>>()?)
}

#[test]
fn backups_prune_retains_ten_real_repair_revisions() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let skill = sandbox.write(".agents/skills/repair-fixture/SKILL.md", ORIGINAL)?;
    let backups = backup_revisions(&sandbox)?;
    let directory = sandbox
        .path()
        .join("data/backups/repair/global/repair-fixture");

    // Act
    let first = sandbox.run(&["backups", "prune"])?;
    let second = sandbox.run(&["backups", "prune"])?;
    let retained = backups
        .iter()
        .filter(|id| directory.join(format!("{id}.bak")).exists())
        .count();

    // Assert
    assert_eq!(json_response(&first)?["pruned"], 1);
    assert_eq!(json_response(&second)?["pruned"], 0);
    assert_eq!(retained, 10);
    assert_eq!(fs::read_to_string(skill)?, ORIGINAL);
    Ok(())
}

#[test]
fn session_status_and_explicit_retention_observe_the_same_sqlite_state() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let now = SystemClock.now_ms();
    let old_time = now.saturating_sub(2 * 86_400_000);
    let clock = Arc::new(TestClock(AtomicU64::new(old_time)));
    let db = SqliteStore::open_with_clock(sandbox.path().join("data/state.db"), clock.clone())?;
    let project = sandbox.project().to_string_lossy();
    let scope = ScopeKey::new(project.as_ref(), project.as_ref());
    let old = SessionRef::try_root(HarnessNamespace::Codex, scope.clone(), "old")?;
    let recent = SessionRef::try_root(HarnessNamespace::Codex, scope, "recent")?;
    db.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: old,
        source_id: "old-start".into(),
        event_ts_ms: i64::try_from(old_time)?,
    }))?;
    clock.0.store(now, Ordering::Relaxed);
    db.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: recent,
        source_id: "recent-start".into(),
        event_ts_ms: i64::try_from(now)?,
    }))?;
    let selected = [
        "session",
        "status",
        "--harness",
        "codex",
        "--session",
        "old",
        "--json",
    ];

    // Act
    let before = json_response(&sandbox.run(&selected)?)?;
    let pruned = json_response(&sandbox.run(&["session", "prune", "--older-than-days", "1"])?)?;
    let after = json_response(&sandbox.run(&["session", "status", "--all", "--json"])?)?;

    // Assert
    assert_eq!(before["sessions"][0]["host_session_id"], "old");
    assert_eq!(pruned["pruned"], 1);
    assert_eq!(after["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(after["sessions"][0]["host_session_id"], "recent");
    Ok(())
}

#[test]
fn library_isolate_and_restore_round_trip_native_skill_bytes() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let leaf = sandbox.write("worktree/.codex/skills/native/SKILL.md", ORIGINAL)?;
    let hidden = leaf.with_file_name(".skill-issue-isolated-SKILL.md");
    let base = ["library", "isolate", "codex", "--scope", "project"];
    let plan = json_response(&sandbox.run(&[base.as_slice(), &["--plan"]].concat())?)?;
    let id = plan["plan_id"].as_str().ok_or("Isolation plan ID")?;
    let pre = plan["pre_image_sha256"]
        .as_str()
        .ok_or("Isolation pre-image")?;

    // Act
    let isolated = sandbox.run(
        &[
            base.as_slice(),
            &[
                "--apply",
                "--plan-id",
                id,
                "--expect-sha256",
                pre,
                "--confirm-maintenance",
            ],
        ]
        .concat(),
    )?;
    let absent = !leaf.exists();
    let hidden_bytes = fs::read_to_string(&hidden)?;
    let restore = sandbox.run(&[
        "library",
        "restore",
        "--backup-id",
        id,
        "--confirm-maintenance",
    ])?;

    // Assert
    assert_eq!(json_response(&isolated)?["applied"], true);
    assert!(absent);
    assert_eq!(hidden_bytes, ORIGINAL);
    assert_eq!(json_response(&restore)?["restored"], true);
    assert_eq!(fs::read_to_string(leaf)?, ORIGINAL);
    assert!(!hidden.exists());
    Ok(())
}
