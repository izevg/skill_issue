use skill_issue_domain::safety::{
    ObjId, PinnedFileIdentity, WalkEntry, WalkOutcome, WalkStepObservation, is_path_under,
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
fn containment_walk_rejects_empty_and_absolute_path_strings() {
    // Arrange
    let paths = ["", "/SKILL.md"];

    // Act
    let parsed = paths.map(validate_relative_path);

    // Assert
    assert_eq!(
        parsed,
        [
            Err(WalkOutcome::EscapeDenied),
            Err(WalkOutcome::EscapeDenied)
        ]
    );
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
    let dir = ObjId { dev: 7, ino: 2 };
    let obs = [
        step(
            root,
            "link",
            WalkEntry::SymlinkTarget {
                link_id: ObjId { dev: 7, ino: 50 },
                target_rel: "real/SKILL.md".to_string(),
            },
        ),
        step(root, "real", WalkEntry::DirEntry { dir_id: dir }),
        step(
            dir,
            "SKILL.md",
            WalkEntry::ResolvedFile {
                identity: expected.clone(),
            },
        ),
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
        step(
            root,
            "a",
            WalkEntry::SymlinkTarget {
                link_id: link,
                target_rel: "a".to_string(),
            },
        ),
        step(
            root,
            "a",
            WalkEntry::SymlinkTarget {
                link_id: link,
                target_rel: "b".to_string(),
            },
        ),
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
    let obs = [step(
        root,
        "SKILL.md",
        WalkEntry::ResolvedFile { identity: rogue },
    )];

    // Act
    let outcome = walk_observations(root, "root", "SKILL.md", &obs);

    // Assert
    assert_eq!(outcome, WalkOutcome::EscapeDenied);
}

fn step(parent_id: ObjId, component: &str, entry: WalkEntry) -> WalkStepObservation {
    WalkStepObservation {
        parent_id,
        component: component.to_string(),
        entry,
    }
}

#[test]
fn path_under_includes_the_root_and_descendants() {
    // Arrange
    let root = &["a", "b"];
    let targets: [&[&str]; 3] = [&["a", "b"], &["a", "b", "c"], &["a"]];

    // Act
    let contained = targets.map(|target| is_path_under(root, target));

    // Assert
    assert_eq!(contained, [true, true, false]);
}

#[test]
fn walk_rejects_root_names_that_are_not_single_portable_segments() {
    // Arrange
    let root = ObjId { dev: 7, ino: 1 };
    let names = ["", "a\0b", "a/b", "a\\b", "A:b"];

    // Act
    let outcomes = names.map(|name| walk_observations(root, name, "SKILL.md", &[]));

    // Assert
    assert_eq!(outcomes, std::array::from_fn(|_| WalkOutcome::EscapeDenied));
}

#[test]
fn walk_preserves_each_terminal_lookup_outcome() {
    // Arrange
    let root = ObjId { dev: 7, ino: 1 };
    let entries = [
        WalkEntry::Missing,
        WalkEntry::PermissionDenied,
        WalkEntry::InvalidFileType,
        WalkEntry::CrossMount,
        WalkEntry::IoError,
    ];

    // Act
    let outcomes =
        entries.map(|entry| walk_observations(root, "root", "a", &[step(root, "a", entry)]));

    // Assert
    assert_eq!(
        outcomes,
        [
            WalkOutcome::BrokenTarget,
            WalkOutcome::PermissionDenied,
            WalkOutcome::InvalidFileType,
            WalkOutcome::EscapeDenied,
            WalkOutcome::IoError
        ]
    );
}

#[test]
fn initial_component_budget_is_inclusive() {
    // Arrange
    let root = ObjId { dev: 7, ino: 1 };
    let max = skill_issue_domain::safety::path_walk::MAX_STEPS;

    // Act
    let outcomes = [max - 1, max, max + 1].map(|len| {
        let relative = vec!["."; len].join("/");
        walk_observations(root, "root", &relative, &[])
    });

    // Assert
    assert_eq!(
        outcomes,
        [
            WalkOutcome::InvalidFileType,
            WalkOutcome::InvalidFileType,
            WalkOutcome::DepthExceeded
        ]
    );
}

fn obj(ino: u64) -> ObjId {
    ObjId { dev: 7, ino }
}

fn file(path: &[&str]) -> PinnedFileIdentity {
    PinnedFileIdentity {
        root_id: obj(1),
        file_handle: obj(9),
        display_path: path.iter().map(|name| name.to_string()).collect(),
    }
}

fn link(parent: ObjId, name: &str, target_rel: &str) -> WalkStepObservation {
    step(
        parent,
        name,
        WalkEntry::SymlinkTarget {
            link_id: obj(8),
            target_rel: target_rel.into(),
        },
    )
}

#[test]
fn walk_rejects_file_observed_at_a_different_path() {
    // Arrange
    let identity = file(&["root", "other.md"]);
    let observations = [step(
        obj(1),
        "requested.md",
        WalkEntry::ResolvedFile { identity },
    )];

    // Act
    let result = walk_observations(obj(1), "root", "requested.md", &observations);

    // Assert
    assert_eq!(result, WalkOutcome::EscapeDenied);
}

#[test]
fn walk_expands_parent_target_from_opened_directory() {
    // Arrange
    let root = obj(1);
    let dir = obj(2);
    let expected = file(&["root", "SKILL.md"]);
    let observations = [
        step(root, "child", WalkEntry::DirEntry { dir_id: dir }),
        link(dir, "link", "../SKILL.md"),
        step(
            root,
            "SKILL.md",
            WalkEntry::ResolvedFile {
                identity: expected.clone(),
            },
        ),
    ];

    // Act
    let result = walk_observations(root, "root", "child/link", &observations);

    // Assert
    assert_eq!(result, WalkOutcome::Ok { identity: expected });
}

#[test]
fn relative_symlink_parent_escape_is_rejected_at_the_root() {
    // Arrange
    let root = obj(1);
    let observations = [link(root, "link", "../SKILL.md")];

    // Act
    let result = walk_observations(root, "root", "link", &observations);

    // Assert
    assert_eq!(result, WalkOutcome::EscapeDenied);
}

#[test]
fn completed_symlink_expansion_can_be_visited_again() {
    // Arrange
    let root = obj(1);
    let dir = obj(2);
    let expected = file(&["root", "child", "SKILL.md"]);
    let enter_child = step(root, "child", WalkEntry::DirEntry { dir_id: dir });
    let observations = [
        link(root, "alias", "child"),
        enter_child.clone(),
        link(root, "alias", "child"),
        enter_child,
        step(
            dir,
            "SKILL.md",
            WalkEntry::ResolvedFile {
                identity: expected.clone(),
            },
        ),
    ];

    // Act
    let result = walk_observations(root, "root", "alias/../alias/SKILL.md", &observations);

    // Assert
    assert_eq!(result, WalkOutcome::Ok { identity: expected });
}

macro_rules! rejected_observation {
    ($test:ident, $parent:literal, $component:literal) => {
        #[test]
        fn $test() {
            // Arrange
            let identity = file(&["root", "SKILL.md"]);
            let observations = [step(
                obj($parent),
                $component,
                WalkEntry::ResolvedFile { identity },
            )];

            // Act
            let result = walk_observations(obj(1), "root", "SKILL.md", &observations);

            // Assert
            assert_eq!(result, WalkOutcome::EscapeDenied);
        }
    };
}

rejected_observation!(walk_rejects_observation_from_other_parent, 2, "SKILL.md");
rejected_observation!(walk_rejects_observation_for_other_component, 1, "other.md");

fn expansion_chain(count: u64, identity: &PinnedFileIdentity) -> Vec<WalkStepObservation> {
    (0..count)
        .map(|index| {
            step(
                obj(1),
                &format!("link{index}"),
                WalkEntry::SymlinkTarget {
                    link_id: obj(index + 20),
                    target_rel: format!("link{}", index + 1),
                },
            )
        })
        .chain(std::iter::once(step(
            obj(1),
            &format!("link{count}"),
            WalkEntry::ResolvedFile {
                identity: identity.clone(),
            },
        )))
        .collect()
}

macro_rules! walk_budget_case {
    ($test:ident, $fixture:ident, $count:literal, $request:literal, $file:literal, $expect:expr) => {
        #[test]
        fn $test() {
            // Arrange
            let identity = file(&["root", $file]);
            let observations = $fixture($count, &identity);

            // Act
            let result = walk_observations(obj(1), "root", $request, &observations);

            // Assert
            assert_eq!(result, ($expect)(identity));
        }
    };
}

fn expanded_steps(dot_count: usize, identity: &PinnedFileIdentity) -> [WalkStepObservation; 2] {
    let target = format!("{}SKILL.md", "./".repeat(dot_count));
    [
        link(obj(1), "link", &target),
        step(
            obj(1),
            "SKILL.md",
            WalkEntry::ResolvedFile {
                identity: identity.clone(),
            },
        ),
    ]
}

walk_budget_case!(
    walk_accepts_exactly_sixteen_symlink_expansions,
    expansion_chain,
    16,
    "link0",
    "link16",
    |identity| WalkOutcome::Ok { identity }
);
walk_budget_case!(
    walk_rejects_the_seventeenth_symlink_expansion,
    expansion_chain,
    17,
    "link0",
    "link17",
    |_| WalkOutcome::DepthExceeded
);
walk_budget_case!(
    walk_accepts_exactly_256_steps_including_the_expansion,
    expanded_steps,
    254,
    "link",
    "SKILL.md",
    |identity| WalkOutcome::Ok { identity }
);
walk_budget_case!(
    walk_rejects_expansion_that_takes_total_steps_to_257,
    expanded_steps,
    255,
    "link",
    "SKILL.md",
    |_| WalkOutcome::DepthExceeded
);

#[test]
fn escaping_symlink_target_is_rejected_before_counting_expanded_steps() {
    // Arrange
    let target = format!("../{}SKILL.md", "./".repeat(255));
    let observations = [link(obj(1), "link", &target)];

    // Act
    let result = walk_observations(obj(1), "root", "link", &observations);

    // Assert
    assert_eq!(result, WalkOutcome::EscapeDenied);
}
