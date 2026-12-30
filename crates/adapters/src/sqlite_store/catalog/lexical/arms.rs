//! Phase 2 scoped FTS5 `analysis` column matching (protected literals, stems, AC concepts).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use skill_issue_application::{ApplicationError, ports::LexicalAnalyzerPort};
use skill_issue_domain::retrieval::{
    ConceptEvidenceKind, ConceptHit, ProtectedLiteral, ProtectedLiteralKind, RetrievalArmConfig,
    bounded_concept_signal_bps, tokenize_query,
};

use super::{SurfaceTermEvidence, VisibleDoc, phrase_positions, record_surface_kind};
use crate::lexical::{Phase2LexicalAnalyzer, stem_single_token};
use crate::sqlite_store::sql_error;

const PROTECTED_LITERAL_WEIGHT: f64 = 5.0;
const STEM_FALLBACK_WEIGHT: f64 = 0.85;

struct Phase2Context<'a> {
    db: &'a Connection,
    visible: &'a BTreeMap<i64, VisibleDoc>,
    analyzer: &'a Phase2LexicalAnalyzer,
}

fn query_analysis_docs(
    ctx: &Phase2Context<'_>,
    token: &str,
) -> Result<BTreeSet<i64>, ApplicationError> {
    let mut stmt = ctx
        .db
        .prepare("SELECT doc FROM skills_fts_vocab WHERE term = ?1 AND col = 'analysis'")
        .map_err(sql_error)?;
    let mut rows = stmt.query([token]).map_err(sql_error)?;
    let mut docs = BTreeSet::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let doc: i64 = row.get(0).map_err(sql_error)?;
        if ctx.visible.contains_key(&doc) {
            docs.insert(doc);
        }
    }
    Ok(docs)
}

fn is_punctuated_literal(kind: ProtectedLiteralKind) -> bool {
    matches!(
        kind,
        ProtectedLiteralKind::LanguageToken
            | ProtectedLiteralKind::CliFlag
            | ProtectedLiteralKind::SlashedPath
            | ProtectedLiteralKind::DottedPath
            | ProtectedLiteralKind::HyphenSlug
    )
}

fn record_bm25_concept_provenance(
    provenance: &mut BTreeMap<i64, Vec<ConceptHit>>,
    doc: i64,
    concept_ids: &[String],
    matched_term: &str,
    evidence_kind: ConceptEvidenceKind,
) {
    for concept_id in concept_ids {
        provenance.entry(doc).or_default().push(ConceptHit {
            concept_id: concept_id.clone(),
            matched_term: matched_term.to_string(),
            evidence_kind,
            weight_bps: 0,
        });
    }
}

// BM25 scores individual words. Require the complete ordered phrase in the same
// indexed field, including any stopwords omitted from the query terms.
fn matched_phrase_kinds(
    ctx: &Phase2Context<'_>,
    surface_evidence: &SurfaceTermEvidence,
    phrase: &str,
) -> Result<BTreeMap<i64, ConceptEvidenceKind>, ApplicationError> {
    let mut kinds = BTreeMap::new();
    let terms = tokenize_query(phrase);
    if terms.is_empty() || !terms.iter().all(|term| surface_evidence.contains_key(term)) {
        return Ok(kinds);
    }
    let parts: Vec<_> = phrase.split_whitespace().map(str::to_owned).collect();
    for (doc, col, _) in phrase_positions(ctx.db, ctx.visible, &parts, false)? {
        record_surface_kind(&mut kinds, doc, &col);
    }
    Ok(kinds)
}

fn seed_surface_provenance(
    ctx: &Phase2Context<'_>,
    surface_evidence: &SurfaceTermEvidence,
    hits: &[ConceptHit],
) -> Result<BTreeMap<i64, Vec<ConceptHit>>, ApplicationError> {
    let mut provenance = BTreeMap::new();
    if hits.is_empty() {
        return Ok(provenance);
    }
    for (token, docs) in surface_evidence {
        let concept_ids = ctx.analyzer.concept_ids_for_surface(token);
        if concept_ids.is_empty() {
            continue;
        }
        for (&doc, &kind) in docs {
            record_bm25_concept_provenance(&mut provenance, doc, concept_ids, token, kind);
        }
    }
    for (phrase, ids) in ctx.analyzer.phrases_for(hits) {
        for (doc, kind) in matched_phrase_kinds(ctx, surface_evidence, phrase)? {
            record_bm25_concept_provenance(&mut provenance, doc, ids, phrase, kind);
        }
    }
    Ok(provenance)
}

fn add_protected_literal_hits(
    ctx: &Phase2Context<'_>,
    literals: &[ProtectedLiteral],
    surface_evidence: &SurfaceTermEvidence,
    per_doc: &mut BTreeMap<i64, Vec<(f64, u32)>>,
    provenance: &mut BTreeMap<i64, Vec<ConceptHit>>,
) -> Result<(), ApplicationError> {
    for literal in literals {
        let matched = query_analysis_docs(ctx, &literal.encoded)?;
        if matched.is_empty() {
            continue;
        }
        let df = u32::try_from(matched.len()).unwrap_or(u32::MAX);
        let already_surface = if is_punctuated_literal(literal.kind) {
            None
        } else {
            surface_evidence.get(&literal.raw)
        };
        let concept_ids = ctx.analyzer.concept_ids_for_surface(&literal.raw);
        for doc in matched {
            record_bm25_concept_provenance(
                provenance,
                doc,
                concept_ids,
                &literal.raw,
                ConceptEvidenceKind::Literal,
            );
            if already_surface.is_some_and(|docs| docs.contains_key(&doc)) {
                continue;
            }
            per_doc
                .entry(doc)
                .or_default()
                .push((PROTECTED_LITERAL_WEIGHT, df));
        }
    }
    Ok(())
}

fn docs_covered_by_surface_stem(
    surface_evidence: &SurfaceTermEvidence,
) -> BTreeMap<String, BTreeSet<i64>> {
    let mut covered: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    for (surface_term, docs) in surface_evidence {
        if let Some(stem) = stem_single_token(surface_term) {
            covered
                .entry(stem)
                .or_default()
                .extend(docs.keys().copied());
        }
    }
    covered
}

fn add_stem_fallback_hits(
    ctx: &Phase2Context<'_>,
    stems: &[String],
    surface_evidence: &SurfaceTermEvidence,
    per_doc: &mut BTreeMap<i64, Vec<(f64, u32)>>,
    provenance: &mut BTreeMap<i64, Vec<ConceptHit>>,
) -> Result<(), ApplicationError> {
    let covered = docs_covered_by_surface_stem(surface_evidence);
    for stem in stems {
        let matched = query_analysis_docs(ctx, stem)?;
        if matched.is_empty() {
            continue;
        }
        let df = u32::try_from(matched.len()).unwrap_or(u32::MAX);
        let already = covered.get(stem);
        let concept_ids = ctx.analyzer.concept_ids_for_stem(stem);
        for doc in matched {
            record_bm25_concept_provenance(
                provenance,
                doc,
                concept_ids,
                stem,
                ConceptEvidenceKind::Stem,
            );
            if already.is_some_and(|docs| docs.contains(&doc)) {
                continue;
            }
            per_doc
                .entry(doc)
                .or_default()
                .push((STEM_FALLBACK_WEIGHT, df));
        }
    }
    Ok(())
}

fn collect_concept_signals(
    ctx: &Phase2Context<'_>,
    concept_hits: &[ConceptHit],
    mut per_doc_hits: BTreeMap<i64, Vec<ConceptHit>>,
) -> Result<BTreeMap<i64, u16>, ApplicationError> {
    for hit in concept_hits {
        for doc in query_analysis_docs(ctx, &hit.fts_primary_token())? {
            per_doc_hits.entry(doc).or_default().push(hit.clone());
        }
        let body_weight = u16::try_from((u32::from(hit.weight_bps) * 2) / 5).unwrap_or(0);
        if body_weight > 0 {
            let body_hit = ConceptHit {
                weight_bps: body_weight,
                ..hit.clone()
            };
            for doc in query_analysis_docs(ctx, &hit.fts_body_token())? {
                per_doc_hits.entry(doc).or_default().push(body_hit.clone());
            }
        }
    }
    let mut signals = BTreeMap::new();
    for (doc, hits) in per_doc_hits {
        let signal = bounded_concept_signal_bps(&hits);
        if signal > 0 {
            signals.insert(doc, signal);
        }
    }
    Ok(signals)
}

pub(super) fn collect_phase2_signals(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    raw_query: &str,
    arms: RetrievalArmConfig,
    surface_evidence: &SurfaceTermEvidence,
    per_doc: &mut BTreeMap<i64, Vec<(f64, u32)>>,
) -> Result<BTreeMap<i64, u16>, ApplicationError> {
    let analyzer = Phase2LexicalAnalyzer::shared()?;
    let ctx = Phase2Context {
        db,
        visible,
        analyzer,
    };
    let analysis = analyzer.analyze_query(raw_query, arms);
    let mut provenance = seed_surface_provenance(&ctx, surface_evidence, &analysis.concept_hits)?;
    if arms.protected_literals {
        add_protected_literal_hits(
            &ctx,
            &analysis.protected_literals,
            surface_evidence,
            per_doc,
            &mut provenance,
        )?;
    }
    if arms.morphology {
        add_stem_fallback_hits(
            &ctx,
            &analysis.stems,
            surface_evidence,
            per_doc,
            &mut provenance,
        )?;
    }
    if arms.aho_corasick_concepts {
        collect_concept_signals(&ctx, &analysis.concept_hits, provenance)
    } else {
        Ok(BTreeMap::new())
    }
}
