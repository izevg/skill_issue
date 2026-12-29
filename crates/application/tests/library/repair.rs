use skill_issue_application::library::{
    RepairDeps, RepairMode, RepairOutcome, RepairRequest, repair_skill,
};
use skill_issue_application::ports::ReadFileResult;
use skill_issue_domain::safety::{FileImage, GuardedTargetSnapshot, ObjId, ReplacementCapability};

use crate::fixtures::system_fakes::MemoryFs;
use crate::fixtures::{contained_walk, global_root};

fn seed_broken_skill(fs: &MemoryFs) -> String {
    let root_id = ObjId { dev: 1, ino: 1 };
    let sha = "sha256:pre-1".to_string();
    fs.files.borrow_mut().insert(
        "skills/broken/SKILL.md".into(),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            observations: contained_walk(
                root_id,
                ObjId { dev: 1, ino: 10 },
                ObjId { dev: 1, ino: 11 },
                "broken",
            ),
            content: "# Plain body without frontmatter\n".into(),
            sha256: sha.clone(),
            total_bytes: 33,
        },
    );
    fs.targets.borrow_mut().insert(
        "skills/broken/SKILL.md".into(),
        (
            GuardedTargetSnapshot {
                parent_dir_identity: ObjId { dev: 1, ino: 10 },
                image: FileImage::Present {
                    identity: ObjId { dev: 1, ino: 11 },
                    sha256: sha.clone(),
                },
            },
            ReplacementCapability::Conditional,
        ),
    );
    sha
}

#[test]
fn repair_dry_run_never_writes_files() -> Result<(), String> {
    let fs = MemoryFs::default();
    let pre_sha = seed_broken_skill(&fs);
    assert!(!pre_sha.is_empty());
    let deps = RepairDeps { fs: &fs };

    let out = repair_skill(
        &deps,
        &RepairRequest {
            root: global_root(),
            skill_id: "broken".into(),
            rel_path: "skills/broken/SKILL.md".into(),
            dir_slug: "broken".into(),
            expected_sha256: None,
            mode: RepairMode::DryRun,
        },
    )
    .map_err(|e| e.to_string())?;

    assert!(matches!(out, RepairOutcome::Planned { .. }));
    assert!(fs.repair_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn repair_apply_writes_backup_before_guarded_surgical_write() -> Result<(), String> {
    let fs = MemoryFs::default();
    let pre_sha = seed_broken_skill(&fs);
    let deps = RepairDeps { fs: &fs };

    let out = repair_skill(
        &deps,
        &RepairRequest {
            root: global_root(),
            skill_id: "broken".into(),
            rel_path: "skills/broken/SKILL.md".into(),
            dir_slug: "broken".into(),
            expected_sha256: Some(pre_sha),
            mode: RepairMode::Apply,
        },
    )
    .map_err(|e| e.to_string())?;

    assert!(matches!(out, RepairOutcome::Applied { .. }));
    assert!(*fs.backup_written_before_apply.borrow());
    assert_eq!(fs.repair_calls.borrow().len(), 1);
    Ok(())
}
