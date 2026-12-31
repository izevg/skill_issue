use std::{
    fs,
    path::{Path, PathBuf},
};

use skill_issue_adapters::library_fs::prune_backups;
use skill_issue_application::{
    library::{
        RepairDeps, RepairMode, RepairOutcome, RepairRequest, SkillRepairPlan, plan_skill_repair,
        repair_skill,
    },
    ports::{BackupCreateRequest, LibraryFsPort},
};

use super::{Library, TestResult, library};

const SKILL_ID: &str = "public-id";
const REL_PATH: &str = "custom-dir/SKILL.md";
const BODY: &str = "# Private instructions\nBody bytes\r\n";
const ORIGINAL: &str = "---\r\nid: public-id\r\ndescription: Format tables\r\n---\r\n# Private instructions\nBody bytes\r\n";

fn custom_skill(lib: &Library) -> TestResult<PathBuf> {
    let path = Path::new(&lib.root.root_path).join(REL_PATH);
    fs::create_dir(path.parent().ok_or("Missing skill directory")?)?;
    fs::write(&path, ORIGINAL)?;
    Ok(path)
}

fn proposed(lib: &Library) -> TestResult<SkillRepairPlan> {
    Ok(
        plan_skill_repair(&RepairDeps { fs: &lib.adapter }, &lib.root, SKILL_ID)?
            .ok_or("Expected a repair preview")?,
    )
}

#[test]
fn canonical_repair_preview_exposes_only_the_frontmatter_diff() -> TestResult {
    // Arrange
    let lib = library()?;
    let path = custom_skill(&lib)?;
    let expected_path = dunce::canonicalize(path)?;

    // Act
    let plan = proposed(&lib)?;
    let unchanged = fs::read_to_string(&expected_path)?;
    let pre_hash = lib.adapter.sha256_hex(ORIGINAL.as_bytes());
    let post_hash = lib.adapter.sha256_hex(plan.proposed_content.as_bytes());

    // Assert
    assert_eq!(Path::new(&plan.canonical_target_path), expected_path);
    assert_eq!(plan.target.skill_id, SKILL_ID);
    assert_eq!(plan.target.target_rel_path, REL_PATH);
    assert_eq!(
        plan.frontmatter_diff,
        concat!(
            "--- a/custom-dir/SKILL.md\n+++ b/custom-dir/SKILL.md\n@@ -1,4 +1,5 @@\n",
            "----\r\n-id: public-id\r\n-description: Format tables\r\n----\r\n",
            "+---\r\n+id: public-id\r\n+description: Format tables\r\n+name: \"custom-dir\"\r\n+---\r\n",
        )
    );
    assert!(plan.proposed_content.ends_with(BODY));
    assert_eq!(plan.pre_image_sha256, pre_hash);
    assert_eq!(plan.post_image_sha256, post_hash);
    assert_eq!(unchanged, ORIGINAL);
    Ok(())
}

fn apply(lib: &Library, plan: &SkillRepairPlan) -> TestResult<String> {
    let outcome = repair_skill(
        &RepairDeps { fs: &lib.adapter },
        &RepairRequest {
            root: lib.root.clone(),
            skill_id: SKILL_ID.into(),
            rel_path: "public-id/SKILL.md".into(),
            dir_slug: SKILL_ID.into(),
            plan_id: Some(plan.plan_id.clone()),
            expected_sha256: Some(plan.pre_image_sha256.clone()),
            mode: RepairMode::Apply,
            keyword_edit: None,
        },
    )?;
    match outcome {
        RepairOutcome::Applied { backup_id, .. } => Ok(backup_id),
        _ => Err("Expected a guarded replacement".into()),
    }
}

#[test]
fn scoped_repair_round_trip_restores_the_original_file_from_its_backup() -> TestResult {
    // Arrange
    let lib = library()?;
    let path = custom_skill(&lib)?;
    let plan = proposed(&lib)?;
    let backup_dir = lib.home.path().join("data/backups/repair/global/public-id");
    let unresolved = skill_issue_application::ports::SkillFileTarget {
        target_rel_path: "public-id/SKILL.md".into(),
        ..plan.target.clone()
    };
    let skill_dir = path.parent().ok_or("Missing skill directory")?;

    // Act
    let backup = apply(&lib, &plan)?;
    let repaired = fs::read_to_string(&path)?;
    let after_apply = fs::read_dir(skill_dir)?
        .collect::<Result<Vec<_>, _>>()?
        .len();
    let backup_bytes = fs::read_to_string(backup_dir.join(format!("{backup}.bak")))?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(backup_dir.join(format!("{backup}.meta.json")))?)?;
    let preview = lib
        .adapter
        .rollback_repair(&unresolved, None, false)?
        .ok_or("Missing rollback preview")?;
    let rollback = lib
        .adapter
        .rollback_repair(&unresolved, Some(&preview.backup_id), true)?
        .ok_or("Missing guarded rollback")?;
    let restored = fs::read_to_string(&path)?;
    let after_rollback = fs::read_dir(skill_dir)?
        .collect::<Result<Vec<_>, _>>()?
        .len();

    // Assert
    assert_eq!(repaired, plan.proposed_content);
    assert_eq!(manifest["skill_id"], SKILL_ID);
    assert_eq!(manifest["target_rel_path"], REL_PATH);
    assert_eq!(manifest["canonical_path"], plan.canonical_target_path);
    assert_eq!(backup_bytes, ORIGINAL);
    assert_eq!(rollback.backup_id, backup);
    assert!(!preview.applied);
    assert!(rollback.applied);
    assert_eq!(restored, ORIGINAL);
    assert_eq!((after_apply, after_rollback), (1, 1));
    Ok(())
}

#[test]
fn portable_retention_keeps_ten_complete_revisions_of_a_scoped_target() -> TestResult {
    // Arrange
    let lib = library()?;
    custom_skill(&lib)?;
    let plan = proposed(&lib)?;
    let root = lib.home.path().join("data/backups");
    let cache = lib.home.path().join("cache");
    let folder = root.join("repair/global/public-id");
    let request = BackupCreateRequest {
        target: plan.target,
        original_content: ORIGINAL.into(),
        pre_image_sha256: plan.pre_image_sha256,
        post_image_sha256: plan.post_image_sha256,
        backup_dir_label: "repair".into(),
    };
    let revisions = [(); 11].map(|()| lib.adapter.create_durable_backup(&request));
    let ids = revisions.into_iter().collect::<Result<Vec<_>, _>>()?;

    // Act
    let removed = prune_backups(&root, &cache)?;
    let pairs = ids
        .iter()
        .map(|id| {
            (
                folder.join(format!("{id}.bak")).exists(),
                folder.join(format!("{id}.meta.json")).exists(),
            )
        })
        .collect::<Vec<_>>();
    let retained = pairs
        .iter()
        .filter(|&&(bytes, manifest)| bytes && manifest)
        .count();
    let pruned = pairs
        .iter()
        .filter(|&&(bytes, manifest)| !bytes && !manifest)
        .count();

    // Assert
    assert_eq!((removed, retained, pruned), (1, 10, 1));
    Ok(())
}
