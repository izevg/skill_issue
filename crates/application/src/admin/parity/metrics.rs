use std::collections::{BTreeMap, BTreeSet};

use super::{Decision, Partition, Score};

pub struct PairedTurn<'a> {
    pub partitions: [&'a Partition; 2],
    pub scores: [&'a BTreeMap<String, Score>; 2],
    pub gold: &'a [String],
}

#[derive(Default)]
pub struct GoldMetrics {
    pub mae: Option<f64>,
    pub brier: Option<f64>,
    pub log_loss: Option<f64>,
    pub ece: Option<f64>,
    pub auroc: Option<f64>,
    pub abstention_f1: Option<f64>,
}

pub struct PairedMetrics {
    pub pairs: usize,
    pub top1: Option<f64>,
    pub top3: Option<f64>,
    pub nonempty_top1: Option<f64>,
    pub nonempty_top3: Option<f64>,
    pub pooled_spearman: Option<f64>,
    pub spearman_quartiles: [Option<f64>; 3],
    pub quadratic_kappa: Option<f64>,
    pub nominal_alpha: Option<f64>,
    pub abstention_agreement: Option<f64>,
    pub abstention_kappa: Option<f64>,
    pub inter_arm_mae: Option<f64>,
    pub inter_arm_maxae: Option<f64>,
    pub gold: [GoldMetrics; 2],
}

pub fn top3_jaccard(a: &[String], b: &[String]) -> f64 {
    let a: BTreeSet<_> = a.iter().collect();
    let b: BTreeSet<_> = b.iter().collect();
    let union = a.union(&b).count();
    if union == 0 {
        1.0
    } else {
        a.intersection(&b).count() as f64 / union as f64
    }
}

fn fraction(numerator: usize, denominator: usize) -> Option<f64> {
    (denominator != 0).then_some(numerator as f64 / denominator as f64)
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values.fold((0.0, 0_usize), |(sum, count), value| {
        (sum + value, count + 1)
    });
    (count != 0).then_some(sum / count as f64)
}

fn midranks(values: &[f64]) -> Vec<f64> {
    let mut order: Vec<_> = values.iter().enumerate().collect();
    order.sort_unstable_by(|(_, a), (_, b)| a.total_cmp(b));
    let mut ranks = vec![0.0; values.len()];
    let mut start = 0;
    for group in order.chunk_by(|(_, a), (_, b)| a == b) {
        let rank = (2 * start + group.len() + 1) as f64 / 2.0;
        for &(index, _) in group {
            ranks[index] = rank;
        }
        start += group.len();
    }
    ranks
}

pub fn spearman(pairs: &[[f64; 2]]) -> Option<f64> {
    let [a, b] =
        [0, 1].map(|arm| midranks(&pairs.iter().map(|pair| pair[arm]).collect::<Vec<_>>()));
    let center = (pairs.len() + 1) as f64 / 2.0;
    let (xy, xx, yy) = a
        .iter()
        .zip(b)
        .fold((0.0, 0.0, 0.0), |(xy, xx, yy), (a, b)| {
            let (x, y) = (a - center, b - center);
            (xy + x * y, xx + x * x, yy + y * y)
        });
    let denominator = (xx * yy).sqrt();
    (denominator > 0.0).then_some(xy / denominator)
}

struct ScoredUnit {
    scores: [f64; 2],
    classes: [usize; 2],
    gold: bool,
}

fn units(turn: &PairedTurn<'_>) -> Vec<ScoredUnit> {
    turn.scores[0]
        .iter()
        .filter_map(|(id, first)| {
            let other = turn.scores[1].get(id)?;
            let a = *turn.partitions[0].classes.get(id)?;
            let b = *turn.partitions[1].classes.get(id)?;
            Some(ScoredUnit {
                scores: [first.probability(), other.probability()],
                classes: [usize::from(a), usize::from(b)],
                gold: turn.gold.contains(id),
            })
        })
        .collect()
}

fn top1(turn: &PairedTurn<'_>) -> f64 {
    f64::from(turn.partitions[0].top3.first() == turn.partitions[1].top3.first())
}

fn top3(turn: &PairedTurn<'_>) -> f64 {
    top3_jaccard(&turn.partitions[0].top3, &turn.partitions[1].top3)
}

fn nonempty(turn: &&PairedTurn<'_>) -> bool {
    turn.partitions
        .iter()
        .any(|partition| !partition.top3.is_empty())
}

pub fn score_metrics(turns: &[PairedTurn<'_>]) -> PairedMetrics {
    let vectors: Vec<_> = turns.iter().map(units).collect();
    let pooled: Vec<_> = vectors.iter().flatten().collect();
    let scores: Vec<_> = pooled.iter().map(|unit| unit.scores).collect();
    let cls = coincidence(pooled.iter().map(|unit| unit.classes));
    let abstentions: Vec<_> = turns
        .iter()
        .map(|turn| turn.partitions.map(|p| p.decision == Decision::Abstain))
        .collect();
    let matches = abstentions.iter().filter(|[a, b]| a == b).count();
    let delta = |&[a, b]: &[f64; 2]| (a - b).abs();
    PairedMetrics {
        pairs: turns.len(),
        top1: mean(turns.iter().map(top1)),
        top3: mean(turns.iter().map(top3)),
        nonempty_top1: mean(turns.iter().filter(nonempty).map(top1)),
        nonempty_top3: mean(turns.iter().filter(nonempty).map(top3)),
        pooled_spearman: spearman(&scores),
        spearman_quartiles: quartiles(&vectors),
        // A common scale on the weights cancels in the observed-to-expected ratio.
        quadratic_kappa: kappa(&cls, |i, j| i.abs_diff(j).pow(2) as f64),
        nominal_alpha: alpha(&cls),
        abstention_agreement: fraction(matches, turns.len()),
        abstention_kappa: kappa(
            &coincidence(abstentions.iter().map(|pair| pair.map(usize::from))),
            |i, j| f64::from(i != j),
        ),
        inter_arm_mae: mean(scores.iter().map(delta)),
        inter_arm_maxae: scores.iter().map(delta).max_by(f64::total_cmp),
        gold: [0, 1].map(|arm| gold_metrics(&pooled, turns, &abstentions, arm)),
    }
}

fn quartiles(vectors: &[Vec<ScoredUnit>]) -> [Option<f64>; 3] {
    let mut correlations: Vec<_> = vectors
        .iter()
        .filter_map(|turn| spearman(&turn.iter().map(|unit| unit.scores).collect::<Vec<_>>()))
        .collect();
    correlations.sort_by(f64::total_cmp);
    [1, 2, 3].map(|p| {
        (correlations.len() * p)
            .div_ceil(4)
            .checked_sub(1)
            .and_then(|index| correlations.get(index))
            .copied()
    })
}

type Counts = [[usize; 3]; 3];

fn coincidence(pairs: impl Iterator<Item = [usize; 2]>) -> Counts {
    let mut counts = [[0; 3]; 3];
    for [a, b] in pairs {
        counts[a][b] += 1;
    }
    counts
}

fn marginals(counts: &Counts) -> ([usize; 3], [usize; 3], usize) {
    let indices = [0, 1, 2];
    let a = counts.map(|row| row.into_iter().sum());
    let b = indices.map(|j| counts.iter().map(|row| row[j]).sum());
    (a, b, a.into_iter().sum())
}

fn kappa(counts: &Counts, loss: fn(usize, usize) -> f64) -> Option<f64> {
    let (rows, cols, n) = marginals(counts);
    let (mut observed, mut expected) = (0.0, 0.0);
    for (i, row) in counts.iter().enumerate() {
        for (j, &count) in row.iter().enumerate() {
            observed += loss(i, j) * count as f64 * n as f64;
            expected += loss(i, j) * rows[i] as f64 * cols[j] as f64;
        }
    }
    agreement(observed, expected)
}

fn alpha(counts: &Counts) -> Option<f64> {
    let (rows, cols, n) = marginals(counts);
    let pooled = [0, 1, 2].map(|i| rows[i] + cols[i]);
    let total = 2.0 * n as f64;
    let expected = pooled
        .iter()
        .map(|&size| size as f64 * (total - size as f64))
        .sum();
    let mismatches = n - (0..3).map(|i| counts[i][i]).sum::<usize>();
    agreement(mismatches as f64 * 2.0 * (total - 1.0), expected)
}

fn agreement(observed: f64, expected: f64) -> Option<f64> {
    (expected > 0.0).then_some(1.0 - observed / expected)
}

fn gold_metrics(
    units: &[&ScoredUnit],
    turns: &[PairedTurn<'_>],
    abstentions: &[[bool; 2]],
    arm: usize,
) -> GoldMetrics {
    let scores: Vec<_> = units
        .iter()
        .map(|unit| (unit.scores[arm], unit.gold))
        .collect();
    GoldMetrics {
        mae: mean(
            scores
                .iter()
                .map(|&(score, gold)| (score - f64::from(gold)).abs()),
        ),
        brier: mean(
            scores
                .iter()
                .map(|&(score, gold)| (score - f64::from(gold)).powi(2)),
        ),
        log_loss: mean(scores.iter().map(|&(score, gold)| log_loss(score, gold))),
        ece: ece(&scores),
        auroc: auroc(&scores),
        abstention_f1: f1(turns
            .iter()
            .zip(abstentions)
            .map(|(turn, decision)| (decision[arm], turn.gold.is_empty()))),
    }
}

fn log_loss(score: f64, gold: bool) -> f64 {
    let probability = if gold { score } else { 1.0 - score };
    -probability.clamp(1e-7, 1.0 - 1e-7).ln()
}

fn ece(scores: &[(f64, bool)]) -> Option<f64> {
    let mut errors = [0.0_f64; 10];
    for (score, gold) in scores {
        errors[((score * 10.0) as usize).min(9)] += score - f64::from(*gold);
    }
    (!scores.is_empty())
        .then_some(errors.into_iter().map(f64::abs).sum::<f64>() / scores.len() as f64)
}

fn auroc(scores: &[(f64, bool)]) -> Option<f64> {
    let ranks = midranks(&scores.iter().map(|&(score, _)| score).collect::<Vec<_>>());
    let (positive, rank_sum) = scores
        .iter()
        .zip(ranks)
        .filter(|((_, gold), _)| *gold)
        .fold((0_usize, 0.0), |(count, sum), (_, rank)| {
            (count + 1, sum + rank)
        });
    let p = positive as f64;
    let negatives = (scores.len() - positive) as f64;
    (p * negatives > 0.0).then_some((rank_sum - p * (p + 1.0) / 2.0) / (p * negatives))
}

fn f1(pairs: impl Iterator<Item = (bool, bool)>) -> Option<f64> {
    let (tp2, count) = pairs.fold((0, 0), |(tp2, count), (predicted, actual)| {
        (
            tp2 + 2 * usize::from(predicted && actual),
            count + usize::from(predicted) + usize::from(actual),
        )
    });
    fraction(tp2, count)
}
