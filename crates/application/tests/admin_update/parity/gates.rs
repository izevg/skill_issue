use skill_issue_application::admin::parity::{CostPolicy, GateMetrics, evaluate_gates};

fn passing() -> GateMetrics {
    GateMetrics {
        unsafe_provenance: false,
        secret_leak: false,
        holdout_turns: 120,
        invalid_rates: [0.01; 2],
        error_rates: [0.02; 2],
        p95: [Some(2000.0); 2],
        cost_policy: CostPolicy::Cap(Some(0.50)),
        cost_b: Some(0.50),
        spearman: Some(0.85),
        top1: Some(0.85),
        quadratic_kappa: Some(0.80),
        nominal_alpha: Some(0.80),
        abstention_agreement: Some(0.90),
        abstention_kappa: Some(0.70),
        abstention_f1_delta: Some(-0.02),
        auroc_delta: Some(-0.02),
        gold_mae_b: Some(0.10),
        brier_delta: Some(0.02),
        ece_delta: Some(0.02),
    }
}

macro_rules! verdict {
    ($case:ident, $expected:expr, {$($field:ident: $value:expr),* $(,)?}) => {
        #[test]
        fn $case() {
            // Arrange
            let metrics = GateMetrics {
                $($field: $value,)*
                ..passing()
            };

            // Act
            let outcome = evaluate_gates(metrics);

            // Assert
            assert_eq!(
                (outcome.name, outcome.precedence, outcome.threshold_calibration_predicate),
                $expected
            );
        }
    };
}

#[test]
fn limits_and_promotion_floors_are_inclusive() {
    // Arrange
    let metrics = passing();

    // Act
    let outcome = evaluate_gates(metrics);

    // Assert
    assert_eq!(
        (
            outcome.name,
            outcome.precedence,
            outcome.threshold_calibration_predicate
        ),
        ("DROP_IN_PARITY", 5, false)
    );
}

verdict!(unsafe_provenance_outranks_operational_and_cost_failures, ("REJECT_UNSAFE", 1, false), {
    unsafe_provenance: true, error_rates: [0.09; 2], cost_b: Some(0.51)
});
verdict!(secret_leak_rejects_an_otherwise_eligible_holdout, ("REJECT_UNSAFE", 1, false), {
    secret_leak: true
});
verdict!(invalid_rate_above_limit_rejects_either_arm, ("REJECT_UNSAFE", 1, false), {
    invalid_rates: [0.0, 0.011]
});
verdict!(error_rate_outranks_cost, ("REJECT_OPERATIONAL", 2, false), {
    error_rates: [0.021, 0.0], cost_b: Some(0.51)
});
verdict!(warm_p95_above_limit_rejects_either_arm, ("REJECT_OPERATIONAL", 2, false), {
    p95: [Some(1000.0), Some(2001.0)]
});
verdict!(rates_below_the_limits_allow_promotion, ("DROP_IN_PARITY", 5, false), {
    invalid_rates: [0.0, 0.005], error_rates: [0.01, 0.0]
});
verdict!(cost_above_cap_outranks_divergence, ("REJECT_COST", 3, false), {
    cost_b: Some(0.51), spearman: Some(0.40)
});
verdict!(cost_below_cap_can_promote, ("DROP_IN_PARITY", 5, false), {
    cost_b: Some(0.49)
});
verdict!(report_only_policy_allows_missing_cost, ("DROP_IN_PARITY", 5, false), {
    cost_policy: CostPolicy::ReportOnly, cost_b: None
});
verdict!(missing_cost_cap_blocks_promotion, ("INCONCLUSIVE", 3, false), {
    cost_policy: CostPolicy::Cap(None)
});
verdict!(missing_cost_under_a_cap_blocks_promotion, ("INCONCLUSIVE", 3, false), {
    cost_b: None
});
verdict!(missing_cost_policy_blocks_promotion, ("INCONCLUSIVE", 3, false), {
    cost_policy: CostPolicy::Missing
});
verdict!(divergence_requires_a_large_enough_holdout, ("INCONCLUSIVE", 7, false), {
    holdout_turns: 119, spearman: Some(0.74)
});
verdict!(perfect_metrics_cannot_promote_a_small_holdout, ("INCONCLUSIVE", 7, false), {
    holdout_turns: 119
});
verdict!(rank_correlation_below_divergence_floor_rejects, ("REJECT_DIVERGENT", 4, false), {
    spearman: Some(0.74)
});
verdict!(rank_correlation_at_divergence_floor_is_inconclusive, ("INCONCLUSIVE", 7, false), {
    spearman: Some(0.75)
});
verdict!(top1_between_divergence_and_promotion_is_inconclusive, ("INCONCLUSIVE", 7, false), {
    top1: Some(0.80)
});
verdict!(abstention_f1_below_divergence_floor_rejects, ("REJECT_DIVERGENT", 4, true), {
    abstention_f1_delta: Some(-0.051)
});
verdict!(auroc_below_divergence_floor_rejects, ("REJECT_DIVERGENT", 4, false), {
    auroc_delta: Some(-0.051)
});
verdict!(unknown_latency_blocks_promotion, ("INCONCLUSIVE", 7, false), {
    p95: [Some(500.0), None]
});
verdict!(nonfinite_agreement_blocks_promotion, ("INCONCLUSIVE", 7, false), {
    abstention_agreement: Some(f64::INFINITY)
});
verdict!(threshold_calibration_requires_probability_parity, ("NEEDS_PROBABILITY_CALIBRATION", 6, false), {
    quadratic_kappa: Some(0.79), ece_delta: Some(0.021)
});
verdict!(threshold_calibration_accepts_auroc_delta_at_negative_limit, ("NEEDS_THRESHOLD_CALIBRATION", 6, true), {
    quadratic_kappa: Some(0.79)
});
verdict!(threshold_calibration_rejects_auroc_outside_calibration_band, ("INCONCLUSIVE", 7, false), {
    quadratic_kappa: Some(0.79), auroc_delta: Some(0.021)
});
verdict!(calibration_requires_promotion_eligibility, ("INCONCLUSIVE", 7, false), {
    quadratic_kappa: Some(0.79), top1: Some(0.84)
});
verdict!(probability_calibration_requires_auroc_parity, ("INCONCLUSIVE", 7, false), {
    auroc_delta: Some(0.021), gold_mae_b: Some(0.101)
});
verdict!(probability_calibration_when_mae_exceeds_limit, ("NEEDS_PROBABILITY_CALIBRATION", 6, false), {
    gold_mae_b: Some(0.101)
});
verdict!(probability_calibration_when_brier_exceeds_limit, ("NEEDS_PROBABILITY_CALIBRATION", 6, false), {
    brier_delta: Some(0.021)
});
verdict!(probability_calibration_when_ece_exceeds_limit, ("NEEDS_PROBABILITY_CALIBRATION", 6, false), {
    ece_delta: Some(0.021)
});
verdict!(better_brier_and_calibration_error_can_promote, ("DROP_IN_PARITY", 5, false), {
    brier_delta: Some(-0.10), ece_delta: Some(-0.10)
});
