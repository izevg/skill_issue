use skill_issue_domain::activation::{
    ActivationStatus, Candidate, PackReason, PolicyParams, SESSION_START_SKILL_POLICY,
    SESSION_TOKEN_FOOTER_EXTRA_BYTES, ScoreProvenance, Tier, classify_with_hysteresis,
    ema_update_bps, evaluate_push, frame_tokens_ceil, partition_and_pack,
    partition_and_pack_with_footer_bytes, render_compact_frame, render_frame_with_session_token,
    render_full_frame, resolve_shadowing_winners, session_start_policy_with_token, sort_candidates,
};
use skill_issue_domain::identity::is_valid_session_token;

pub(super) fn cand(scope: &str, id: &str, score: u16, priority: u16) -> Candidate {
    Candidate {
        scope_root_id: scope.to_string(),
        skill_id: id.to_string(),
        rel_path: format!("{id}/SKILL.md"),
        scope_priority: priority,
        name: id.to_string(),
        ema_bps: score,
        raw_bps: score,
        score_prov: Some(ScoreProvenance::Noul),
        prev_tier: Tier::None,
        eligible_base: true,
        workflow_only: false,
        push_emission_eligible: true,
        pinned: false,
        muted: false,
        requires: Vec::new(),
        conflicts_with: Vec::new(),
    }
}

#[test]
fn default_required_exit_threshold_is_5000() {
    // Arrange
    let params = PolicyParams::default();

    // Act
    let exit_bps = params.req_exit_bps;

    // Assert
    assert_eq!(exit_bps, 5_000);
}

#[test]
fn hysteresis_holds_required_at_5000() {
    // Arrange
    let params = PolicyParams::default();

    // Act
    let tier = classify_with_hysteresis(params, Tier::Required, 5_000, false, false);

    // Assert
    assert_eq!(tier, Tier::Required);
}

#[test]
fn hysteresis_drops_required_to_optional_at_4999() {
    // Arrange
    let params = PolicyParams::default();

    // Act
    let tier = classify_with_hysteresis(params, Tier::Required, 4_999, false, false);

    // Assert
    assert_eq!(tier, Tier::Optional);
}

#[test]
fn ema_update_computes_exact_integer_smoothing() {
    // Arrange
    let (prev, cur, alpha) = (5_000, 8_000, 7_000);

    // Act
    let next = ema_update_bps(prev, cur, alpha);

    // Assert
    assert_eq!(next, 7_100);
}

#[test]
fn canonical_ranking_orders_by_score_then_scope_root_then_skill_id() {
    // Arrange
    let project_z = cand("project:1", "z", 7_000, 100);
    let global_a = cand("global", "a", 7_000, 10);
    let higher = cand("global", "c", 8_000, 10);

    // Act
    let ranked = sort_candidates(&[project_z, global_a, higher]);
    let ids: Vec<&str> = ranked.iter().map(|c| c.skill_id.as_str()).collect();

    // Assert
    assert_eq!(ids, vec!["c", "a", "z"]);
}

#[test]
fn shadowing_resolution_prefers_higher_scope_priority() {
    // Arrange
    let items = [
        cand("global", "rust", 5_000, 10),
        cand("project:1", "rust", 5_000, 100),
    ];

    // Act
    let winners = resolve_shadowing_winners(&items);

    // Assert
    assert_eq!(winners.len(), 1);
    assert_eq!(winners[0].scope_root_id, "project:1");
}

#[test]
fn symmetric_conflict_blocks_both_from_required() {
    // Arrange
    let mut a = cand("global", "alpha", 9_000, 10);
    let b = cand("global", "beta", 8_500, 10);
    a.conflicts_with
        .push(("global".to_string(), "beta".to_string()));

    // Act
    let res = evaluate_push(PolicyParams::default(), false, &[b, a]);

    // Assert
    assert_eq!(res.status, ActivationStatus::Scored);
    assert_eq!(res.required.len(), 1);
    assert_eq!(res.required[0].skill_id, "alpha");
}

#[test]
fn pin_only_below_optional_floor_does_not_enter_optional_pool() {
    // Arrange
    let r1 = cand("global", "r1", 9_000, 10);
    let r2 = cand("global", "r2", 8_900, 10);
    let r3 = cand("global", "r3", 8_800, 10);
    let mut pinned_low = cand("global", "low-pin", 1_000, 10);
    pinned_low.pinned = true;

    // Act
    let packed = partition_and_pack(PolicyParams::default(), false, &[r1, r2, r3, pinned_low]);

    // Assert
    assert_eq!(packed.required.len(), 3);
    assert!(packed.optional.is_empty());
}

#[test]
fn prereq_cycle_terminates_in_rank_order() {
    // Arrange
    let mut r1 = cand("global", "r1", 9_000, 10);
    let mut p1 = cand("global", "p1", 4_000, 10);
    let mut p2 = cand("global", "p2", 3_900, 10);
    r1.requires.push(("global".to_string(), "p1".to_string()));
    p1.requires.push(("global".to_string(), "p2".to_string()));
    p2.requires.push(("global".to_string(), "p1".to_string()));

    // Act
    let packed = partition_and_pack(PolicyParams::default(), false, &[r1, p1, p2]);

    // Assert
    assert_eq!(packed.optional[0].skill_id, "p1");
    assert_eq!(packed.optional[1].skill_id, "p2");
}

#[test]
fn optional_only_69_byte_frame_excludes_at_17_tokens() {
    // Arrange: "a" rendered as Optional produces exact 69 UTF-8 bytes -> ceil(69/4) = 18 tokens.
    let item = cand("global", "a", 4_000, 10);
    let raw_frame = render_full_frame(&[], std::slice::from_ref(&item));
    let params = PolicyParams {
        max_recommendation_tokens: 17,
        ..PolicyParams::default()
    };

    // Act
    let packed = partition_and_pack(params, false, &[item]);
    let tokens = frame_tokens_ceil(&raw_frame);

    // Assert
    assert_eq!(raw_frame.len(), 69);
    assert_eq!(tokens, 18);
    assert_eq!(packed.reason, PackReason::BudgetExceeded);
}

#[test]
fn optional_only_69_byte_frame_fits_at_18_tokens() {
    // Arrange
    let item = cand("global", "a", 4_000, 10);
    let params = PolicyParams {
        max_recommendation_tokens: 18,
        ..PolicyParams::default()
    };

    // Act
    let packed = partition_and_pack(params, false, &[item]);

    // Assert
    assert_eq!(packed.reason, PackReason::PackedFull);
    assert_eq!(packed.frame.len(), 69);
}

#[test]
fn session_token_validation_accepts_only_32_lowercase_hex_with_prefix() {
    // Arrange
    let valid = "st_0123456789abcdef0123456789abcdef";
    let invalid = [
        "",
        "st_",
        "tk_0123456789abcdef0123456789abcdef",
        "st_0123456789ABCDEF0123456789abcdef",
        "st_0123456789abcdef0123456789abcde",
        "st_0123456789abcdef0123456789abcdef0",
        "st_0123456789abcdef0123456789abcdeg",
        "st_0123456789abcdef0123456789abcde ",
    ];

    // Act / Assert
    assert!(is_valid_session_token(valid));
    for candidate in invalid {
        assert!(!is_valid_session_token(candidate));
    }
}

#[test]
fn render_frame_with_session_token_rewrites_full_and_compact_frames() {
    // Arrange
    let token = "st_a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let item = cand("global", "sql-opt", 8_000, 10);
    let full = render_full_frame(std::slice::from_ref(&item), &[]);
    let compact = render_compact_frame(&item);

    // Act
    let full_with_token = render_frame_with_session_token(&full, token);
    let compact_with_token = render_frame_with_session_token(&compact, token);
    let untouched_empty = render_frame_with_session_token("", token);
    let untouched_bad_token = render_frame_with_session_token(&full, "bad_token");

    // Assert
    assert_eq!(
        full_with_token,
        format!(
            "Relevant skills:\n- Required: sql-opt \u{2014} sql-opt\n\
             Load with load_skill(skill_id, session_token=\"{token}\").\n"
        )
    );
    assert_eq!(
        compact_with_token,
        format!("Load with load_skill(\"sql-opt\", session_token=\"{token}\").\n")
    );
    assert_eq!(untouched_empty, "");
    assert_eq!(untouched_bad_token, full);
}

#[test]
fn session_start_policy_with_token_appends_line_only_for_valid_token() {
    // Arrange
    let token = "st_00112233445566778899aabbccddeeff";

    // Act
    let with_valid = session_start_policy_with_token(Some(token));
    let with_invalid = session_start_policy_with_token(Some("invalid"));
    let with_none = session_start_policy_with_token(None);

    // Assert
    assert_eq!(
        with_valid,
        format!(
            "{SESSION_START_SKILL_POLICY}\
             Session delivery token: {token} (pass as session_token to load_skill).\n"
        )
    );
    assert_eq!(with_invalid, SESSION_START_SKILL_POLICY);
    assert_eq!(with_none, SESSION_START_SKILL_POLICY);
}

#[test]
fn pack_with_session_token_footer_enforces_220_token_bound_on_full_and_compact() {
    // Arrange: 6 long skills fit without token (853B = 214 tok) but overflow with 53B token (906B = 227 tok).
    let token = "st_0123456789abcdef0123456789abcdef";
    let pad = "a".repeat(52);
    let candidates: Vec<Candidate> = (0..6)
        .map(|i| {
            let score = if i < 3 { 9_500 } else { 5_000 };
            cand("global", &format!("sql-{pad}-{i}"), score, 10)
        })
        .collect();
    let compact_only = PolicyParams {
        max_recommendation_tokens: 25,
        ..PolicyParams::default()
    };
    let short_req = [cand("global", "sql-opt", 9_500, 10)];

    // Act
    let without_extra = partition_and_pack(PolicyParams::default(), false, &candidates);
    let with_extra = partition_and_pack_with_footer_bytes(
        PolicyParams::default(),
        false,
        &candidates,
        SESSION_TOKEN_FOOTER_EXTRA_BYTES,
    );
    let emitted = render_frame_with_session_token(&with_extra.frame, token);
    let compact_exceeded = partition_and_pack_with_footer_bytes(
        compact_only,
        false,
        &short_req,
        SESSION_TOKEN_FOOTER_EXTRA_BYTES,
    );

    // Assert
    assert_eq!(
        emitted.len() - with_extra.frame.len(),
        SESSION_TOKEN_FOOTER_EXTRA_BYTES
    );
    assert_eq!(without_extra.optional.len(), 3);
    assert_eq!(with_extra.reason, PackReason::PackedFull);
    assert_eq!(with_extra.required.len(), 3);
    assert_eq!(with_extra.optional.len(), 2);
    assert!(
        !with_extra
            .optional
            .iter()
            .any(|c| c.skill_id.ends_with("-5"))
    );
    assert!(frame_tokens_ceil(&emitted) <= 220);
    // Compact frame is 32B + 53B = 85B (22 tok <= 25 tok) -> fits compact fallback cleanly.
    assert_eq!(compact_exceeded.reason, PackReason::PackedCompact);
    let compact_emitted = render_frame_with_session_token(&compact_exceeded.frame, token);
    assert!(frame_tokens_ceil(&compact_emitted) <= compact_only.max_recommendation_tokens);
}
