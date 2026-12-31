use skill_issue_domain::governor::{
    FocusConsumption, FocusDiscard, TouchFocus, TouchSet, consume_used_focus,
    discard_prior_task_focus, fork_focus, invalidate_focus, map_workspace_path,
    reset_covered_focus, snapshot_domains,
};

#[test]
fn workspace_path_combines_strong_file_and_all_distinct_weak_directory_evidence() {
    // Arrange
    let paths = [
        "Migrations/Containers/Migrations/Formal/demo.lean",
        "docker/source",
        "formal/Cargo.toml",
    ];

    // Act
    let signals = paths.map(map_workspace_path);

    // Assert
    assert_eq!(
        signals,
        [
            TouchSet {
                strong: 1 << 3,
                weak: (1 << 1) | (1 << 2) | (1 << 5)
            },
            TouchSet {
                strong: 0,
                weak: 1 << 1
            },
            TouchSet {
                strong: 1,
                weak: 1 << 5
            },
        ]
    );
}

#[test]
fn skill_roots_and_generic_document_files_do_not_create_focus_even_under_tagged_directories() {
    // Arrange
    let paths = [
        ".agents/formal/proof.lean",
        "skills/migrations/query.sql",
        "formal/SKILL.md",
        "formal/README.md",
        "formal/notes.txt",
        "formal/config.toml",
    ];

    // Act
    let signals = paths.map(map_workspace_path);

    // Assert
    assert_eq!(signals, [TouchSet::EMPTY; 6]);
}

#[test]
fn merging_touch_signals_preserves_shared_and_disjoint_bits_of_both_kinds() {
    // Arrange
    let a = TouchSet {
        strong: 0b011,
        weak: 0b110,
    };
    let b = TouchSet {
        strong: 0b101,
        weak: 0b011,
    };

    // Act
    let union = a.union(b);

    // Assert
    assert_eq!(
        union,
        TouchSet {
            strong: 0b111,
            weak: 0b111
        }
    );
}

fn focus() -> TouchFocus {
    TouchFocus {
        pending: TouchSet {
            strong: 0b1011,
            weak: 0b0111,
        },
        covered: 0b0011,
        revision: 3,
        expires_ms: 100,
    }
}

fn consumption() -> FocusConsumption {
    FocusConsumption {
        used_strong: 0b1010,
        used_weak: 0b1010,
        expected_revision: 3,
        expected_expires_ms: 100,
        now_ms: 99,
        reset_covered: false,
    }
}

#[test]
fn material_delta_requires_pending_strong_evidence_outside_coverage() {
    // Arrange
    let pending = focus();
    let covered = TouchFocus {
        covered: pending.pending.strong,
        ..pending
    };

    // Act
    let delta = [pending, covered].map(|state| state.has_material_delta());

    // Assert
    assert_eq!(delta, [true, false]);
}

#[test]
fn live_snapshot_exposes_pending_strong_evidence_and_its_window_fence() {
    // Arrange
    let state = focus();
    let now = 99;

    // Act
    let snapshot = snapshot_domains(state, now);

    // Assert
    assert_eq!(snapshot, Some((0b1011, 3, 100)));
}

#[test]
fn generation_invalidation_clears_evidence_and_advances_the_window_revision() {
    // Arrange
    let state = focus();

    // Act
    let invalidated = invalidate_focus(state);

    // Assert
    assert_eq!(invalidated, TouchFocus::empty(4));
}

#[test]
fn consuming_focus_clears_used_bits_and_unions_existing_coverage() {
    // Arrange
    let state = focus();
    let request = consumption();

    // Act
    let result = consume_used_focus(state, request);

    // Assert
    assert_eq!(
        result,
        TouchFocus {
            pending: TouchSet {
                strong: 0b0001,
                weak: 0b0101
            },
            covered: 0b1011,
            ..state
        }
    );
}

#[test]
fn reset_on_stale_consumption_clears_coverage_but_preserves_pending_evidence() {
    // Arrange
    let state = focus();
    let request = FocusConsumption {
        reset_covered: true,
        ..consumption()
    };
    let cases = [
        FocusConsumption {
            expected_revision: 2,
            ..request
        },
        FocusConsumption {
            expected_expires_ms: 90,
            ..request
        },
        FocusConsumption {
            now_ms: 100,
            ..request
        },
    ];

    // Act
    let results = cases.map(|request| consume_used_focus(state, request));

    // Assert
    assert_eq!(
        results,
        [TouchFocus {
            covered: 0,
            ..state
        }; 3]
    );
}

#[test]
fn prior_task_discard_preserves_pending_evidence_when_any_window_fence_is_stale() {
    // Arrange
    let state = focus();
    let request = FocusDiscard {
        snapshot: TouchSet {
            strong: 0b1000,
            weak: 0b0100,
        },
        expected_revision: 3,
        expected_expires_ms: 100,
        now_ms: 99,
    };
    let cases = [
        FocusDiscard {
            expected_revision: 2,
            ..request
        },
        FocusDiscard {
            expected_expires_ms: 90,
            ..request
        },
        FocusDiscard {
            now_ms: 100,
            ..request
        },
    ];

    // Act
    let results = cases.map(|request| discard_prior_task_focus(state, request));

    // Assert
    assert_eq!(
        results,
        [TouchFocus {
            covered: 0,
            ..state
        }; 3]
    );
}

#[test]
fn resetting_coverage_preserves_pending_evidence_and_current_window() {
    // Arrange
    let state = focus();

    // Act
    let reset = reset_covered_focus(state);

    // Assert
    assert_eq!(
        reset,
        TouchFocus {
            covered: 0,
            ..state
        }
    );
}

#[test]
fn a_child_focus_starts_at_revision_zero_with_no_inherited_evidence() {
    // Arrange
    let parent = focus();

    // Act
    let child = fork_focus(parent);

    // Assert
    assert_eq!(
        child,
        TouchFocus {
            pending: TouchSet::EMPTY,
            covered: 0,
            revision: 0,
            expires_ms: 0
        }
    );
}
