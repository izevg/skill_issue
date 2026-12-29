use skill_issue_domain::governor::{
    MAX_SCAN_BYTES, ReadClass, TOUCH_WINDOW_MS, TouchFocus, Visibility, classify_shell_command,
    consume_snapshot, map_workspace_path, observe_touch, snapshot_domains,
};

macro_rules! rejects_shell_command {
    ($name:ident, $command:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let cmd = $command;

            // Act
            let result = classify_shell_command(cmd, Some(true), Visibility::Complete);

            // Assert
            assert_eq!(result, ReadClass::UnverifiableRead);
        }
    };
}

rejects_shell_command!(shell_newline_separator_is_unverifiable, "cat a.md\necho hi");
rejects_shell_command!(shell_cat_double_dash_stdin_is_rejected, "cat -- -");
rejects_shell_command!(shell_cat_stdin_is_rejected, "cat -");
rejects_shell_command!(shell_cat_double_quoted_stdin_is_rejected, "cat \"-\"");
rejects_shell_command!(shell_cat_separator_without_a_file_is_rejected, "cat --");
rejects_shell_command!(shell_cat_rejects_multiple_files, "cat a.md b.md");

#[test]
fn shell_cat_accepts_one_file_after_the_option_separator() {
    // Arrange
    let cmd = "cat -- SKILL.md";

    // Act
    let result = classify_shell_command(cmd, Some(true), Visibility::Complete);

    // Assert
    assert_eq!(result, ReadClass::FullReadCandidate("SKILL.md"));
}

#[test]
fn cat_quoted_option_is_a_filtered_read() {
    // Arrange
    let cmd = "cat '-n'";

    // Act
    let result = classify_shell_command(cmd, Some(true), Visibility::Complete);

    // Assert
    assert_eq!(result, ReadClass::PartialOrFilteredRead("cat"));
}
rejects_shell_command!(
    shell_double_quoted_dollar_expansion_is_rejected,
    "cat \"$HOME/SKILL.md\""
);
rejects_shell_command!(
    newline_between_cat_and_its_only_operand_is_rejected,
    "cat\n a.md"
);
rejects_shell_command!(cat_double_dash_quoted_stdin_is_rejected, "cat -- '-'");
rejects_shell_command!(trailing_newline_is_not_a_literal_cat_operand, "cat\n");

#[test]
fn shell_cat_accepts_exact_16384_byte_command() {
    // Arrange
    let pad = "a".repeat(MAX_SCAN_BYTES - 4);
    let cmd = format!("cat {pad}");

    // Act
    let class = classify_shell_command(&cmd, Some(true), Visibility::Complete);

    // Assert
    assert_eq!(class, ReadClass::FullReadCandidate(pad.as_str()));
}

#[test]
fn shell_cat_rejects_16385_byte_command() {
    // Arrange
    let pad = "a".repeat(MAX_SCAN_BYTES - 3);
    let cmd = format!("cat {pad}");

    // Act
    let class = classify_shell_command(&cmd, Some(true), Visibility::Complete);

    // Assert
    assert_eq!(class, ReadClass::UnverifiableRead);
}

#[test]
fn shell_single_quoted_literal_pipe_remains_full_candidate() {
    // Arrange
    let cmd = "cat 'a|b.md'";

    // Act
    let class = classify_shell_command(cmd, Some(true), Visibility::Complete);

    // Assert
    assert_eq!(class, ReadClass::FullReadCandidate("a|b.md"));
}

#[test]
fn expired_touch_window_replaces_and_increments_revision() {
    // Arrange
    let rust = map_workspace_path("src/main.rs");
    let sql = map_workspace_path("migrations/001.sql");
    let first = observe_touch(TouchFocus::empty(0), rust, 1_000);

    // Act
    let replaced = observe_touch(first, sql, 1_000 + TOUCH_WINDOW_MS);

    // Assert
    assert_eq!(replaced.revision, 1);
    assert_eq!(replaced.pending.strong, sql.strong);
    assert_eq!(replaced.expires_ms, 1_000 + 2 * TOUCH_WINDOW_MS);
}

#[test]
fn snapshot_domains_rejects_expired_focus() {
    // Arrange
    let rust = map_workspace_path("src/main.rs");
    let focus = observe_touch(TouchFocus::empty(0), rust, 1_000);

    // Act
    let snap = snapshot_domains(focus, 1_000 + TOUCH_WINDOW_MS);

    // Assert
    assert_eq!(snap, None);
}

#[test]
fn consume_snapshot_clears_only_snapshot_preserving_concurrent_touch() {
    // Arrange
    let rust = map_workspace_path("src/main.rs");
    let sql = map_workspace_path("migrations/001.sql");
    let f1 = observe_touch(TouchFocus::empty(0), rust, 1_000);
    let f2 = observe_touch(f1, sql, 2_000);

    // Act
    let consumed = consume_snapshot(f2, f1.pending.strong, 0, f1.expires_ms, 3_000, false);

    // Assert
    assert_eq!(consumed.pending.strong, sql.strong);
    assert_eq!(consumed.covered, rust.strong);
}

#[test]
fn goal_change_discards_prior_task_snapshot_and_preserves_concurrent_or_replaced_window() {
    // Arrange
    let sql = map_workspace_path("migrations/001.sql");
    let rust = map_workspace_path("src/main.rs");
    let f1 = observe_touch(TouchFocus::empty(0), sql, 1_000);
    let f2 = observe_touch(f1, rust, 2_000);
    let replaced = observe_touch(f1, rust, 1_000 + TOUCH_WINDOW_MS);

    // Act
    let discarded_same = skill_issue_domain::governor::discard_prior_task_focus(
        f2,
        skill_issue_domain::governor::FocusDiscard {
            snapshot: f1.pending,
            expected_revision: f1.revision,
            expected_expires_ms: f1.expires_ms,
            now_ms: 3_000,
        },
    );
    let discarded_replaced = skill_issue_domain::governor::discard_prior_task_focus(
        replaced,
        skill_issue_domain::governor::FocusDiscard {
            snapshot: f1.pending,
            expected_revision: f1.revision,
            expected_expires_ms: f1.expires_ms,
            now_ms: 1_000 + TOUCH_WINDOW_MS + 10,
        },
    );

    // Assert
    assert_eq!(discarded_same.pending, rust);
    assert_eq!(discarded_same.covered, 0);
    assert_eq!(discarded_replaced.pending, rust);
    assert_eq!(discarded_replaced.covered, 0);
    assert_eq!(discarded_replaced.revision, 1);
}
