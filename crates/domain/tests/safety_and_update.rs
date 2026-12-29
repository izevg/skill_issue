//! Formal-correspondence tests for `safety` (`THM-PATH-*`, `THM-PATCH-*`) and `update`.

use std::path::Path;

use skill_issue_domain::DomainError;
use skill_issue_domain::safety::patch::verify_guarded_replace;
use skill_issue_domain::safety::{
    Doc, Entry, OwnershipKeyedPatch, PatchOutcome, PatchPlan, ScopedEntry, SkillIssueCode,
    WalkOutcome, apply_patch, check_contained_walk, is_path_under, parse_and_validate_skill_md,
    plan_patch, remove_patch, validate_relative_path,
};
use skill_issue_domain::update::{
    ArchiveKind, Decision, Policy, Target, UpdateState, Version, VersionError, checksum_of, decide,
    managed_by,
};

fn test_patch() -> Result<OwnershipKeyedPatch, DomainError> {
    plan_patch(
        vec!["hooks".to_string()],
        vec![Entry {
            key: "skill-issue".to_string(),
            payload: "cmd".to_string(),
        }],
        vec![vec!["hooks".to_string()]],
    )
}

#[test]
fn path_walk_prevents_prefix_confusion_underflow_and_escapes() {
    assert!(!is_path_under(&["a", "b"], &["a", "bc", "x"]));
    assert!(is_path_under(&["a", "b"], &["a", "b", "x"]));
    assert_eq!(
        validate_relative_path("../escape"),
        Err(WalkOutcome::EscapeDenied)
    );
    assert_eq!(
        validate_relative_path("/etc/passwd"),
        Err(WalkOutcome::EscapeDenied)
    );
    assert_eq!(
        validate_relative_path("a\0b"),
        Err(WalkOutcome::EscapeDenied)
    );
    assert_eq!(
        check_contained_walk(&["root"], "a/../b/SKILL.md", 1, false),
        WalkOutcome::Ok {
            handle: skill_issue_domain::safety::ObjId { dev: 0, ino: 0 },
            display_path: vec!["root".to_string(), "b".to_string(), "SKILL.md".to_string()],
        }
    );
    assert_eq!(
        check_contained_walk(&["root"], "a/SKILL.md", 0, true),
        WalkOutcome::SymlinkLoop
    );
    assert_eq!(
        check_contained_walk(&["root"], "a/SKILL.md", 17, false),
        WalkOutcome::DepthExceeded
    );
}

#[test]
fn ownership_patch_is_idempotent_and_preserves_foreign_entries() -> Result<(), DomainError> {
    let foreign = ScopedEntry {
        container: vec!["hooks".to_string()],
        entry: Entry {
            key: "hookah".to_string(),
            payload: "keep".to_string(),
        },
    };
    let doc = Doc {
        entries: vec![foreign.clone()],
        existing_containers: vec![vec!["hooks".to_string()]],
    };
    let patch = test_patch()?;

    let (once, own) = apply_patch(&patch, &doc);
    let (twice, _) = apply_patch(&patch, &once);
    let removed = remove_patch(&own, &once);
    let removed_twice = remove_patch(&own, &removed);

    assert_eq!(once, twice);
    assert_eq!(removed, doc);
    assert_eq!(removed_twice, removed);
    assert!(own.created_containers.is_empty());
    assert!(once.entries.contains(&foreign));
    Ok(())
}

#[test]
fn guarded_replace_rejects_parse_pre_and_post_mismatch() {
    let plan = PatchPlan {
        expected_pre_sha256: Some("pre".to_string()),
        expected_post_sha256: Some("post".to_string()),
        parse_ok: true,
    };
    let bad_parse = PatchPlan {
        parse_ok: false,
        ..plan.clone()
    };

    assert_eq!(
        verify_guarded_replace(&bad_parse, Some("pre"), Some("post")),
        PatchOutcome::ParseFailed
    );
    assert_eq!(
        verify_guarded_replace(&plan, Some("drift"), Some("post")),
        PatchOutcome::PreImageMismatch
    );
    assert_eq!(
        verify_guarded_replace(&plan, Some("pre"), Some("corrupt")),
        PatchOutcome::PostImageMismatch
    );
    assert_eq!(
        verify_guarded_replace(&plan, Some("pre"), Some("post")),
        PatchOutcome::Applied
    );
}

#[test]
fn skill_md_validation_reports_missing_fields_and_proposes_repair() {
    let report = parse_and_validate_skill_md("---\nname: demo\n---\nBody text\n", "demo");

    assert!(!report.recommendable);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::MissingDescription)
    );
    assert!(report.proposed_repair.is_some());
}

#[test]
fn update_semver_dev_refusal_and_policy_precedence() -> Result<(), VersionError> {
    let dev = Version::parse("0.0.0")?;
    let v1 = Version::parse("v0.1.0")?;
    let v2 = Version::parse("0.2.0")?;
    let no_update = Policy {
        check: true,
        auto: true,
        no_update_env: true,
    };
    let notify_only = Policy {
        check: true,
        auto: false,
        no_update_env: false,
    };

    assert_eq!(decide(&dev, &v2, Policy::default()), Decision::DevBuild);
    assert_eq!(decide(&v1, &v2, no_update), Decision::Disabled);
    assert_eq!(decide(&v1, &v2, notify_only), Decision::Notify);
    assert_eq!(decide(&v1, &v2, Policy::default()), Decision::Install);
    assert_eq!(decide(&v2, &v1, Policy::default()), Decision::UpToDate);
    assert_eq!(Version::parse("1.0.0-rc.1"), Err(VersionError::Prerelease));
    assert_eq!(
        Target::MacArm64.archive_name(&v1),
        "skill-issue-0.1.0-aarch64-apple-darwin.tar.gz"
    );
    assert_eq!(Target::WindowsX64.archive_kind(), ArchiveKind::Zip);
    assert_eq!(
        managed_by(Path::new("/home/u/.cargo/bin/skill-issue")),
        Some("Cargo")
    );
    Ok(())
}

#[test]
fn update_checksum_parser_and_failure_throttle_notice() -> Result<(), VersionError> {
    let digest = "a".repeat(64);
    let sums = format!("{digest}  skill-issue-0.1.0-aarch64-apple-darwin.tar.gz\n");
    let mut state = UpdateState::default();
    state.record_failure(1_000, "offline");
    state.record_failure(2_000, "offline");
    let before_third = state.take_pending();
    state.record_failure(3_000, "offline");
    let on_third = state.take_pending();
    state.record_checked(4_000, &Version::parse("0.1.0")?);

    assert_eq!(
        checksum_of(&sums, "skill-issue-0.1.0-aarch64-apple-darwin.tar.gz"),
        Some(digest)
    );
    assert_eq!(checksum_of(&sums, "wrong"), None);
    assert_eq!(before_third, None);
    assert!(on_third.is_some());
    assert!(!state.due(4_000 + 86_400_000 - 1));
    assert!(state.due(4_000 + 86_400_000));
    Ok(())
}
