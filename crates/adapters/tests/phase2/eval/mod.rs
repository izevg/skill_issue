//! Shared evaluation harness for paired EN/RU holdout ablation and scoped key displacement checks.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

use serde::Deserialize;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::RetrievalSkill;
use skill_issue_application::scoring::key_builder::{
    DualStage1Query, score_lexical_candidates_at_revision_with_arms,
};
use skill_issue_domain::retrieval::{
    RetrievalArmConfig, ShortlistOutcome, Stage1Mode, select_shortlist,
};

use super::{TestResult, write_skill_md};

pub(crate) const HOLDOUT_JSON: &str =
    include_str!("../../../../../docs/benchmarks/fixtures/phase2-en-ru-holdout-v1.json");

pub(crate) type ScopedKey = (String, String);

#[derive(Debug, Deserialize)]
pub(crate) struct HoldoutFixture {
    pub(crate) catalog: Vec<CatalogSkill>,
    pub(crate) paired_cases: Vec<PairedCase>,
    pub(crate) hard_negatives: Vec<NegativeCase>,
    pub(crate) no_skill_turns: Vec<NoSkillCase>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct CatalogSkill {
    pub(crate) skill_id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) keywords: Vec<String>,
    pub(crate) body: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PairedCase {
    pub(crate) id: String,
    pub(crate) en: String,
    pub(crate) ru: String,
    pub(crate) gold: Vec<String>,
    #[serde(default)]
    pub(crate) excluded: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct NegativeCase {
    pub(crate) query: String,
    pub(crate) forbidden: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct NoSkillCase {
    pub(crate) query: String,
}

#[derive(Debug, Default)]
pub(crate) struct ArmReport {
    pub(crate) en_recall_at_5: f64,
    pub(crate) ru_recall_at_5: f64,
    pub(crate) ru_en_gap: f64,
    pub(crate) en_recall_at_m: f64,
    pub(crate) ru_recall_at_m: f64,
    pub(crate) grounded_en_recall_at_m: f64,
    pub(crate) grounded_ru_recall_at_m: f64,
    pub(crate) baseline_en_retention_at_m: f64,
    pub(crate) baseline_ru_retention_at_m: f64,
    pub(crate) hard_neg_false_rate: f64,
    pub(crate) no_skill_false_rate: f64,
    pub(crate) en_excluded_hits: usize,
    pub(crate) ru_excluded_hits: usize,
    pub(crate) displaced_en: usize,
    pub(crate) displaced_ru: usize,
    pub(crate) warm_p95_us: u128,
    pub(crate) missed_ru_ids: Vec<String>,
}

pub(crate) struct BaselineCuts {
    pub(crate) en: BTreeMap<String, BTreeSet<ScopedKey>>,
    pub(crate) ru: BTreeMap<String, BTreeSet<ScopedKey>>,
}

pub(crate) struct ScopeIndex<'a> {
    pub(crate) store: &'a SqliteStore,
    pub(crate) eligible: &'a [RetrievalSkill],
    pub(crate) rev: u64,
}

impl ScopeIndex<'_> {
    pub(crate) fn rank_scoped(
        &self,
        query: &str,
        arms: RetrievalArmConfig,
        mode: Stage1Mode,
        cap: usize,
        pull_scope: bool,
    ) -> TestResult<Vec<ScopedKey>> {
        let req = DualStage1Query {
            raw: query,
            fts: query,
            pull_scope,
            arms,
        };
        let scored = score_lexical_candidates_at_revision_with_arms(
            self.store,
            "/proj",
            req,
            self.eligible,
            self.rev,
        )?;
        let keys = match select_shortlist(query, &scored, cap, mode) {
            ShortlistOutcome::LexicalHits(items)
            | ShortlistOutcome::Shortlisted(items)
            | ShortlistOutcome::FullPassThrough(items) => items
                .into_iter()
                .map(|c| (c.scope_root_id, c.skill_id))
                .collect(),
            ShortlistOutcome::EmptyLexical => Vec::new(),
        };
        Ok(keys)
    }
}

pub(crate) fn seed_scaled_catalog(
    dir: &Path,
    skills: &[CatalogSkill],
    target: usize,
) -> TestResult {
    for s in skills {
        let kws: Vec<&str> = s.keywords.iter().map(String::as_str).collect();
        write_skill_md(dir, &s.skill_id, &s.name, &s.description, &kws, &s.body)?;
    }
    for idx in skills.len()..target {
        let id = format!("dist-{idx:04}");
        let body = format!("Generic catalog filler entry number {idx} for scale validation.");
        write_skill_md(
            dir,
            &id,
            "Catalog Filler",
            "Neutral distractor entry",
            &[],
            &body,
        )?;
    }
    Ok(())
}

fn recall_fraction(gold: &[String], ranked: &[ScopedKey]) -> f64 {
    let ids: BTreeSet<&str> = ranked.iter().map(|(_, id)| id.as_str()).collect();
    let found = gold.iter().filter(|g| ids.contains(g.as_str())).count();
    (found as f64) / (gold.len().max(1) as f64)
}

fn has_excluded(excluded: &[String], ranked: &[ScopedKey]) -> bool {
    let ids: BTreeSet<&str> = ranked.iter().map(|(_, id)| id.as_str()).collect();
    excluded.iter().any(|bad| ids.contains(bad.as_str()))
}

fn p95_micros(samples: &mut [u128]) -> u128 {
    if samples.is_empty() {
        return 0;
    }
    samples.sort_unstable();
    let idx = ((samples.len() * 95).div_ceil(100)).saturating_sub(1);
    samples[idx.min(samples.len() - 1)]
}

fn count_displaced(baseline: Option<&BTreeSet<ScopedKey>>, current: &[ScopedKey]) -> usize {
    let Some(base) = baseline else { return 0 };
    let cur: BTreeSet<&ScopedKey> = current.iter().collect();
    base.iter().filter(|key| !cur.contains(key)).count()
}

fn retention_ratio(total_base: usize, displaced: usize) -> f64 {
    if total_base == 0 {
        return 1.0;
    }
    ((total_base - displaced) as f64) / (total_base as f64)
}

pub(crate) fn capture_baseline_cuts(
    idx: &ScopeIndex<'_>,
    fixture: &HoldoutFixture,
) -> TestResult<BaselineCuts> {
    let mut en = BTreeMap::new();
    let mut ru = BTreeMap::new();
    let base = RetrievalArmConfig::baseline();
    for case in &fixture.paired_cases {
        let en_hits = idx.rank_scoped(&case.en, base, Stage1Mode::OnlineSemantic, 64, false)?;
        let ru_hits = idx.rank_scoped(&case.ru, base, Stage1Mode::OnlineSemantic, 64, false)?;
        en.insert(case.id.clone(), en_hits.into_iter().collect());
        ru.insert(case.id.clone(), ru_hits.into_iter().collect());
    }
    Ok(BaselineCuts { en, ru })
}

fn measure_negatives(
    idx: &ScopeIndex<'_>,
    fixture: &HoldoutFixture,
    arms: RetrievalArmConfig,
) -> TestResult<(f64, f64)> {
    let mut neg_false = 0_usize;
    for neg in &fixture.hard_negatives {
        let hits = idx.rank_scoped(&neg.query, arms, Stage1Mode::OnlineSemantic, 64, false)?;
        let ids: BTreeSet<&str> = hits.iter().map(|(_, id)| id.as_str()).collect();
        if neg.forbidden.iter().any(|bad| ids.contains(bad.as_str())) {
            neg_false += 1;
        }
    }
    let mut noskill_false = 0_usize;
    for turn in &fixture.no_skill_turns {
        if !idx
            .rank_scoped(&turn.query, arms, Stage1Mode::OnlineSemantic, 64, false)?
            .is_empty()
        {
            noskill_false += 1;
        }
    }
    Ok((
        (neg_false as f64) / (fixture.hard_negatives.len() as f64),
        (noskill_false as f64) / (fixture.no_skill_turns.len() as f64),
    ))
}

#[derive(Default)]
struct PairedAccum {
    en_r5: f64,
    ru_r5: f64,
    en_rm: f64,
    ru_rm: f64,
    grounded_en_rm: f64,
    grounded_ru_rm: f64,
    grounded_count: usize,
    en_excluded: usize,
    ru_excluded: usize,
    displaced_en: usize,
    displaced_ru: usize,
    base_en_total: usize,
    base_ru_total: usize,
    latencies: Vec<u128>,
    missed_ru: Vec<String>,
}

fn eval_paired_case(
    idx: &ScopeIndex<'_>,
    case: &PairedCase,
    arms: RetrievalArmConfig,
    baseline: &BaselineCuts,
    acc: &mut PairedAccum,
) -> TestResult {
    let pull5 = Stage1Mode::LexicalPull { limit: 5 };
    let t0 = Instant::now();
    let en_top5 = idx.rank_scoped(&case.en, arms, pull5, 5, true)?;
    acc.latencies.push(t0.elapsed().as_micros());
    let t1 = Instant::now();
    let ru_top5 = idx.rank_scoped(&case.ru, arms, pull5, 5, true)?;
    acc.latencies.push(t1.elapsed().as_micros());
    let en_cut = idx.rank_scoped(&case.en, arms, Stage1Mode::OnlineSemantic, 64, false)?;
    let ru_cut = idx.rank_scoped(&case.ru, arms, Stage1Mode::OnlineSemantic, 64, false)?;
    acc.en_r5 += recall_fraction(&case.gold, &en_top5);
    let ru_score = recall_fraction(&case.gold, &ru_top5);
    acc.ru_r5 += ru_score;
    if ru_score < 1.0 {
        acc.missed_ru.push(case.id.clone());
    }
    let en_cut_r = recall_fraction(&case.gold, &en_cut);
    let ru_cut_r = recall_fraction(&case.gold, &ru_cut);
    acc.en_rm += en_cut_r;
    acc.ru_rm += ru_cut_r;
    if !case.id.contains("residual") {
        acc.grounded_en_rm += en_cut_r;
        acc.grounded_ru_rm += ru_cut_r;
        acc.grounded_count += 1;
    }
    acc.en_excluded += usize::from(has_excluded(&case.excluded, &en_cut));
    acc.ru_excluded += usize::from(has_excluded(&case.excluded, &ru_cut));
    let base_en = baseline.en.get(&case.id);
    let base_ru = baseline.ru.get(&case.id);
    acc.base_en_total += base_en.map_or(0, BTreeSet::len);
    acc.base_ru_total += base_ru.map_or(0, BTreeSet::len);
    acc.displaced_en += count_displaced(base_en, &en_cut);
    acc.displaced_ru += count_displaced(base_ru, &ru_cut);
    Ok(())
}

pub(crate) fn evaluate_arm(
    idx: &ScopeIndex<'_>,
    fixture: &HoldoutFixture,
    arms: RetrievalArmConfig,
    baseline: &BaselineCuts,
) -> TestResult<ArmReport> {
    let mut acc = PairedAccum::default();
    for case in &fixture.paired_cases {
        eval_paired_case(idx, case, arms, baseline, &mut acc)?;
    }
    let (hard_neg_false_rate, no_skill_false_rate) = measure_negatives(idx, fixture, arms)?;
    let n = fixture.paired_cases.len() as f64;
    let g = acc.grounded_count.max(1) as f64;
    Ok(ArmReport {
        en_recall_at_5: acc.en_r5 / n,
        ru_recall_at_5: acc.ru_r5 / n,
        ru_en_gap: (acc.en_r5 - acc.ru_r5) / n,
        en_recall_at_m: acc.en_rm / n,
        ru_recall_at_m: acc.ru_rm / n,
        grounded_en_recall_at_m: acc.grounded_en_rm / g,
        grounded_ru_recall_at_m: acc.grounded_ru_rm / g,
        baseline_en_retention_at_m: retention_ratio(acc.base_en_total, acc.displaced_en),
        baseline_ru_retention_at_m: retention_ratio(acc.base_ru_total, acc.displaced_ru),
        hard_neg_false_rate,
        no_skill_false_rate,
        en_excluded_hits: acc.en_excluded,
        ru_excluded_hits: acc.ru_excluded,
        displaced_en: acc.displaced_en,
        displaced_ru: acc.displaced_ru,
        warm_p95_us: p95_micros(&mut acc.latencies),
        missed_ru_ids: acc.missed_ru,
    })
}

pub(crate) fn build_ablation_reports(
    idx: &ScopeIndex<'_>,
    fixture: &HoldoutFixture,
    baseline: &BaselineCuts,
) -> TestResult<BTreeMap<&'static str, ArmReport>> {
    let arms = [
        ("baseline", RetrievalArmConfig::baseline()),
        (
            "+protected_literals",
            RetrievalArmConfig::protected_literals_only(),
        ),
        ("+morphology", RetrievalArmConfig::morphology_only()),
        (
            "+aho_corasick_concepts",
            RetrievalArmConfig::concepts_only(),
        ),
        ("promoted_default", RetrievalArmConfig::phase2_default()),
        ("combined_all", RetrievalArmConfig::all()),
    ];
    let mut reports = BTreeMap::new();
    for (name, cfg) in arms {
        let r = evaluate_arm(idx, fixture, cfg, baseline)?;
        eprintln!(
            "PHASE2_ABLATION_158 arm={name} en_r5={:.4} ru_r5={:.4} gap={:.4} en_rm={:.4} ru_rm={:.4} grd_en_rm={:.4} grd_ru_rm={:.4} ret_en={:.4} ret_ru={:.4} hard_neg={:.4} noskill={:.4} excl_en={} excl_ru={} disp_en={} disp_ru={} warm_p95_us={} missed_ru={:?}",
            r.en_recall_at_5,
            r.ru_recall_at_5,
            r.ru_en_gap,
            r.en_recall_at_m,
            r.ru_recall_at_m,
            r.grounded_en_recall_at_m,
            r.grounded_ru_recall_at_m,
            r.baseline_en_retention_at_m,
            r.baseline_ru_retention_at_m,
            r.hard_neg_false_rate,
            r.no_skill_false_rate,
            r.en_excluded_hits,
            r.ru_excluded_hits,
            r.displaced_en,
            r.displaced_ru,
            r.warm_p95_us,
            r.missed_ru_ids
        );
        reports.insert(name, r);
    }
    Ok(reports)
}
