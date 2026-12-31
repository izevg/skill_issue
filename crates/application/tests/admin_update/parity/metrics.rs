use std::collections::BTreeMap;

use skill_issue_application::admin::parity::{
    GoldMetrics, PairedTurn, Partition, Probability, Score, Thresholds, classify, score_metrics,
    spearman, top3_jaccard,
};

use super::close;

struct Turn {
    partitions: [Partition; 2],
    scores: [BTreeMap<String, Score>; 2],
    gold: Vec<String>,
}

impl Turn {
    fn new(scores: [[u16; 4]; 2], gold: &[&str]) -> Self {
        let scores = scores.map(|arm| {
            ["a", "b", "c", "d"]
                .into_iter()
                .zip(arm.map(|bps| Score::noul(Probability::from_bps(bps))))
                .map(|(id, score)| (id.into(), score))
                .collect()
        });
        Self {
            partitions: scores
                .each_ref()
                .map(|arm| classify(arm, Thresholds::default())),
            scores,
            gold: gold.iter().map(|&id| id.into()).collect(),
        }
    }

    fn paired(&self) -> PairedTurn<'_> {
        PairedTurn {
            partitions: self.partitions.each_ref(),
            scores: self.scores.each_ref(),
            gold: &self.gold,
        }
    }
}

fn holdout() -> [Turn; 5] {
    [
        Turn::new(
            [[9000, 5500, 1000, 4000], [4500, 8000, 6500, 2000]],
            &["a", "d"],
        ),
        Turn::new([[1000, 2000, 3000, 3000], [8500, 6500, 4500, 2000]], &[]),
        Turn::new(
            [[6500, 9000, 5000, 1000], [1000, 3000, 2000, 2000]],
            &["b", "c"],
        ),
        Turn::new([[2500, 1000, 2500, 2000], [2000, 2500, 3000, 1000]], &[]),
        Turn::new([[0, 0, 10_000, 10_000], [1000; 4]], &["a", "d"]),
    ]
}

#[test]
fn ranking_agreement_distinguishes_joint_abstention_from_a_nonempty_overlap() {
    // Arrange
    let turns = holdout();

    // Act
    let metrics = score_metrics(&turns.each_ref().map(Turn::paired));

    // Assert
    assert_eq!(metrics.pairs, 5);
    close(metrics.top1, 1.0 / 5.0);
    close(metrics.top3, (1.0 + 0.5) / 5.0);
    close(metrics.nonempty_top1, 0.0);
    close(metrics.nonempty_top3, 0.5 / 4.0);
}

#[test]
fn rank_correlation_uses_midranks_and_omits_constant_turns_from_quartiles() {
    // Arrange
    let turns = holdout();

    // Act
    let metrics = score_metrics(&turns.each_ref().map(Turn::paired));

    // Assert
    close(metrics.pooled_spearman, -0.077_736_471_429_210_72);
    // The four defined correlations in ascending order are -3/sqrt(10), 0, 2/sqrt(90), 1/sqrt(10).
    let [lower, median, upper] = metrics.spearman_quartiles;
    close(lower, -3.0 / 10.0_f64.sqrt());
    close(median, 0.0);
    close(upper, 2.0 / 90.0_f64.sqrt());
}

#[test]
fn class_agreement_adjusts_for_different_marginal_distributions() {
    // Arrange
    let turns = holdout();

    // Act
    let metrics = score_metrics(&turns.each_ref().map(Turn::paired));

    // Assert
    close(metrics.quadratic_kappa, -5.0 / 28.0);
    close(metrics.nominal_alpha, -59.0 / 409.0);
}

#[test]
fn abstention_agreement_adjusts_for_each_arms_abstention_rate() {
    // Arrange
    let turns = holdout();

    // Act
    let metrics = score_metrics(&turns.each_ref().map(Turn::paired));

    // Assert
    close(metrics.abstention_agreement, 2.0 / 5.0);
    close(metrics.abstention_kappa, -2.0 / 13.0);
}

#[test]
fn inter_arm_errors_measure_absolute_gaps_in_either_direction() {
    // Arrange
    let turns = holdout();

    // Act
    let metrics = score_metrics(&turns.each_ref().map(Turn::paired));

    // Assert
    close(metrics.inter_arm_mae, 17.0 / 50.0);
    close(metrics.inter_arm_maxae, 0.90);
}

fn assert_gold(metrics: GoldMetrics, expected: [f64; 6]) {
    close(metrics.mae, expected[0]);
    close(metrics.brier, expected[1]);
    close(metrics.log_loss, expected[2]);
    close(metrics.ece, expected[3]);
    close(metrics.auroc, expected[4]);
    close(metrics.abstention_f1, expected[5]);
}

#[test]
fn gold_metrics_use_labels_and_probabilities_from_the_correct_arm() {
    // Arrange
    let turns = holdout();

    // Act
    let [a, b] = score_metrics(&turns.each_ref().map(Turn::paired)).gold;

    // Assert
    // A makes two impossible predictions capped at -ln(1e-7). AUROC gives half credit for ties.
    assert_gold(
        a,
        [0.32, 0.189, 1.903_056_173_221_180_1, 0.25, 31.0 / 42.0, 1.0],
    );
    assert_gold(
        b,
        [
            0.48,
            0.32075,
            0.888_289_769_571_870_2,
            0.28,
            11.0 / 28.0,
            0.4,
        ],
    );
}

#[test]
fn empty_holdout_has_no_estimates() {
    // Arrange
    let turns = [];

    // Act
    let metrics = score_metrics(&turns);

    // Assert
    assert_eq!(metrics.pairs, 0);
    assert_eq!(metrics.spearman_quartiles, [None; 3]);
    assert_eq!(metrics.abstention_agreement, None);
    assert_eq!(metrics.quadratic_kappa, None);
    assert_eq!(metrics.nominal_alpha, None);
    assert_eq!(metrics.gold[0].auroc, None);
    assert_eq!(metrics.gold[0].ece, None);
}

#[test]
fn holdout_without_gold_positives_cannot_estimate_auc() {
    // Arrange
    let turn = Turn::new([[9000, 7000, 5000, 0], [3000, 5500, 6000, 7000]], &[]);

    // Act
    let metrics = score_metrics(&[turn.paired()]);

    // Assert
    assert_eq!(metrics.gold.each_ref().map(|arm| arm.auroc), [None; 2]);
}

#[test]
fn holdout_without_gold_negatives_cannot_estimate_auc() {
    // Arrange
    let turn = Turn::new(
        [[6000, 3000, 8000, 4000], [2000, 4000, 7000, 6000]],
        &["a", "b", "c", "d"],
    );

    // Act
    let metrics = score_metrics(&[turn.paired()]);

    // Assert
    assert_eq!(metrics.gold.each_ref().map(|arm| arm.auroc), [None; 2]);
}

#[test]
fn spearman_is_undefined_if_only_one_arm_has_variable_ranks() {
    // Arrange
    let pairs = [[0.1, 0.4], [0.6, 0.4], [0.2, 0.4]];

    // Act
    let correlation = spearman(&pairs);

    // Assert
    assert_eq!(correlation, None);
}

#[test]
fn top3_jaccard_counts_unique_ids_across_both_arms() {
    // Arrange
    let a = ["a".into(), "a".into(), "b".into()];
    let b = ["a".into(), "c".into()];

    // Act
    let similarity = top3_jaccard(&a, &b);

    // Assert
    close(Some(similarity), 1.0 / 3.0);
}
