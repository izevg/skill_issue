mod checks;
mod live;
mod wire;

use std::{collections::BTreeMap, fs, io, path::Path};

use serde_json::{Value, json};
use skill_issue_application::admin::parity::{
    PairedTurn, Partition, Thresholds, classify, score_metrics,
};

use crate::{
    args::Parity,
    output::{Failure, write_json},
};

use super::fixtures::{array, field, load};
use wire::{ArmScores, attestation, invalid, probability, scores, strings, wire};

const SCHEMA: &str = include_str!("../../../../../docs/benchmarks/schemas/parity-case.schema.json");

struct Case {
    id: String,
    mode: String,
    gold: Vec<String>,
    results: [ArmScores; 2],
    partitions: [Partition; 2],
    attestation_issue: Option<&'static str>,
    groups: BTreeMap<String, Vec<String>>,
}

pub(super) fn run(args: Parity) -> Result<(), Failure> {
    if args
        .max_cost_usd_per_1k
        .is_some_and(|value| !(value.is_finite() && value >= 0.0))
    {
        return Err(Failure::usage("Cost cap must be finite and nonnegative"));
    }
    let rows = load(&args.fixtures, SCHEMA)?;
    if !args.offline_stub {
        return live::reject_unattested(&args, &rows);
    }
    let report = offline(&rows)?;
    emit(args.out.as_deref(), &report)
}

fn offline(rows: &[Value]) -> Result<Value, Failure> {
    let mut cases = BTreeMap::new();
    let mut observations = Vec::new();
    for row in rows {
        let result = evaluate(row)?;
        if cases.contains_key(&result.id) {
            return Err(invalid());
        }
        observations.push(checks::verify(row, &result, &cases)?);
        cases.insert(result.id.clone(), result);
    }
    Ok(json!({
        "schema_version":"1","mode":"offline_stub","passed":observations.len(),"total":rows.len(),
        "cases":observations,"smoke_metrics":{
            "noul":metrics(&cases, "noul"),"choice":metrics(&cases, "choice"),
        },
    }))
}

fn evaluate(row: &Value) -> Result<Case, Failure> {
    let id = field(row, "case_id")?;
    let mode = field(row, "mode")?;
    let (results, groups) = compare_wires(row, mode)?;
    let thresholds = thresholds(row.get("thresholds"))?;
    let partitions = results
        .each_ref()
        .map(|result| classify(&result.values, thresholds));
    let issue_a = attestation(row, &row["endpoint_a"], id, "A")?;
    let issue_b = attestation(row, &row["endpoint_b"], id, "B")?;
    Ok(Case {
        id: id.into(),
        mode: mode.into(),
        gold: strings(array(row, "gold_skill_ids")?)?,
        results,
        partitions,
        attestation_issue: issue_a.or(issue_b),
        groups,
    })
}

fn compare_wires(row: &Value, mode: &str) -> Result<([ArmScores; 2], wire::Groups), Failure> {
    let a = &row["endpoint_a"];
    let b = &row["endpoint_b"];
    let wire_a = wire(row, a)?;
    let wire_b = wire(row, b)?;
    if wire_a.ordered != wire_b.ordered
        || (mode != "noul_vs_choice" && wire_a.canonical != wire_b.canonical)
    {
        return Err(invalid());
    }
    let thresholds = thresholds(row.get("thresholds"))?;
    let results = [
        scores(a, &wire_a, thresholds)?,
        scores(b, &wire_b, thresholds)?,
    ];
    Ok((results, wire_a.groups))
}

fn thresholds(value: Option<&Value>) -> Result<Thresholds, Failure> {
    let Some(value) = value else {
        return Ok(Thresholds::default());
    };
    let cap = |key: &str| {
        value[key]
            .as_u64()
            .ok_or_else(invalid)
            .and_then(|value| usize::try_from(value).map_err(|_| invalid()))
    };
    Ok(Thresholds::new(
        probability(&value["required"])?,
        probability(&value["optional"])?,
        probability(&value["none_max"])?,
        [cap("max_required")?, cap("max_optional")?],
    )?)
}

fn metrics(cases: &BTreeMap<String, Case>, primitive: &str) -> Value {
    let valid: Vec<_> = cases
        .values()
        .filter(|case| {
            case.mode == primitive
                && case.attestation_issue.is_none()
                && case.results.iter().all(|arm| arm.invalid.is_empty())
        })
        .map(|case| PairedTurn {
            partitions: case.partitions.each_ref(),
            scores: case.results.each_ref().map(|arm| &arm.values),
            gold: &case.gold,
        })
        .collect();
    let report = score_metrics(&valid);
    json!({
        "pairs":report.pairs,"top1_agreement":report.top1,"top3_jaccard":report.top3,
        "nonempty_top1":report.nonempty_top1,"nonempty_top3":report.nonempty_top3,
        "pooled_spearman":report.pooled_spearman,"spearman_quartiles":report.spearman_quartiles,
        "quadratic_kappa":report.quadratic_kappa,"nominal_alpha":report.nominal_alpha,
        "abstention_agreement":report.abstention_agreement,"abstention_kappa":report.abstention_kappa,
        "inter_arm_mae":report.inter_arm_mae,"inter_arm_maxae":report.inter_arm_maxae,
        "gold": report.gold.map(|m| json!({"mae":m.mae,"brier":m.brier,"log_loss":m.log_loss,
            "ece":m.ece,"auroc":m.auroc,"abstention_f1":m.abstention_f1})),
    })
}

fn emit(out: Option<&Path>, report: &Value) -> Result<(), Failure> {
    if let Some(path) = out {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let file = fs::File::create(path)?;
        write_json(file, report)?;
    }
    write_json(io::stdout().lock(), report)?;
    Ok(())
}
