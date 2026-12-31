use skill_issue_application::ApplicationError;
use skill_issue_application::library::{
    RepairDeps, RepairMode, RepairOutcome, RepairRequest, repair_skill,
};
use skill_issue_application::ports::{LibraryFsPort, ReadFileResult, RepairPlanId};
use skill_issue_domain::safety::{FileImage, GuardedTargetSnapshot, ObjId, ReplacementCapability};

use crate::fixtures::system_fakes::{FsOpEvent, MemoryFs};
use crate::fixtures::{contained_walk, global_root};

const PRE_SHA: &str = "dbefeff471417779661da0b5a0a5b0d387ae946a8f573c9a59de1dc6318f2443";
const POST_SHA: &str = "f25d60b65556349a5fe6e40ffa2fb57408d0a31d4bee5a66011d417ec71fa71a";
const PLAN_ID: &str = "3a72ef626dea634940ae5a2bdff9160eec173882eb7a29c7090553222c746ef8";
const REPAIRED: &str =
    "---\nname: \"broken\"\ndescription: \"\"\n---\n# Plain body without frontmatter\n";

mod planning;

fn seed_broken_skill(fs: &MemoryFs) -> String {
    let root_id = ObjId { dev: 1, ino: 1 };
    let file_id = ObjId { dev: 1, ino: 11 };
    let body = "# Plain body without frontmatter\n";
    let plan_preimage = format!(
        "skill-repair-v2:1:11:6:global6:broken40:/home/dev/.agents/skills/broken/SKILL.md22:skills/broken/SKILL.md64:{PRE_SHA}64:{POST_SHA}"
    );
    fs.set_digest(body.as_bytes(), PRE_SHA);
    fs.set_digest(REPAIRED.as_bytes(), POST_SHA);
    fs.set_digest(plan_preimage.into_bytes(), PLAN_ID);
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
    plan_id: Option<RepairPlanId>,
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
        keyword_edit: None,
    }
}

fn approved_request() -> RepairRequest {
    repair_req(
        Some(PLAN_ID.into()),
        Some(PRE_SHA.into()),
        RepairMode::Apply,
    )
}

#[test]
fn repair_dry_run_never_writes_files() {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    let deps = RepairDeps { fs: &fs };

    let outcome = repair_skill(&deps, &repair_req(None, None, RepairMode::DryRun));

    assert_eq!(
        outcome,
        Ok(RepairOutcome::Planned {
            plan_id: PLAN_ID.into(),
            pre_image_sha256: PRE_SHA.into(),
            post_image_sha256: POST_SHA.into(),
            proposed_content: REPAIRED.into(),
        })
    );
    assert!(fs.events.borrow().is_empty());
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
fn repair_apply_rejects_changed_target_between_read_and_probe() {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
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

    let res = repair_skill(&deps, &approved_request());

    assert!(matches!(
        res,
        Err(ApplicationError::PreImageMismatch(_))
            | Err(ApplicationError::ContainmentDenied { .. })
    ));
    assert!(fs.events.borrow().is_empty());
}

#[test]
fn repair_apply_records_backup_then_replace_with_computed_post_sha() -> Result<(), String> {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    let deps = RepairDeps { fs: &fs };

    let out = repair_skill(&deps, &approved_request()).map_err(|e| e.to_string())?;
    let read_back = fs
        .read_contained_file(&global_root(), "skills/broken/SKILL.md")
        .map_err(|err| err.to_string())?;

    assert_eq!(
        out,
        RepairOutcome::Applied {
            plan_id: PLAN_ID.into(),
            backup_id: "bkp-repair".into(),
            pre_image_sha256: PRE_SHA.into(),
            post_image_sha256: POST_SHA.into(),
        }
    );
    assert_eq!(
        *fs.events.borrow(),
        vec![
            FsOpEvent::Backup("bkp-repair".into()),
            FsOpEvent::Replace {
                plan_id: PLAN_ID.into(),
                backup_id: "bkp-repair".into(),
                post_sha256: POST_SHA.into(),
            },
        ]
    );
    assert_eq!(read_back.content, REPAIRED);
    assert_eq!(fs.sha256_hex(read_back.content.as_bytes()), POST_SHA);
    Ok(())
}

#[test]
fn repair_apply_backup_failure_aborts_replace() {
    let fs = MemoryFs::default();
    let _seeded = seed_broken_skill(&fs);
    *fs.fail_backup.borrow_mut() = true;
    let deps = RepairDeps { fs: &fs };

    let res = repair_skill(&deps, &approved_request());

    assert!(matches!(res, Err(ApplicationError::IoError(_))));
    assert!(fs.events.borrow().is_empty());
}

#[test]
fn audit_repair_apply_rejects_unapproved_plan() {
    let fs = MemoryFs::default();
    let pre_sha = seed_broken_skill(&fs);
    let deps = RepairDeps { fs: &fs };
    let request = repair_req(
        Some("unapproved-plan".into()),
        Some(pre_sha),
        RepairMode::Apply,
    );

    let outcome = repair_skill(&deps, &request);

    assert!(matches!(outcome, Err(ApplicationError::InvalidArgs(_))));
    assert!(fs.events.borrow().is_empty());
}
