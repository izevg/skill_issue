use std::{error::Error, fs, path::Path};

#[path = "config_fs/application.rs"]
mod application;
#[path = "config_fs/guards.rs"]
mod guards;
#[path = "config_fs/overlay/mod.rs"]
mod overlay;
#[path = "config_fs/scoped_repair.rs"]
mod scoped_repair;

use skill_issue_adapters::{config::CentralConfig, library_fs::ContainedLibraryFs};
use skill_issue_application::{
    ApplicationError,
    ports::{
        BackupCreateRequest, ConfigPort, GuardedReplaceRequest, LibraryFsPort, RootKind,
        ScopedSkillRoot, SkillFileTarget,
    },
};
use skill_issue_domain::{
    governor::InvocationProfile,
    safety::{FileImage, PatchOutcome, WalkOutcome, walk_observations},
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn central(dir: &Path, text: &str) -> TestResult<CentralConfig> {
    let config = dir.join("config.toml");
    fs::write(&config, text)?;
    Ok(CentralConfig::new(config))
}

#[test]
fn global_skill_root_readiness_requires_an_agents_directory() -> TestResult {
    // Arrange
    let home = tempfile::tempdir()?;
    let missing = home.path().join("missing");
    let file = home.path().join("file");
    let directory = home.path().join("directory");
    fs::create_dir(&missing)?;
    fs::create_dir(&file)?;
    fs::write(file.join(".agents"), b"not a directory")?;
    fs::create_dir_all(directory.join(".agents"))?;
    let config = central(home.path(), "")?;
    let homes = [missing, file, directory];

    // Act
    let [missing, file, directory] = homes.map(|path| {
        config
            .clone()
            .with_operator_home(path)
            .global_skill_root_present()
    });
    let readiness = [missing?, file?, directory?];

    // Assert
    assert_eq!(readiness, [false, false, true]);
    Ok(())
}

#[test]
fn canonical_project_table_tightens_a_global_limit() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    let absolute = dunce::canonicalize(&repo)?;
    let path = serde_json::to_string(&absolute)?;
    let config = central(
        root.path(),
        &format!(
            "[scorer.invocation]\nmax_posts_per_turn = \"unlimited\"\n[projects.{path}.scorer.invocation]\nprofile = \"pull-only\"\nmax_posts_per_turn = 2\n"
        ),
    )?;
    // Act
    let base = config.load_global_config()?;
    let project = config
        .load_project_override(repo.to_str().ok_or("Non-UTF-8 fixture path")?)?
        .ok_or("Missing project override")?;
    let effective = base.invocation.tighten_for_project(&project)?;
    let allows = (
        effective.max_posts_per_turn.allows(1),
        effective.max_posts_per_turn.allows(2),
    );
    // Assert
    assert_eq!(effective.profile, InvocationProfile::PullOnly);
    assert_eq!(allows, (true, false));
    Ok(())
}

#[test]
fn project_cannot_request_an_unlimited_budget() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    let path = serde_json::to_string(&dunce::canonicalize(root.path())?)?;
    let config = central(
        root.path(),
        &format!("[projects.{path}.scorer.invocation]\nmax_posts_per_turn = \"unlimited\"\n"),
    )?;
    // Act
    let result = config.load_global_config();
    // Assert
    assert!(matches!(result, Err(ApplicationError::Domain(_))));
    Ok(())
}

#[test]
fn project_cannot_override_the_global_updater() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    let path = serde_json::to_string(&dunce::canonicalize(root.path())?)?;
    let config = central(
        root.path(),
        &format!("[projects.{path}.update]\ncheck = false\n"),
    )?;
    // Act
    let result = config.load_global_config();
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[test]
fn project_lookup_uses_only_the_central_file() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    fs::write(repo.join("config.toml"), "this is intentionally invalid")?;
    let config = central(root.path(), "[update]\nauto = false\n")?;
    // Act
    let base = config.load_global_config()?;
    let project = config.load_project_override(repo.to_str().ok_or("Non-UTF-8 fixture path")?)?;
    // Assert
    assert!(!base.update_auto);
    assert_eq!(project, None);
    Ok(())
}

#[test]
fn an_injected_path_inside_a_project_repository_is_refused() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join(".git"))?;
    let config = central(root.path(), "[update]\ncheck = false\n")?;
    // Act
    let result = config.load_global_config();
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

struct Library {
    home: tempfile::TempDir,
    root: ScopedSkillRoot,
    adapter: ContainedLibraryFs,
}

fn library() -> TestResult<Library> {
    let home = tempfile::tempdir()?;
    let agents = home.path().join(".agents");
    fs::create_dir_all(agents.join("skills/format/references"))?;
    fs::write(
        agents.join("skills/format/SKILL.md"),
        "---\nname: format\ndescription: Format tables\n---\nInstructions\n",
    )?;
    fs::write(agents.join("skills/format/references/guide.md"), "Guide\n")?;
    let root = ScopedSkillRoot {
        scope_root_id: "global".into(),
        scope_kind: RootKind::Global,
        project_key: None,
        priority: 10,
        root_path: agents.to_str().ok_or("Non-UTF-8 fixture path")?.into(),
        portable_namespace: Some("global".into()),
    };
    let adapter = ContainedLibraryFs::new([root.clone()], home.path().join("data/backups"))?
        .with_cache_dir(home.path().join("cache"))?;
    Ok(Library {
        home,
        root,
        adapter,
    })
}

#[test]
fn scan_attests_the_file_and_indexes_the_resource_manifest() -> TestResult {
    // Arrange
    let lib = library()?;
    // Act
    let files = lib.adapter.scan_root(&lib.root)?;
    let found = files.first().ok_or("Expected scanned skill")?;
    let walk = walk_observations(
        found.root_obj_id,
        &found.root_name,
        &found.rel_path,
        &found.observations,
    );
    // Assert
    assert_eq!(files.len(), 1);
    assert_eq!(found.rel_path, "skills/format/SKILL.md");
    assert_eq!(found.resources[0].rel_path, "references/guide.md");
    assert!(
        matches!(walk, WalkOutcome::Ok { identity } if identity.file_handle == found.file_obj_id)
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn resource_cannot_link_to_a_sibling_skill_directory() -> TestResult {
    // Arrange
    use skill_issue_application::ports::SkillResourceReadRequest;
    use std::os::unix::fs::symlink;
    let lib = library()?;
    let agents = Path::new(&lib.root.root_path);
    fs::create_dir(agents.join("skills/sibling"))?;
    fs::write(agents.join("skills/sibling/private.md"), "Private")?;
    symlink(
        "../sibling/private.md",
        agents.join("skills/format/reference.md"),
    )?;
    let raw = lib
        .adapter
        .read_contained_file(&lib.root, "skills/format/SKILL.md")?;
    let parent = raw
        .observations
        .last()
        .ok_or("Missing file observation")?
        .parent_id;
    let request = SkillResourceReadRequest {
        root: lib.root,
        skill_dir_rel_path: "skills/format".into(),
        skill_dir_id: parent,
        resource_rel_path: "reference.md".into(),
    };
    // Act
    let attempted = lib.adapter.read_skill_resource_file(&request);
    // Assert
    assert!(matches!(
        attempted,
        Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            ..
        })
    ));
    Ok(())
}

#[test]
#[cfg(unix)]
fn recursive_symlink_is_rejected_by_object_identity() -> TestResult {
    // Arrange
    use std::os::unix::fs::symlink;
    let lib = library()?;
    symlink("cycle", Path::new(&lib.root.root_path).join("cycle"))?;
    // Act
    let attempted = lib.adapter.read_contained_file(&lib.root, "cycle");
    // Assert
    assert!(matches!(
        attempted,
        Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_LOOP",
            ..
        })
    ));
    Ok(())
}

#[test]
fn named_component_depth_is_bounded() -> TestResult {
    // Arrange
    let lib = library()?;
    let directory = vec!["deep"; 33].join("/");
    fs::create_dir_all(Path::new(&lib.root.root_path).join(&directory))?;
    // Act
    let attempted = lib
        .adapter
        .read_contained_file(&lib.root, &format!("{directory}/SKILL.md"));
    // Assert
    assert!(matches!(
        attempted,
        Err(ApplicationError::ContainmentDenied {
            code: "DEPTH_EXCEEDED",
            ..
        })
    ));
    Ok(())
}

fn repair_request(lib: &Library) -> TestResult<GuardedReplaceRequest> {
    prepare_repair(lib, |text| {
        text.replace("Format tables", "Format spreadsheet tables")
    })
}

fn prepare_repair(
    lib: &Library,
    proposed: impl FnOnce(&str) -> String,
) -> TestResult<GuardedReplaceRequest> {
    let path = "skills/format/SKILL.md";
    let target = SkillFileTarget {
        scope_root_id: "global".into(),
        skill_id: "format".into(),
        target_rel_path: path.into(),
    };
    let read = lib.adapter.read_contained_file(&lib.root, path)?;
    let (before, _) = lib.adapter.probe_target("global", "format", path)?;
    let content = proposed(&read.content);
    let post_hash = lib.adapter.sha256_hex(content.as_bytes());
    let backup_id = lib.adapter.create_durable_backup(&BackupCreateRequest {
        target: target.clone(),
        original_content: read.content,
        pre_image_sha256: read.sha256,
        post_image_sha256: post_hash.clone(),
        backup_dir_label: "repair".into(),
    })?;
    let mut after = before.clone();
    let FileImage::Present { sha256, .. } = &mut after.image else {
        return Err("Missing file image".into());
    };
    *sha256 = post_hash;
    Ok(GuardedReplaceRequest {
        plan_id: "approved-repair".into(),
        backup_id,
        target,
        expected_pre: before,
        expected_post: after,
        proposed_content: content,
    })
}

#[test]
fn guarded_replacement_keeps_the_original_under_durable_backups() -> TestResult {
    // Arrange
    let lib = library()?;
    let req = repair_request(&lib)?;
    let backup = lib
        .home
        .path()
        .join("data/backups/repair/global/format")
        .join(format!("{}.bak", req.backup_id));
    let pre = lib
        .adapter
        .read_contained_file(&lib.root, &req.target.target_rel_path)?;
    // Act
    let status = lib.adapter.apply_guarded_replacement(&req)?;
    let current = lib
        .adapter
        .read_contained_file(&lib.root, &req.target.target_rel_path)?;
    let backed_up = fs::read_to_string(backup)?;
    // Assert
    assert_eq!(status, PatchOutcome::Applied);
    assert_eq!(current.content, req.proposed_content);
    assert_eq!(backed_up, pre.content);
    Ok(())
}

#[test]
fn guarded_replacement_declines_changed_preimage() -> TestResult {
    // Arrange
    let lib = library()?;
    let req = repair_request(&lib)?;
    let edited = Path::new(&lib.root.root_path).join(&req.target.target_rel_path);
    fs::write(&edited, "Concurrent edit")?;
    // Act
    let result = lib.adapter.apply_guarded_replacement(&req)?;
    let live = fs::read_to_string(&edited)?;
    // Assert
    assert_eq!(result, PatchOutcome::PreImageMismatch);
    assert_eq!(live, "Concurrent edit");
    Ok(())
}
