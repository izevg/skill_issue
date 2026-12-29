//! Formal-correspondence tests for `activation` (`THM-ACT-*`, `THM-RANK-*`) and `retrieval`.

use std::collections::BTreeSet;

use skill_issue_domain::DomainError;
use skill_issue_domain::activation::{
    ActivationStatus, Candidate, PackReason, PolicyParams, ScoreProvenance, Tier,
    classify_with_hysteresis, ema_update_bps, evaluate_push, frame_tokens_ceil, partition_and_pack,
    quantize_decimal_bps, quantize_rational_bps, quantize_score_bps, sort_candidates,
};
use skill_issue_domain::retrieval::{
    JudgeContextInput, ShortlistCandidate, ShortlistOutcome, enrich_tokens_ru_en,
    keyword_rank_score, pack_judge_state, select_shortlist, tokenize_query, topic_drift_bps,
};

fn cand(scope: &str, id: &str, score: u16, priority: u16) -> Candidate {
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

fn short_cand(scope: &str, id: &str, desc: &str, kw: &[&str]) -> ShortlistCandidate {
    ShortlistCandidate {
        scope_root_id: scope.to_string(),
        skill_id: id.to_string(),
        name: id.to_string(),
        description: desc.to_string(),
        keywords: kw.iter().map(|s| (*s).to_string()).collect(),
        lex_score_bps: 0,
    }
}

#[test]
fn quantize_handles_signed_zero_rounding_and_non_finite() -> Result<(), DomainError> {
    assert_eq!(quantize_score_bps(-0.0)?, 0);
    assert_eq!(quantize_score_bps(0.0)?, 0);
    assert_eq!(quantize_score_bps(-0.5)?, 0);
    assert_eq!(quantize_score_bps(1.5)?, 10_000);
    assert_eq!(quantize_score_bps(0.35005)?, 3_501);
    assert_eq!(quantize_score_bps(0.64995)?, 6_500);
    assert_eq!(quantize_score_bps(0.350049999)?, 3_500);
    assert_eq!(quantize_score_bps(0.35015)?, 3_502);
    assert_eq!(quantize_score_bps(1.0 / 32.0)?, 313);
    assert_eq!(quantize_decimal_bps("0.00005")?, 1);
    assert_eq!(quantize_rational_bps(1, 32)?, 313);
    assert_eq!(
        quantize_score_bps(f64::NAN),
        Err(DomainError::NonFiniteScore)
    );
    assert_eq!(
        quantize_score_bps(f64::INFINITY),
        Err(DomainError::NonFiniteScore)
    );
    Ok(())
}

#[test]
fn cross_scope_tiebreak_orders_deterministically() {
    let global_b = cand("global", "b", 7_000, 10);
    let global_a = cand("global", "a", 7_000, 10);
    let project_z = cand("project:1", "z", 7_000, 100);
    let higher = cand("global", "c", 8_000, 10);

    let ranked = sort_candidates(&[global_b, project_z, global_a, higher]);
    let ids: Vec<&str> = ranked.iter().map(|c| c.skill_id.as_str()).collect();

    assert_eq!(ids, vec!["c", "z", "a", "b"]);
}

#[test]
fn ema_is_bounded_and_hysteresis_holds_deadband() {
    let params = PolicyParams::default();

    assert_eq!(ema_update_bps(10_000, 10_000, 7_000), 10_000);
    assert_eq!(ema_update_bps(0, 0, 7_000), 0);
    assert_eq!(ema_update_bps(5_000, 8_000, 7_000), 7_100);
    assert_eq!(
        classify_with_hysteresis(params, Tier::Required, 6_000, false, false),
        Tier::Required
    );
    assert_eq!(
        classify_with_hysteresis(params, Tier::None, 6_000, false, false),
        Tier::Optional
    );
    assert_eq!(
        classify_with_hysteresis(params, Tier::Optional, 2_800, false, false),
        Tier::Optional
    );
    assert_eq!(
        classify_with_hysteresis(params, Tier::Optional, 2_499, false, false),
        Tier::None
    );
    assert_eq!(
        classify_with_hysteresis(params, Tier::Required, 6_000, true, false),
        Tier::Optional
    );
}

#[test]
fn symmetric_conflict_exclusion_blocks_both_in_required() {
    let mut a = cand("global", "alpha", 9_000, 10);
    let b = cand("global", "beta", 8_500, 10);
    a.conflicts_with
        .push(("global".to_string(), "beta".to_string()));

    let res = evaluate_push(PolicyParams::default(), false, &[b, a]);

    assert_eq!(res.status, ActivationStatus::Scored);
    assert_eq!(res.required.len(), 1);
    assert_eq!(res.required[0].skill_id, "alpha");
}

#[test]
fn prereq_cycle_terminates_and_overflow_fills_optional_cap() {
    let mut r1 = cand("global", "r1", 9_000, 10);
    let mut r2 = cand("global", "r2", 8_800, 10);
    let r3 = cand("global", "r3", 8_600, 10);
    let r4 = cand("global", "r4", 8_400, 10);
    let mut p1 = cand("global", "p1", 4_000, 10);
    let mut p2 = cand("global", "p2", 3_900, 10);
    r1.requires.push(("global".to_string(), "p1".to_string()));
    r2.requires.push(("global".to_string(), "p2".to_string()));
    p1.requires.push(("global".to_string(), "p2".to_string()));
    p2.requires.push(("global".to_string(), "p1".to_string()));

    let packed = partition_and_pack(PolicyParams::default(), false, &[r1, r2, r3, r4, p1, p2]);

    assert_eq!(packed.required.len(), 3);
    assert_eq!(packed.optional.len(), 3);
    assert_eq!(packed.optional[0].skill_id, "p1");
    assert_eq!(packed.optional[1].skill_id, "p2");
    assert_eq!(packed.optional[2].skill_id, "r4");
}

#[test]
fn exact_69_byte_frame_edge_respects_token_budget() {
    // Full frame for "alpha" is 74 UTF-8 bytes (19 tokens), compact frame is 30 bytes (8 tokens).
    let item = cand("global", "alpha", 9_000, 10);
    let full_params = PolicyParams {
        max_recommendation_tokens: 18,
        ..PolicyParams::default()
    };
    let tight_params = PolicyParams {
        max_recommendation_tokens: 7,
        ..PolicyParams::default()
    };

    let compact = partition_and_pack(full_params, false, std::slice::from_ref(&item));
    let exceeded = partition_and_pack(tight_params, false, &[item]);

    assert_eq!(compact.reason, PackReason::PackedCompact);
    assert!(frame_tokens_ceil(&compact.frame) <= 18);
    assert_eq!(exceeded.reason, PackReason::BudgetExceeded);
    assert!(exceeded.required.is_empty());
    assert!(exceeded.optional.is_empty());
}

#[test]
fn small_catalog_online_passes_through_without_lexical_floor() {
    let items = vec![short_cand("global", "alpha", "SQL migrations", &["sql"])];

    let online = select_shortlist(
        "\u{043f}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}",
        &items,
        64,
        false,
    );
    let lexical = select_shortlist("zzzzunmatched", &items, 64, true);

    assert_eq!(online, ShortlistOutcome::FullPassThrough(items));
    assert_eq!(lexical, ShortlistOutcome::EmptyLexical);
}

#[test]
fn ru_en_enrichment_keyword_rank_and_topic_drift() {
    let toks = tokenize_query("docx-ooxml \u{0442}\u{0435}\u{0441}\u{0442}");
    let enriched = enrich_tokens_ru_en(&toks);
    let item = short_cand("global", "sql-skill", "database migrations", &["sql"]);
    let mut a = BTreeSet::new();
    a.insert("rust".to_string());
    let empty = BTreeSet::new();

    assert!(enriched.contains(&"docx-ooxml".to_string()));
    assert!(enriched.contains(&"test".to_string()));
    assert_eq!(keyword_rank_score("sql", &item), 26);
    assert_eq!(topic_drift_bps(&empty, Some(&empty)), 0);
    assert_eq!(topic_drift_bps(&a, None), 10_000);
    assert_eq!(topic_drift_bps(&a, Some(&a)), 0);
}

#[test]
fn judge_state_redacts_secrets_and_gates_read_domains() {
    let off = pack_judge_state(&JudgeContextInput {
        current_request: "fix token sk-secret12345 please",
        project_instructions: Some("be concise"),
        dialogue_turns: &["prev turn"],
        read_domain_tags: &["rust", "sql"],
        allow_read_signals: false,
        state_max_chars: 1_000,
    });
    let on = pack_judge_state(&JudgeContextInput {
        current_request: "fix bug",
        project_instructions: None,
        dialogue_turns: &[],
        read_domain_tags: &["rust", "sql"],
        allow_read_signals: true,
        state_max_chars: 1_000,
    });

    assert!(!off.contains("sk-secret12345"));
    assert!(off.contains("[REDACTED]"));
    assert!(!off.contains("READ DOMAINS:"));
    assert!(on.ends_with("READ DOMAINS: rust, sql"));
}
