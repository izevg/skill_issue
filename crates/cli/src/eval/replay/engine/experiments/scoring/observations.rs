use serde_json::{Value, json};
use skill_issue_application::admin::parity::{Partition, Probability, Thresholds};
use skill_issue_domain::activation::PolicyParams;

use super::super::super::stub::Trace;
use super::Failure;

pub(in crate::eval::replay::engine::experiments) fn thresholds(
    policy: PolicyParams,
) -> Result<Thresholds, Failure> {
    let decimal = |bps| Probability::parse(&format!("0.{bps:04}"));
    let cutoff = |bps| {
        if bps == 10_000 {
            Probability::parse("1")
        } else {
            decimal(bps)
        }
    };
    Ok(Thresholds::new(
        cutoff(policy.req_enter_bps)?,
        cutoff(policy.opt_enter_bps)?,
        Probability::parse("0.70")?,
        [policy.max_required, policy.max_optional],
    )?)
}

pub(in crate::eval::replay::engine::experiments) fn record_partition(
    partition: &Partition,
    observed: &mut Value,
) {
    let required = &partition.required;
    let optional = &partition.optional;
    observed["raw_partition"] = json!({"required":required,"optional":optional});
    let recommended: Vec<_> = required.iter().chain(optional).collect();
    observed["required"] = json!(required);
    observed["optional"] = json!(optional);
    observed["recommended"] = json!(recommended);
    observed["delivery_state"] = json!(
        recommended
            .iter()
            .map(|id| (*id, "recommended"))
            .collect::<std::collections::BTreeMap<_, _>>()
    );
    observed["abstain_recorded"] = json!(recommended.is_empty());
    observed["verdict_status"] = json!(if recommended.is_empty() {
        "NO_SKILL_NEEDED"
    } else {
        "SCORED"
    });
}

pub(in crate::eval::replay::engine::experiments) fn ranked_metrics(
    trace: &Trace,
    retrieval_order: Option<&[String]>,
    gold: &[Value],
    observed: &mut Value,
) {
    let mut ranked: Vec<_> = trace.scores.iter().collect();
    ranked.sort_by(|(a, score), (b, other)| other.raw.cmp(&score.raw).then_with(|| a.cmp(b)));
    let order: Vec<_> = retrieval_order.map_or_else(
        || ranked.into_iter().map(|(id, _)| id).collect(),
        |keys| keys.iter().collect(),
    );
    let mut matches = 0;
    let mut ranks = serde_json::Map::new();
    for (index, id) in order.into_iter().enumerate() {
        if gold.iter().any(|expected| expected == id) {
            ranks.insert(id.clone(), json!(index + 1));
            matches += usize::from(index < 5);
        }
    }
    observed["gold_recall_at_5"] = json!(matches as f64 / gold.len() as f64);
    observed["gold_precision_at_5"] = json!(matches as f64 / 5.0);
    observed["gold_rank_max"] = json!(ranks);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sixth_ranked_gold_skill_does_not_count_at_five() {
        // Arrange
        let ranking = ["a", "b", "c", "d", "e", "f"].map(String::from);
        let gold = [json!("e"), json!("f")];
        let mut result = json!({});

        // Act
        ranked_metrics(&Trace::default(), Some(&ranking), &gold, &mut result);

        // Assert
        assert_eq!(
            result,
            json!({
                "gold_recall_at_5":0.5,
                "gold_precision_at_5":0.2,
                "gold_rank_max":{"e":5,"f":6},
            })
        );
    }
}
