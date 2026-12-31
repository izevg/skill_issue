//! Per-concept deduplication and bounded additive `concept_signal` scoring.

use std::collections::BTreeMap;

use super::{ConceptHit, MAX_CONCEPT_HITS, MAX_CONCEPT_WEIGHT_BPS, MAX_TOTAL_CONCEPT_SIGNAL_BPS};

fn better_hit(candidate: &ConceptHit, existing: &ConceptHit) -> bool {
    let cand_weight = candidate.weight_bps.min(MAX_CONCEPT_WEIGHT_BPS);
    let prev_weight = existing.weight_bps.min(MAX_CONCEPT_WEIGHT_BPS);
    (candidate.evidence_kind, cand_weight) > (existing.evidence_kind, prev_weight)
}

/// Deduplicates concept hits per `concept_id`, preferring higher-precedence evidence
/// (`Literal > Alias > Stem > Concept`) and clamping per-concept weight to `MAX_CONCEPT_WEIGHT_BPS`.
#[must_use]
pub fn deduplicate_concept_hits(hits: &[ConceptHit]) -> Vec<ConceptHit> {
    let mut best: BTreeMap<&str, ConceptHit> = BTreeMap::new();
    for hit in hits {
        if hit.concept_id.is_empty() {
            continue;
        }
        let clamped = ConceptHit {
            concept_id: hit.concept_id.clone(),
            matched_term: hit.matched_term.clone(),
            evidence_kind: hit.evidence_kind,
            weight_bps: hit.weight_bps.min(MAX_CONCEPT_WEIGHT_BPS),
        };
        match best.get(hit.concept_id.as_str()) {
            Some(prev) if !better_hit(&clamped, prev) => {}
            _ => {
                best.insert(hit.concept_id.as_str(), clamped);
            }
        }
    }
    best.into_values().take(MAX_CONCEPT_HITS).collect()
}

/// Computes the bounded additive `concept_signal` in integer basis points `[0..=MAX_TOTAL_CONCEPT_SIGNAL_BPS]`.
///
/// Guarantees:
/// - Deduplicates by `concept_id` so repeating one concept never inflates weight.
/// - Clamps each concept to `MAX_CONCEPT_WEIGHT_BPS` and the sum to `MAX_TOTAL_CONCEPT_SIGNAL_BPS`.
/// - Immune to integer overflow and independent of input order.
#[must_use]
pub fn bounded_concept_signal_bps(matched_hits: &[ConceptHit]) -> u16 {
    let deduped = deduplicate_concept_hits(matched_hits);
    let mut sum = 0_u32;
    for hit in deduped {
        sum = sum.saturating_add(u32::from(hit.weight_bps));
    }
    let capped = sum.min(u32::from(MAX_TOTAL_CONCEPT_SIGNAL_BPS));
    u16::try_from(capped).unwrap_or(MAX_TOTAL_CONCEPT_SIGNAL_BPS)
}

/// Converts the bounded additive `concept_signal` into finite non-negative raw score units `[0.0, 0.75]`.
#[must_use]
pub fn bounded_concept_signal_score(matched_hits: &[ConceptHit]) -> f64 {
    f64::from(bounded_concept_signal_bps(matched_hits)) / 10_000.0
}
