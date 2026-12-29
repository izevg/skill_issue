use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::admin::parity::{
    CostPolicy, GateMetrics, Partition, evaluate_gates, spearman, top3_jaccard,
};

use crate::output::Failure;

use super::{Case, invalid, wire::object};

pub(super) fn verify(
    row: &Value,
    case: &Case,
    previous: &BTreeMap<String, Case>,
) -> Result<Value, Failure> {
    let expected = object(&row["expected_checks"])?;
    let mut observed = observations(case);
    if let Some(metrics) = row.get("gate_metrics") {
        let decision = evaluate_gates(gate_metrics(metrics, case.attestation_issue.is_some()));
        observed["expected_verdict"] = json!(decision.name);
        observed["precedence_rank"] = json!(decision.precedence);
        observed["threshold_calibration_predicate"] =
            json!(decision.threshold_calibration_predicate);
    }
    if let Some(reference) = expected.get("control_ref").and_then(Value::as_str) {
        let control = previous.get(reference).ok_or_else(invalid)?;
        compare_control(case, control, &mut observed)?;
        observed["control_ref"] = json!(reference);
        observed["variant"] = json!(variant(case, control));
    } else if expected.get("variant").is_some() {
        observed["variant"] = json!("control");
    }
    for (name, value) in expected {
        if observed.get(name) != Some(value) {
            return Err(Failure::new(
                6,
                "FIXTURE_ASSERTION_FAILED",
                &format!("Parity assertion failed in {} ({name})", case.id),
            ));
        }
    }
    Ok(json!({"case_id":case.id,"passed":true,"checks":expected.len(),"observed":observed}))
}

fn observations(case: &Case) -> Value {
    let [a, b] = &case.partitions;
    let [left, right] = &case.results;
    let same_winner = a.top3.first() == b.top3.first();
    let one = left.values.len() == 1 && right.values.len() == 1;
    let correlation = spearman(
        &left
            .values
            .iter()
            .filter_map(|(key, a)| Some([a.probability(), right.values.get(key)?.probability()]))
            .collect::<Vec<_>>(),
    );
    let cross_primitive = case.mode == "noul_vs_choice";
    let reason = if right.null_score {
        Some("present_null")
    } else if !right.missing.is_empty() {
        Some("omitted_key")
    } else {
        None
    };
    json!({
        "top1_match":same_winner,"abstain_match":a.decision == b.decision,
        "expected_winner":a.top3.first().filter(|_| same_winner),"deterministic_top1_winner":a.top3.first(),
        "tie_break_rule":"skill_id_asc","turn_decision":a.decision.as_str(),
        "decision_a":a.decision.as_str(),"decision_b":b.decision.as_str(),
        "top3_a":a.top3,"top3_b":b.top3,"top3_jaccard":top3_jaccard(&a.top3, &b.top3),
        "required_a":a.required,"required_b":b.required,"partition_a":a.classes,"partition_b":b.classes,
        "invalid_groups_b":right.invalid,"counted_in_invalid_rate":!right.invalid.is_empty(),
        "no_zero_imputation":!right.invalid.is_empty() && right.values.is_empty(),
        "invalid_kind":reason,"missing_keys":right.missing,
        "sentinel_veto_triggered":left.values.values().chain(right.values.values()).any(|score| score.vetoed()),
        "excluded_from_same_primitive_promotion":cross_primitive,"never_pool_primitives":cross_primitive,
        "per_turn_spearman":correlation,"single_candidate_excluded":one && correlation.is_none(),
        "included_in_pooled_spearman":one,"undefined_zero_variance":!one && correlation.is_none(),
        "gate_if_pooled_null":correlation.is_none().then_some("INCONCLUSIVE"),
        "reason":case.attestation_issue,"expected_verdict":case.attestation_issue.map(|_| "REJECT_UNSAFE"),
    })
}

fn comparison(a: &Partition, b: &Partition) -> Result<f64, Failure> {
    if !a.classes.keys().eq(b.classes.keys()) || a.classes.is_empty() {
        return Err(invalid());
    }
    let flipped = a
        .classes
        .iter()
        .filter(|(key, value)| b.classes.get(*key) != Some(*value))
        .count();
    Ok(flipped as f64 / a.classes.len() as f64)
}

fn compare_control(case: &Case, control: &Case, value: &mut Value) -> Result<(), Failure> {
    for (index, arm) in ["a", "b"].into_iter().enumerate() {
        value[format!("keyed_flip_rate_{arm}")] = json!(comparison(
            &case.partitions[index],
            &control.partitions[index]
        )?);
    }
    value["none_relative_recovers_pair"] = json!(
        case.partitions.iter().all(|p| p.required.len() == 2)
            && case
                .results
                .iter()
                .all(|arm| arm.values.values().any(|score| score.vetoed()))
    );
    Ok(())
}

fn variant(case: &Case, control: &Case) -> &'static str {
    let groups = |case: &Case| {
        case.groups
            .iter()
            .map(|(group, skills)| {
                let mut skills = skills.clone();
                skills.sort_unstable();
                (group.clone(), skills)
            })
            .collect::<BTreeMap<_, _>>()
    };
    if groups(case) == groups(control) {
        "reordered"
    } else {
        "regrouped"
    }
}

fn gate_metrics(value: &Value, unsafe_provenance: bool) -> GateMetrics {
    let metric = |key: &str| value[key].as_f64();
    let rate = |key: &str| metric(key).unwrap_or_default();
    let cost_policy = match value["cost_policy"].as_str() {
        Some("cap") => CostPolicy::Cap(metric("max_cost_usd_per_1k")),
        Some("report_only") => CostPolicy::ReportOnly,
        _ => CostPolicy::Missing,
    };
    GateMetrics {
        unsafe_provenance,
        secret_leak: value["secret_leak"] == true,
        holdout_turns: value["holdout_turns"].as_u64().unwrap_or_default() as usize,
        invalid_rates: [rate("invalid_rate_a"), rate("invalid_rate_b")],
        error_rates: [rate("error_rate_a"), rate("error_rate_b")],
        p95: [metric("warm_p95_ms_a"), metric("warm_p95_ms_b")],
        cost_policy,
        cost_b: metric("cost_usd_per_1k_b"),
        spearman: metric("pooled_spearman"),
        top1: metric("top1_agreement"),
        quadratic_kappa: metric("quadratic_kappa"),
        nominal_alpha: metric("nominal_alpha"),
        abstention_agreement: metric("abstention_agreement"),
        abstention_kappa: metric("abstention_kappa"),
        abstention_f1_delta: metric("abstention_f1_delta"),
        auroc_delta: metric("auroc_delta"),
        gold_mae_b: metric("gold_mae_b"),
        brier_delta: metric("brier_delta"),
        ece_delta: metric("ece_delta"),
    }
}
