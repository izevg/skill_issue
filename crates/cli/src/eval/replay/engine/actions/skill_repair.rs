use std::{collections::BTreeMap, path::Path};

use serde_json::Value;
use skill_issue_application::{
    ApplicationError,
    admin::replay::valid_replay_skill_name,
    library::RepairRequest,
    ports::{
        BackupCreateRequest, GuardedReplaceRequest, LibraryFsPort, ScopedSkillRoot, SkillFileTarget,
    },
};
use skill_issue_domain::safety::{
    FileImage, GuardedTargetSnapshot, PatchOutcome, SkillIssueCode, parse_and_validate_skill_md,
};

use crate::output::Failure;

use super::{
    super::{super::super::fixtures::text, data::to_fixture_path},
    Engine, verify,
};

pub(super) fn approve(
    engine: &Engine<'_>,
    request: &RepairRequest,
    payload: &Value,
) -> Result<(), Failure> {
    let original = text(payload, "backup_bytes")?;
    let approved = text(payload, "after_bytes")?;
    verify(original, &payload["backup_sha256"])?;
    verify(approved, &payload["after_sha256"])?;
    let target = SkillFileTarget {
        scope_root_id: request.root.scope_root_id.clone(),
        skill_id: request.skill_id.clone(),
        target_rel_path: request.rel_path.clone(),
    };
    let staged = stage(engine, &target, original, approved, &request.dir_slug)?;
    if engine.fs.apply_guarded_replacement(&staged)? != PatchOutcome::Applied {
        return Err(Failure::new(
            6,
            "GUARDED_WRITE_REQUIRED",
            "Fixture repair did not commit",
        ));
    }
    Ok(())
}

fn stage(
    engine: &Engine<'_>,
    target: &SkillFileTarget,
    original: &str,
    approved: &str,
    slug: &str,
) -> Result<GuardedReplaceRequest, Failure> {
    if !parse_and_validate_skill_md(approved, slug).recommendable {
        return Err(Failure::usage("Approved fixture repair does not validate"));
    }
    let (expected_pre, _) = engine.fs.probe_target(
        &target.scope_root_id,
        &target.skill_id,
        &target.target_rel_path,
    )?;
    let old = engine.fs.sha256_hex(original.as_bytes());
    let new = engine.fs.sha256_hex(approved.as_bytes());
    let FileImage::Present { identity, sha256 } = &expected_pre.image else {
        return Err(mismatch());
    };
    if *sha256 != old {
        return Err(mismatch());
    }
    let expected_post = GuardedTargetSnapshot {
        parent_dir_identity: expected_pre.parent_dir_identity,
        image: FileImage::Present {
            identity: *identity,
            sha256: new.clone(),
        },
    };
    let backup_id = engine.fs.create_durable_backup(&BackupCreateRequest {
        target: target.clone(),
        original_content: original.into(),
        pre_image_sha256: old,
        post_image_sha256: new.clone(),
        backup_dir_label: "repair".into(),
    })?;
    Ok(GuardedReplaceRequest {
        target: target.clone(),
        backup_id,
        plan_id: format!("replay-approved:{new}").into(),
        expected_pre,
        expected_post,
        proposed_content: approved.into(),
    })
}

fn mismatch() -> Failure {
    Failure::new(
        6,
        "PRE_IMAGE_MISMATCH",
        "Approved replay repair pre-image changed",
    )
}

pub(super) fn catalog_diagnostics(
    engine: &Engine<'_>,
) -> Result<(Vec<&'static str>, Vec<String>), Failure> {
    let mut diagnostic = Vec::new();
    for issue in engine.store.list_skill_issues(None)? {
        if let Some(code) = issue_name(issue.code, &issue.message) {
            diagnostic.push(code);
        }
    }
    let mut roots = BTreeMap::<String, Vec<String>>::new();
    for root in &engine.roots {
        inspect_root(engine, root, &mut roots, &mut diagnostic)?;
    }
    let mut overlaps: Vec<_> = roots
        .into_values()
        .filter(|paths| paths.len() > 1)
        .flatten()
        .collect();
    overlaps.sort_unstable();
    if !overlaps.is_empty() {
        diagnostic.push("name_conflict");
    }
    Ok((diagnostic, overlaps))
}

fn inspect_root(
    engine: &Engine<'_>,
    root: &ScopedSkillRoot,
    paths: &mut BTreeMap<String, Vec<String>>,
    containment: &mut Vec<&'static str>,
) -> Result<(), Failure> {
    for file in engine.fs.scan_root(root)? {
        let public = to_fixture_path(
            &engine.base,
            &Path::new(&root.root_path).join(&file.rel_path),
        )?;
        let report = parse_and_validate_skill_md(&file.content, &file.dir_slug);
        if report
            .frontmatter
            .and_then(|fields| fields.name)
            .is_some_and(|name| !valid_replay_skill_name(&name))
        {
            containment.push("invalid_name");
        }
        paths.entry(report.resolved_id).or_default().push(public);
    }
    for path in engine
        .skill_paths
        .values()
        .filter(|path| path.starts_with(&root.root_path))
    {
        if let Some(diagnostic) = inspect_containment(engine, root, path)? {
            containment.push(diagnostic);
        }
    }
    Ok(())
}

fn inspect_containment(
    engine: &Engine<'_>,
    root: &ScopedSkillRoot,
    path: &Path,
) -> Result<Option<&'static str>, Failure> {
    let rel = path.strip_prefix(&root.root_path).map_err(|_| mismatch())?;
    match engine.fs.read_contained_file(root, &rel.to_string_lossy()) {
        Ok(_) => Ok(None),
        Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_LOOP",
            ..
        }) => Ok(Some("symlink_cycle")),
        Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE" | "PATH_TRAVERSAL",
            ..
        }) => Ok(Some("path_traversal_blocked")),
        Err(error) => Err(error.into()),
    }
}

fn issue_name(code: SkillIssueCode, message: &str) -> Option<&'static str> {
    match code {
        SkillIssueCode::InvalidFrontmatter if message.contains("delimit") => {
            Some("missing_frontmatter")
        }
        SkillIssueCode::InvalidSkillId => Some("invalid_name"),
        SkillIssueCode::MissingDescription => Some("empty_description"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{TestResult, engine, fixture, require};

    #[test]
    fn catalog_scan_does_not_label_valid_skill_names_invalid() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let engine = engine(dir.path(), &row)?;

        // Act
        let diagnostics = require(catalog_diagnostics(&engine))?;

        // Assert
        assert_eq!(diagnostics, (vec![], vec![]));
        Ok(())
    }

    #[test]
    fn catalog_diagnostics_distinguish_delimiters_from_malformed_frontmatter() {
        // Arrange
        let diagnoses = [
            (SkillIssueCode::InvalidFrontmatter, "invalid YAML mapping"),
            (SkillIssueCode::InvalidFrontmatter, "missing delimiters"),
            (
                SkillIssueCode::InvalidSkillId,
                "contains disallowed characters",
            ),
        ];

        // Act
        let labels = diagnoses.map(|(kind, detail)| issue_name(kind, detail));

        // Assert
        assert_eq!(
            labels,
            [None, Some("missing_frontmatter"), Some("invalid_name")]
        );
    }
}
