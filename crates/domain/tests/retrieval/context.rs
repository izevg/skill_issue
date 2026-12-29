use skill_issue_domain::retrieval::{
    ApprovedContext, JudgeContextInput, pack_judge_state, redact_secrets,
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
fn pack_judge_state_strictly_respects_1000_char_budget_with_all_sections() {
    // Arrange
    let req = "r".repeat(600);
    let role = "p".repeat(500);
    let turn = "d".repeat(550);
    let input = JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some(&req),
            project_instructions: Some(&role),
            dialogue_turns: &[&turn, &turn],
            read_domain_mask: 0b101,
            allow_read_signals: true,
            extra_secrets: &[],
        },
        state_max_chars: 1_000,
    };

    // Act
    let packed = pack_judge_state(&input);

    // Assert
    assert!(packed.chars().count() <= 1_000);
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
    assert!(!packed.contains("READ DOMAINS:"));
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
    assert!(packed.ends_with("READ DOMAINS: rust, sql"));
}
