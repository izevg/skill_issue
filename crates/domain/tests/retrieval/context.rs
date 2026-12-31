use skill_issue_domain::retrieval::{
    ApprovedContext, JudgeContextInput, JudgeStateError, pack_judge_state,
    pack_judge_state_with_signals, redact_secrets,
};

#[test]
fn redact_secrets_strips_bearer_pair_and_jwt_before_assembly() {
    // Arrange
    let raw = "auth Bearer mySecretTok99 and jwt eyJhbGciOi.eyJzdWIiOi.sig1234";

    // Act
    let cleaned = redact_secrets(raw, &[]);

    // Assert
    assert!(!cleaned.contains("mySecretTok99"));
    assert!(!cleaned.contains("eyJhbGciOi"));
    assert!(cleaned.contains("Bearer [REDACTED]"));
}

#[test]
fn pack_judge_state_keeps_dialogue_at_exact_budget() {
    // Arrange
    let (req, role, turn) = boundary_bodies(129);
    let turns = [turn.as_str()];
    let input = budget_input(&req, &role, &turns);
    let (role, req) = fixed_sections();
    let expected = format!("{role}\n\nRECENT DIALOGUE:\n{turn}\n\n{req}");

    // Act
    let packed = pack_judge_state(&input);

    // Assert
    assert_eq!(packed, Ok(expected));
}

fn budget_input<'a>(req: &'a str, role: &'a str, turns: &'a [&'a str]) -> JudgeContextInput<'a> {
    JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some(req),
            project_instructions: Some(role),
            dialogue_turns: turns,
            ..ApprovedContext::default()
        },
        state_max_chars: 1_000,
    }
}

fn fixed_sections() -> (String, String) {
    (
        format!(
            "AGENT ROLE:\n{} \u{2026} {}",
            "p".repeat(168),
            "p".repeat(167)
        ),
        format!(
            "CURRENT REQUEST:\n{} \u{2026} {}",
            "r".repeat(240),
            "r".repeat(240)
        ),
    )
}

fn boundary_bodies(dialogue_chars: usize) -> (String, String, String) {
    ("r".repeat(600), "p".repeat(500), "d".repeat(dialogue_chars))
}

#[test]
fn pack_judge_state_omits_dialogue_that_exceeds_remaining_budget() {
    // Arrange
    let (req, role, turn) = boundary_bodies(131);
    let turns = [turn.as_str()];
    let input = budget_input(&req, &role, &turns);
    let (role, req) = fixed_sections();
    let expected = format!("{role}\n\n{req}");

    // Act
    let result = pack_judge_state(&input);

    // Assert
    assert_eq!(result, Ok(expected));
}

#[test]
fn lowercase_bearer_is_redacted() {
    // Arrange
    let raw = "Authorization: bearer syntheticABC123";

    // Act
    let result = redact_secrets(raw, &[]);

    // Assert
    assert_eq!(result, "Authorization: bearer [REDACTED]");
}

#[test]
fn bearer_allows_tab_and_repeated_spaces_before_token() {
    // Arrange
    let raw = "Authorization: bEaReR \t  syntheticABC123";

    // Act
    let result = redact_secrets(raw, &[]);

    // Assert
    assert_eq!(result, "Authorization: bEaReR [REDACTED]");
}

#[test]
fn bearer_redaction_preserves_punctuation_after_token() {
    // Arrange
    let raw = "Authorization: Bearer syntheticABC123, safe";

    // Act
    let result = redact_secrets(raw, &[]);

    // Assert
    assert_eq!(result, "Authorization: Bearer [REDACTED], safe");
}

#[test]
fn assembled_state_rejects_secret_fragments_joined_across_sections() {
    // Arrange
    let input = JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some("suffix"),
            project_instructions: Some("prefix"),
            extra_secrets: &["prefix\n\nCURRENT REQUEST:\nsuffix"],
            ..ApprovedContext::default()
        },
        state_max_chars: 1_000,
    };

    // Act
    let result = pack_judge_state(&input);

    // Assert
    assert_eq!(result, Err(JudgeStateError::ResidualDeniedMaterial));
}

#[test]
fn pack_judge_state_omits_read_domains_when_opt_in_disabled() {
    // Arrange
    let input = JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some("fix bug"),
            project_instructions: None,
            dialogue_turns: &[],
            read_domain_mask: 0b101,
            allow_read_signals: false,
            extra_secrets: &[],
        },
        state_max_chars: 1_000,
    };

    // Act
    let packed = pack_judge_state(&input);

    // Assert
    assert_eq!(packed.as_deref(), Ok("CURRENT REQUEST:\nfix bug"));
}

#[test]
fn pack_judge_state_derives_read_domains_from_static_mask_only() {
    // Arrange: bit 0 = rust, bit 2 = sql.
    let input = JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some("fix bug"),
            project_instructions: None,
            dialogue_turns: &[],
            read_domain_mask: 0b101,
            allow_read_signals: true,
            extra_secrets: &[],
        },
        state_max_chars: 1_000,
    };

    // Act
    let packed = pack_judge_state(&input);

    // Assert
    assert_eq!(
        packed.as_deref(),
        Ok("CURRENT REQUEST:\nfix bug\n\nREAD DOMAINS: rust, sql")
    );
}

macro_rules! judge_request_case {
    ($test:ident, $request:literal, $extra:expr, $expected:expr) => {
        #[test]
        fn $test() {
            // Arrange
            let input = JudgeContextInput {
                approved: ApprovedContext {
                    current_request: Some($request),
                    extra_secrets: $extra,
                    ..ApprovedContext::default()
                },
                ..JudgeContextInput::default()
            };

            // Act
            let result = pack_judge_state(&input);

            // Assert
            assert_eq!(result.as_deref(), $expected);
        }
    };
}

judge_request_case!(
    packed_request_accepts_redacted_bearer,
    "Bearer synthetic",
    &[],
    Ok("CURRENT REQUEST:\nBearer [REDACTED]")
);
judge_request_case!(
    packed_request_accepts_irrelevant_secret_configuration,
    "safe",
    &["absent", ""],
    Ok("CURRENT REQUEST:\nsafe")
);
judge_request_case!(
    packed_request_rejects_residual_private_key_marker,
    "PRIVATE KEY",
    &[],
    Err(&JudgeStateError::ResidualDeniedMaterial)
);
judge_request_case!(
    packed_request_rejects_bearer_exposed_by_whitespace_normalization,
    "Bearer\u{a0}synthetic",
    &[],
    Err(&JudgeStateError::ResidualDeniedMaterial)
);

macro_rules! unchanged_redaction_case {
    ($test:ident, $text:literal) => {
        #[test]
        fn $test() {
            // Arrange
            let input = $text;

            // Act
            let result = redact_secrets(input, &[]);

            // Assert
            assert_eq!(result, input);
        }
    };
}

unchanged_redaction_case!(bearer_inside_a_word_is_preserved, "cupbearer secret");
unchanged_redaction_case!(bearer_without_separator_is_preserved, "bearerToken");
unchanged_redaction_case!(
    bearer_without_token_does_not_insert_redaction,
    "Bearer , continuing"
);
unchanged_redaction_case!(bearer_after_underscore_is_preserved, "fake_bearer word");
unchanged_redaction_case!(
    beginning_marker_without_key_label_stays_visible,
    "BEGIN SECTION\nsafe"
);

#[test]
fn dialogue_budget_keeps_the_newest_complete_turn() {
    // Arrange
    let (req, role, latest) = boundary_bodies(65);
    let old = "o".repeat(65);
    let turns = [old.as_str(), latest.as_str()];
    let input = budget_input(&req, &role, &turns);
    let (role, req) = fixed_sections();
    let expected = format!("{role}\n\nRECENT DIALOGUE:\n{latest}\n\n{req}");

    // Act
    let result = pack_judge_state(&input);

    // Assert
    assert_eq!(result, Ok(expected));
}

#[test]
fn dialogue_reserves_separator_for_a_lone_request() {
    // Arrange
    let request = "r".repeat(483);
    let turn = "d".repeat(482);
    let turns = [turn.as_str()];
    let input = budget_input(&request, "", &turns);

    // Act
    let result = pack_judge_state(&input);

    // Assert
    assert_eq!(result, Ok(format!("CURRENT REQUEST:\n{request}")));
}

#[test]
fn role_receives_unused_request_space_plus_its_fractional_budget() {
    // Arrange
    let request = "r".repeat(458);
    let role = "p".repeat(500);
    let input = JudgeContextInput {
        state_max_chars: 1_051,
        ..budget_input(&request, &role, &[])
    };
    let side = "p".repeat(201);
    let expected = format!("AGENT ROLE:\n{side} … {side}\n\nCURRENT REQUEST:\n{request}");

    // Act
    let result = pack_judge_state(&input);

    // Assert
    assert_eq!(result, Ok(expected));
}

macro_rules! signal_budget_case {
    ($name:ident, $dialogue_chars:literal, $suffix:literal, $used_mask:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let (req, role, turn) = boundary_bodies($dialogue_chars);
            let turns = [turn.as_str()];
            let mut input = budget_input(&req, &role, &turns);
            input.approved.allow_read_signals = true;
            input.approved.read_domain_mask = (1 << 63) | 1;
            let (role, req) = fixed_sections();
            let expected = format!("{role}\n\nRECENT DIALOGUE:\n{turn}\n\n{req}{}", $suffix);

            // Act
            let result = pack_judge_state_with_signals(&input);

            // Assert
            assert_eq!(result, Ok((expected, $used_mask)));
        }
    };
}

#[test]
fn dialogue_only_state_uses_its_entire_budget_without_a_section_gap() {
    // Arrange
    let older = "o".repeat(382);
    let newer = "n".repeat(600);
    let turns = [older.as_str(), newer.as_str()];
    let input = budget_input("", "", &turns);
    let expected = format!("RECENT DIALOGUE:\n{older}\n{newer}");

    // Act
    let actual = pack_judge_state(&input);

    // Assert
    assert_eq!(actual, Ok(expected));
}

#[test]
fn pem_redaction_runs_until_the_full_end_marker() {
    // Arrange
    let raw = "before\n-----BEGIN PRIVATE KEY-----\nEND metadata\nsynthetic material\n-----END PRIVATE KEY-----\nafter";

    // Act
    let actual = redact_secrets(raw, &[]);

    // Assert
    assert_eq!(actual, "before\n[REDACTED_KEY]\nafter");
}

signal_budget_case!(
    read_signal_fits_at_exact_budget,
    109,
    "\n\nREAD DOMAINS: rust",
    1
);
signal_budget_case!(
    read_signal_omitted_when_one_character_over_budget,
    110,
    "",
    0
);
