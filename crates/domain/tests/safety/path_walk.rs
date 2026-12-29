use skill_issue_domain::safety::{
    ObjId, PinnedFileIdentity, WalkOutcome, WalkStepObservation, is_path_under,
    validate_relative_path, walk_observations,
};

#[test]
fn path_under_rejects_sibling_prefix_confusion() {
    // Arrange / Act
    let under = is_path_under(&["a", "b"], &["a", "bc", "x"]);

    // Assert
    assert!(!under);
}

#[test]
fn validate_relative_path_rejects_parent_underflow() {
    // Arrange / Act
    let res = validate_relative_path("../escape");

    // Assert
    assert_eq!(res, Err(WalkOutcome::EscapeDenied));
}

#[test]
fn walk_observations_returns_real_attested_identity_through_symlink() {
    // Arrange
    let root = ObjId { dev: 7, ino: 1 };
    let expected = PinnedFileIdentity {
        root_id: root,
        file_handle: ObjId { dev: 7, ino: 99 },
        display_path: vec![
            "root".to_string(),
            "real".to_string(),
            "SKILL.md".to_string(),
        ],
    };
    let obs = [
        WalkStepObservation::SymlinkTarget {
            link_id: ObjId { dev: 7, ino: 50 },
            target_rel: "real/SKILL.md".to_string(),
        },
        WalkStepObservation::ResolvedFile {
            identity: expected.clone(),
        },
    ];

    // Act
    let outcome = walk_observations(root, "root", "link", &obs);

    // Assert
    assert_eq!(outcome, WalkOutcome::Ok { identity: expected });
}

#[test]
fn walk_observations_detects_symlink_cycle() {
    // Arrange
    let root = ObjId { dev: 7, ino: 1 };
    let link = ObjId { dev: 7, ino: 50 };
    let obs = [
        WalkStepObservation::SymlinkTarget {
            link_id: link,
            target_rel: "a".to_string(),
        },
        WalkStepObservation::SymlinkTarget {
            link_id: link,
            target_rel: "b".to_string(),
        },
    ];

    // Act
    let outcome = walk_observations(root, "root", "a", &obs);

    // Assert
    assert_eq!(outcome, WalkOutcome::SymlinkLoop);
}

#[test]
fn walk_observations_rejects_mismatched_root_identity() {
    // Arrange
    let root = ObjId { dev: 7, ino: 1 };
    let rogue = PinnedFileIdentity {
        root_id: ObjId { dev: 9, ino: 1 },
        file_handle: ObjId { dev: 9, ino: 2 },
        display_path: vec!["root".to_string(), "SKILL.md".to_string()],
    };
    let obs = [WalkStepObservation::ResolvedFile { identity: rogue }];

    // Act
    let outcome = walk_observations(root, "root", "SKILL.md", &obs);

    // Assert
    assert_eq!(outcome, WalkOutcome::EscapeDenied);
}
