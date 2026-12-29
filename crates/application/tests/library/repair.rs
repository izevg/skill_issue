use skill_issue_application::ApplicationError;
use skill_issue_application::library::{
    RepairDeps, RepairMode, RepairOutcome, RepairRequest, repair_skill,
};
use skill_issue_application::ports::{LibraryFsPort, ReadFileResult};
use skill_issue_domain::safety::{FileImage, GuardedTargetSnapshot, ObjId, ReplacementCapability};

use crate::fixtures::system_fakes::{FsOpEvent, MemoryFs};
use crate::fixtures::{contained_walk, global_root};

fn seed_broken_skill(fs: &MemoryFs) -> String {
    let root_id = ObjId { dev: 1, ino: 1 };
    let file_id = ObjId { dev: 1, ino: 11 };
    let body = "# Plain body without frontmatter\n";
    let sha = fs.sha256_hex(body.as_bytes());
    fs.files.borrow_mut().insert(
        "skills/broken/SKILL.md".into(),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            file_obj_id: file_id,
            observations: contained_walk(root_id, ObjId { dev: 1, ino: 10 }, file_id, "broken"),
            content: body.into(),
            sha256: sha.clone(),
            total_bytes: u64::try_from(body.len()).unwrap_or(0),
        },
    );
    fs.targets.borrow_mut().insert(
        "skills/broken/SKILL.md".into(),
        (
            GuardedTargetSnapshot {
                parent_dir_identity: ObjId { dev: 1, ino: 10 },
                image: FileImage::Present {
                    identity: file_id,
                    sha256: sha.clone(),
                },
            },
            ReplacementCapability::Conditional,
        ),
    );
    sha
}

fn repair_req(
    plan_id: Option<String>,
    expected_sha256: Option<String>,
    mode: RepairMode,
) -> RepairRequest {
    RepairRequest {
        root: global_root(),
        skill_id: "broken".into(),
        rel_path: "skills/broken/SKILL.md".into(),
        dir_slug: "broken".into(),
        plan_id,
        expected_sha256,
        mode,
    }
}

fn plan_broken_skill(fs: &MemoryFs) -> Result<(String, String, String), String> {
    let deps = RepairDeps { fs };
    let out = repair_skill(&deps, &repair_req(None, None, RepairMode::DryRun))
        .map_err(|e| e.to_string())?;
    let RepairOutcome::Planned {
        plan_id,
        pre_image_sha256,
        post_image_sha256,
        ..
    } = out
    else {
        return Err(format!("expected Planned, got {out:?}"));
    };
    Ok((plan_id, pre_image_sha256, post_image_sha256))
}

#[test]
fn repair_dry_run_never_writes_files() -> Result<(), String> {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    let (plan_id, pre_sha, post_sha) = plan_broken_skill(&fs)?;

    assert!(!plan_id.is_empty());
    assert_ne!(pre_sha, post_sha);
    assert!(fs.events.borrow().is_empty());
    Ok(())
}

#[test]
fn repair_apply_requires_plan_id_and_expected_pre_image() -> Result<(), String> {
    let fs = MemoryFs::default();
    let pre_sha = seed_broken_skill(&fs);
    let deps = RepairDeps { fs: &fs };

    let no_plan = repair_skill(&deps, &repair_req(None, Some(pre_sha), RepairMode::Apply));
    let no_sha = repair_skill(
        &deps,
        &repair_req(Some("plan-x".into()), None, RepairMode::Apply),
    );

    assert!(matches!(no_plan, Err(ApplicationError::InvalidArgs(_))));
    assert!(matches!(no_sha, Err(ApplicationError::PreImageMismatch(_))));
    assert!(fs.events.borrow().is_empty());
    Ok(())
}

#[test]
fn repair_apply_rejects_changed_target_between_read_and_probe() -> Result<(), String> {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    let (plan_id, pre_sha, _) = plan_broken_skill(&fs)?;
    fs.targets.borrow_mut().insert(
        "skills/broken/SKILL.md".into(),
        (
            GuardedTargetSnapshot {
                parent_dir_identity: ObjId { dev: 1, ino: 10 },
                image: FileImage::Present {
                    identity: ObjId { dev: 1, ino: 11 },
                    sha256: "sha256:drifted".into(),
                },
            },
            ReplacementCapability::Conditional,
        ),
    );
    let deps = RepairDeps { fs: &fs };

    let res = repair_skill(
        &deps,
        &repair_req(Some(plan_id), Some(pre_sha), RepairMode::Apply),
    );

    assert!(matches!(
        res,
        Err(ApplicationError::PreImageMismatch(_))
            | Err(ApplicationError::ContainmentDenied { .. })
    ));
    assert!(fs.events.borrow().is_empty());
    Ok(())
}

#[test]
fn repair_apply_records_backup_then_replace_with_computed_post_sha() -> Result<(), String> {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    let (plan_id, pre_sha, post_sha) = plan_broken_skill(&fs)?;
    let deps = RepairDeps { fs: &fs };

    let out = repair_skill(
        &deps,
        &repair_req(Some(plan_id.clone()), Some(pre_sha), RepairMode::Apply),
    )
    .map_err(|e| e.to_string())?;

    let RepairOutcome::Applied {
        backup_id,
        post_image_sha256,
        ..
    } = out
    else {
        return Err(format!("expected Applied, got {out:?}"));
    };
    assert_eq!(post_image_sha256, post_sha);
    assert_eq!(
        *fs.events.borrow(),
        vec![
            FsOpEvent::Backup(backup_id.clone()),
            FsOpEvent::Replace {
                plan_id,
                backup_id,
                post_sha256: post_sha,
            },
        ]
    );
    Ok(())
}

#[test]
fn repair_apply_backup_failure_aborts_replace() -> Result<(), String> {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    let (plan_id, pre_sha, _) = plan_broken_skill(&fs)?;
    *fs.fail_backup.borrow_mut() = true;
    let deps = RepairDeps { fs: &fs };

    let res = repair_skill(
        &deps,
        &repair_req(Some(plan_id), Some(pre_sha), RepairMode::Apply),
    );

    assert!(matches!(res, Err(ApplicationError::IoError(_))));
    assert!(fs.events.borrow().is_empty());
    Ok(())
}
