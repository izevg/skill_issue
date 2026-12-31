mod mcp;
mod native;
mod shell;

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

fn mcp_session(generation: u64) -> skill_issue_domain::session::SessionRef {
    use skill_issue_domain::session::{
        HarnessNamespace, HostIdentity, ScopeKey, SessionKey, SessionRef,
    };
    SessionRef {
        key: SessionKey {
            harness: HarnessNamespace::Codex,
            host: HostIdentity::Root("sess-1".into()),
        },
        scope: ScopeKey::new("/repo", "/repo"),
        generation,
    }
}

fn valid_mcp_facts<'a>(
    session: &'a skill_issue_domain::session::SessionRef,
    key: &'a skill_issue_domain::session::SkillKey,
) -> skill_issue_domain::governor::McpLoadFacts<'a> {
    skill_issue_domain::governor::McpLoadFacts {
        success: Some(true),
        input_conflict: false,
        has_range: false,
        truncated: false,
        ranged_or_partial: false,
        expected_fingerprint: Some("sha256:fp1"),
        offset_bytes: 0,
        next_offset: None,
        returned_bytes: 128,
        total_bytes: 128,
        content_bytes: 128,
        computed_digest: "sha256:file1",
        reported_digest: "sha256:file1",
        reported_fingerprint: "sha256:fp1",
        reported_root_id: "global",
        reported_skill_id: "pdf-extract",
        schema_version: "1",
        expected_key: key,
        expected_digest: "sha256:file1",
        expected_bytes: 128,
        session,
        tool_id: "call-1",
    }
}

#[test]
fn mcp_load_guard_mints_witness_for_exact_full_content_match() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let facts = valid_mcp_facts(&session, &key);

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(
        witness.as_ref().map(|w| (
            w.session(),
            w.skill_key(),
            w.utf8_bytes(),
            w.digest(),
            w.tool_id()
        )),
        Some((&session, &key, 128, "sha256:file1", "call-1")),
    );
}

#[test]
fn mcp_load_guard_rejects_mismatched_scope_root_id() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.reported_root_id = "project:other";

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn mcp_load_guard_rejects_mismatched_content_fingerprint() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.reported_fingerprint = "sha256:stale-fp";

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn mcp_load_guard_rejects_mismatched_expected_fingerprint_selector() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.expected_fingerprint = Some("sha256:other-pin");

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn mcp_load_guard_rejects_mismatched_reported_digest() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.reported_digest = "sha256:wrong-reported";

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn mcp_load_guard_rejects_mismatched_computed_digest() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.computed_digest = "sha256:forged";

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn mcp_load_guard_rejects_mismatched_total_bytes() {
    use skill_issue_domain::governor::verify_mcp_load_promotion;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.total_bytes = 256;

    // Act
    let witness = verify_mcp_load_promotion(&facts);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn mcp_load_guard_classifies_non_null_next_offset_as_partial() {
    use skill_issue_domain::governor::classify_mcp_load;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.next_offset = Some(128);

    // Act
    let class = classify_mcp_load(&facts);

    // Assert
    assert_eq!(class, ReadClass::PartialOrFilteredRead("pdf-extract"));
}

#[test]
fn mcp_load_guard_classifies_truncated_payload_as_partial() {
    use skill_issue_domain::governor::classify_mcp_load;
    use skill_issue_domain::session::SkillKey;

    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let mut facts = valid_mcp_facts(&session, &key);
    facts.truncated = true;

    // Act
    let class = classify_mcp_load(&facts);

    // Assert
    assert_eq!(class, ReadClass::PartialOrFilteredRead("pdf-extract"));
}

#[test]
fn mcp_invocation_id_is_generation_independent_and_tool_specific() {
    use skill_issue_domain::governor::derive_mcp_invocation_id;

    // Arrange
    let gen_one = mcp_session(1);
    let gen_two = mcp_session(2);

    // Act
    let id_gen_one = derive_mcp_invocation_id(&gen_one, "call-1");
    let id_gen_two = derive_mcp_invocation_id(&gen_two, "call-1");
    let id_other = derive_mcp_invocation_id(&gen_one, "call-2");

    // Assert
    assert_eq!(
        [id_gen_one, id_gen_two, id_other],
        [
            0x3ea5_88c3_bac6_41d9,
            0x3ea5_88c3_bac6_41d9,
            0x1a75_2836_016e_579f
        ],
    );
}

#[test]
fn mcp_degraded_absent_response_classifies_as_pending() {
    use skill_issue_domain::governor::{
        McpDegradedDisposition, McpDegradedFacts, classify_mcp_degraded,
    };

    // Arrange
    let facts = McpDegradedFacts {
        input_conflict: false,
        is_error: false,
        has_range: false,
        truncated: false,
        ranged_or_partial: false,
        has_raw_response: false,
        tool_id: "call-1",
    };

    // Act
    let disposition = classify_mcp_degraded(facts);

    // Assert
    assert_eq!(disposition, McpDegradedDisposition::Pending);
}

#[test]
fn mcp_degraded_error_flag_classifies_as_failed() {
    use skill_issue_domain::governor::{
        McpDegradedDisposition, McpDegradedFacts, classify_mcp_degraded,
    };

    // Arrange
    let facts = McpDegradedFacts {
        input_conflict: false,
        is_error: true,
        has_range: false,
        truncated: false,
        ranged_or_partial: false,
        has_raw_response: true,
        tool_id: "call-1",
    };

    // Act
    let disposition = classify_mcp_degraded(facts);

    // Assert
    assert_eq!(disposition, McpDegradedDisposition::Failed);
}

#[test]
fn mcp_degraded_unverified_raw_response_classifies_as_partial() {
    use skill_issue_domain::governor::{
        McpDegradedDisposition, McpDegradedFacts, classify_mcp_degraded,
    };

    // Arrange
    let facts = McpDegradedFacts {
        input_conflict: false,
        is_error: false,
        has_range: false,
        truncated: false,
        ranged_or_partial: false,
        has_raw_response: true,
        tool_id: "call-1",
    };

    // Act
    let disposition = classify_mcp_degraded(facts);

    // Assert
    assert_eq!(disposition, McpDegradedDisposition::Partial);
}

#[test]
fn mcp_degraded_blank_tool_id_is_ignored() {
    use skill_issue_domain::governor::{
        McpDegradedDisposition, McpDegradedFacts, classify_mcp_degraded,
    };

    // Arrange
    let facts = McpDegradedFacts {
        input_conflict: false,
        is_error: false,
        has_range: false,
        truncated: false,
        ranged_or_partial: false,
        has_raw_response: false,
        tool_id: "   ",
    };

    // Act
    let disposition = classify_mcp_degraded(facts);

    // Assert
    assert_eq!(disposition, McpDegradedDisposition::Ignore);
}
