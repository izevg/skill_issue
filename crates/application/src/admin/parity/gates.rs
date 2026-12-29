/// Frozen cost policy for a live parity comparison.
#[derive(Debug, Clone, Copy)]
pub enum CostPolicy {
    Missing,
    ReportOnly,
    Cap(Option<f64>),
}

/// Inputs to the ordered parity decision table, already restricted to the locked holdout.
#[derive(Debug, Clone, Copy)]
pub struct GateMetrics {
    pub unsafe_provenance: bool,
    pub secret_leak: bool,
    pub holdout_turns: usize,
    pub invalid_rates: [f64; 2],
    pub error_rates: [f64; 2],
    pub p95: [Option<f64>; 2],
    pub cost_policy: CostPolicy,
    pub cost_b: Option<f64>,
    pub spearman: Option<f64>,
    pub top1: Option<f64>,
    pub quadratic_kappa: Option<f64>,
    pub nominal_alpha: Option<f64>,
    pub abstention_agreement: Option<f64>,
    pub abstention_kappa: Option<f64>,
    pub abstention_f1_delta: Option<f64>,
    pub auroc_delta: Option<f64>,
    pub gold_mae_b: Option<f64>,
    pub brier_delta: Option<f64>,
    pub ece_delta: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Verdict {
    pub name: &'static str,
    pub precedence: u8,
    pub threshold_calibration_predicate: bool,
}

fn floors<const N: usize>(tests: [(Option<f64>, f64); N]) -> bool {
    tests
        .into_iter()
        .all(|(value, bound)| value.is_some_and(|value| value >= bound))
}

impl GateMetrics {
    fn thresholds_pass(self) -> bool {
        floors([
            (self.quadratic_kappa, 0.80),
            (self.nominal_alpha, 0.80),
            (self.abstention_agreement, 0.90),
            (self.abstention_kappa, 0.70),
            (self.abstention_f1_delta, -0.02),
        ])
    }

    fn probability_passes(self) -> bool {
        floors([
            (self.gold_mae_b.map(|v| -v), -0.10),
            (self.brier_delta.map(|v| -v), -0.02),
            (self.ece_delta.map(|v| -v), -0.02),
        ])
    }

    fn metrics_known(self) -> bool {
        [
            self.p95[0],
            self.p95[1],
            self.spearman,
            self.top1,
            self.quadratic_kappa,
            self.nominal_alpha,
            self.abstention_agreement,
            self.abstention_kappa,
            self.abstention_f1_delta,
            self.auroc_delta,
            self.gold_mae_b,
            self.brier_delta,
            self.ece_delta,
        ]
        .into_iter()
        .all(|value| value.is_some_and(f64::is_finite))
    }

    fn divergent(self) -> bool {
        let tests = [
            (self.spearman, 0.75),
            (self.top1, 0.75),
            (self.abstention_kappa, 0.60),
            (self.abstention_f1_delta, -0.05),
            (self.auroc_delta, -0.05),
        ];
        self.holdout_turns >= 120
            && tests
                .into_iter()
                .any(|(value, floor)| value.is_some_and(|v| v < floor))
    }

    fn cost_gate(self) -> Option<(&'static str, u8)> {
        match (self.cost_policy, self.cost_b) {
            (CostPolicy::Cap(Some(cap)), Some(cost)) if cost > cap => Some(("REJECT_COST", 3)),
            (CostPolicy::Cap(Some(_)), Some(_)) | (CostPolicy::ReportOnly, _) => None,
            _ => Some(("INCONCLUSIVE", 3)),
        }
    }

    fn promotion_eligible(self) -> bool {
        self.holdout_turns >= 120
            && self.metrics_known()
            && floors([(self.spearman, 0.85), (self.top1, 0.85)])
            && self.cost_gate().is_none()
    }
}

pub fn evaluate_gates(metrics: GateMetrics) -> Verdict {
    let eligible = metrics.promotion_eligible();
    let calibration = eligible && metrics.auroc_delta.is_some_and(|value| value.abs() <= 0.02);
    let thresholds = metrics.thresholds_pass();
    let probability = metrics.probability_passes();
    let threshold_calibration_predicate = calibration && probability && !thresholds;
    let (name, precedence) = rejection(metrics).unwrap_or({
        match (
            eligible && thresholds && probability,
            threshold_calibration_predicate,
            calibration && !probability,
        ) {
            (true, _, _) => ("DROP_IN_PARITY", 5),
            (_, true, _) => ("NEEDS_THRESHOLD_CALIBRATION", 6),
            (_, _, true) => ("NEEDS_PROBABILITY_CALIBRATION", 6),
            _ => ("INCONCLUSIVE", 7),
        }
    });
    Verdict {
        name,
        precedence,
        threshold_calibration_predicate,
    }
}

fn rejection(metrics: GateMetrics) -> Option<(&'static str, u8)> {
    if metrics.unsafe_provenance
        || metrics.secret_leak
        || metrics.invalid_rates.into_iter().any(|rate| rate > 0.01)
    {
        return Some(("REJECT_UNSAFE", 1));
    }
    if metrics.error_rates.into_iter().any(|rate| rate > 0.02)
        || metrics.p95.into_iter().flatten().any(|rtt| rtt > 2000.0)
    {
        return Some(("REJECT_OPERATIONAL", 2));
    }
    metrics
        .cost_gate()
        .or_else(|| metrics.divergent().then_some(("REJECT_DIVERGENT", 4)))
}
