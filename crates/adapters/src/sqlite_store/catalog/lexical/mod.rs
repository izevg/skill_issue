//! Scope-isolated Stage 1 lexical retrieval using FTS5 instance vocabulary (`THM-RANK-05`).

mod arms;
mod normalize;

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, params_from_iter};
use skill_issue_application::{
    ApplicationError,
    ports::{DualLexicalQuery, LexicalCandidateHit},
};
use skill_issue_domain::retrieval::{
    ConceptEvidenceKind, LexicalEvidence, RetrievalArmConfig, STAGE1_FIELD_WEIGHTS,
    scoped_bm25_score,
};

use self::normalize::{QueryConcept, next_prefix_bound, parse_concepts};
use super::snapshot::{WINNER_COLUMNS, projection};
use crate::lexical::Phase2LexicalAnalyzer;
use crate::sqlite_store::{rows, sql_error};

/// Single visible winner population `V` resolved over all active skills before eligibility filtering.
pub(in crate::sqlite_store::catalog) fn ranked_visible_winners(columns: &str) -> String {
    format!(
        "WITH ranked AS (
            SELECT {columns}, ROW_NUMBER() OVER (
              PARTITION BY s.skill_id ORDER BY r.priority DESC, r.scope_root_id, s.rel_path
            ) AS rank
            FROM skills s JOIN skill_roots r USING (scope_root_id)
            WHERE s.is_active = 1
              AND (r.scope_kind = 'global'
                   OR (r.scope_kind = 'extra' AND (r.project_key IS NULL OR r.project_key = ?1))
                   OR (r.scope_kind = 'project' AND r.project_key = ?1))
        )"
    )
}

pub(super) struct VisibleDoc {
    pub(super) token_count: u32,
    pub(super) project_match: bool,
    pub(super) record: skill_issue_application::ports::RetrievalSkill,
}

fn field_weight(col: &str) -> f64 {
    match col {
        "name" => STAGE1_FIELD_WEIGHTS[0],
        "description" => STAGE1_FIELD_WEIGHTS[1],
        "keywords" => STAGE1_FIELD_WEIGHTS[2],
        "headings" => STAGE1_FIELD_WEIGHTS[3],
        "body_text" => STAGE1_FIELD_WEIGHTS[4],
        _ => 0.0,
    }
}

fn load_visible_population(
    db: &Connection,
    project: &str,
) -> Result<BTreeMap<i64, VisibleDoc>, ApplicationError> {
    let ranked = ranked_visible_winners(&format!(
        "{WINNER_COLUMNS}, s.indexed_token_count, r.project_key"
    ));
    let sql = format!(
        "{ranked} SELECT *, COALESCE(project_key = ?1, 0) AS project_match FROM ranked WHERE rank = 1"
    );
    let entries = rows(db, &sql, [project], |row| {
        Ok((
            row.get("rowid_id")?,
            VisibleDoc {
                token_count: row.get("indexed_token_count")?,
                project_match: row.get("project_match")?,
                record: projection(row)?,
            },
        ))
    })?;
    Ok(entries.into_iter().collect())
}

fn record_surface_kind(kinds: &mut BTreeMap<i64, ConceptEvidenceKind>, doc: i64, column: &str) {
    let kind = if column == "keywords" {
        ConceptEvidenceKind::Alias
    } else {
        ConceptEvidenceKind::Literal
    };
    kinds
        .entry(doc)
        .and_modify(|prev| *prev = (*prev).max(kind))
        .or_insert(kind);
}

fn accumulate_tf_row(
    row: &rusqlite::Row<'_>,
    visible: &BTreeMap<i64, VisibleDoc>,
    tfs: &mut BTreeMap<i64, f64>,
    kinds: &mut BTreeMap<i64, ConceptEvidenceKind>,
) -> Result<(), ApplicationError> {
    let doc: i64 = row.get(0).map_err(sql_error)?;
    if !visible.contains_key(&doc) {
        return Ok(());
    }
    let col: String = row.get(1).map_err(sql_error)?;
    let count: i64 = row.get(2).map_err(sql_error)?;
    let weight = field_weight(&col);
    if weight > 0.0 && count > 0 {
        *tfs.entry(doc).or_insert(0.0) += weight * (count as f64);
        record_surface_kind(kinds, doc, &col);
    }
    Ok(())
}

type TermTfResult = (BTreeMap<i64, f64>, BTreeMap<i64, ConceptEvidenceKind>);

fn collect_term_tfs(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    base: &str,
    prefix: bool,
) -> Result<TermTfResult, ApplicationError> {
    let (predicate, upper) = position_predicate(base, prefix);
    let sql = format!(
        "SELECT doc, col, COUNT(*) FROM skills_fts_vocab WHERE {predicate} GROUP BY doc, col"
    );
    let args = std::iter::once(base).chain(upper.as_deref());
    let mut stmt = db.prepare(&sql).map_err(sql_error)?;
    let mut iter = stmt.query(params_from_iter(args)).map_err(sql_error)?;
    let mut tfs = BTreeMap::new();
    let mut kinds = BTreeMap::new();
    while let Some(row) = iter.next().map_err(sql_error)? {
        accumulate_tf_row(row, visible, &mut tfs, &mut kinds)?;
    }
    Ok((tfs, kinds))
}

fn position_predicate(term: &str, prefix: bool) -> (&'static str, Option<String>) {
    if !prefix {
        return ("term = ?1", None);
    }
    match next_prefix_bound(term) {
        Some(bound) => ("term >= ?1 AND term < ?2", Some(bound)),
        None => ("term >= ?1", None),
    }
}

fn load_term_positions(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    term: &str,
    prefix: bool,
) -> Result<BTreeSet<(i64, String, i64)>, ApplicationError> {
    let mut out = BTreeSet::new();
    let (predicate, upper) = position_predicate(term, prefix);
    let sql = format!("SELECT doc, col, offset FROM skills_fts_vocab WHERE {predicate}");
    let mut stmt = db.prepare(&sql).map_err(sql_error)?;
    let args = std::iter::once(term).chain(upper.as_deref());
    let mut iter = stmt.query(params_from_iter(args)).map_err(sql_error)?;
    while let Some(row) = iter.next().map_err(sql_error)? {
        let doc: i64 = row.get(0).map_err(sql_error)?;
        if visible.contains_key(&doc) {
            let col: String = row.get(1).map_err(sql_error)?;
            if col != "analysis" {
                let offset: i64 = row.get(2).map_err(sql_error)?;
                out.insert((doc, col, offset));
            }
        }
    }
    Ok(out)
}

fn phrase_positions(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    parts: &[String],
    prefix: bool,
) -> Result<BTreeSet<(i64, String, i64)>, ApplicationError> {
    let Some((first, rest)) = parts.split_first() else {
        return Ok(BTreeSet::new());
    };
    let mut anchors = load_term_positions(db, visible, first, false)?;
    for (idx, part) in rest.iter().enumerate() {
        if anchors.is_empty() {
            break;
        }
        let step = i64::try_from(idx + 1).unwrap_or(i64::MAX);
        let next = load_term_positions(db, visible, part, prefix && idx + 1 == rest.len())?;
        anchors.retain(|(doc, col, off)| {
            off.checked_add(step)
                .is_some_and(|target| next.contains(&(*doc, col.clone(), target)))
        });
    }
    Ok(anchors)
}

fn collect_phrase_tfs(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    parts: &[String],
    prefix: bool,
) -> Result<BTreeMap<i64, f64>, ApplicationError> {
    let mut tfs = BTreeMap::new();
    for (doc, col, _) in phrase_positions(db, visible, parts, prefix)? {
        let weight = field_weight(&col);
        if weight > 0.0 {
            *tfs.entry(doc).or_insert(0.0) += weight;
        }
    }
    Ok(tfs)
}

type DocTermHits = BTreeMap<i64, Vec<(f64, u32)>>;
pub(super) type SurfaceTermEvidence = BTreeMap<String, BTreeMap<i64, ConceptEvidenceKind>>;

fn merge_surface_kind(
    target: &mut SurfaceTermEvidence,
    token: &str,
    doc: i64,
    kind: ConceptEvidenceKind,
) {
    target
        .entry(token.to_string())
        .or_default()
        .entry(doc)
        .and_modify(|prev| *prev = (*prev).max(kind))
        .or_insert(kind);
}

fn collect_surface_hits(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    concepts: Vec<QueryConcept>,
) -> Result<(DocTermHits, SurfaceTermEvidence), ApplicationError> {
    let mut per_doc: DocTermHits = BTreeMap::new();
    let mut surface_evidence: SurfaceTermEvidence = BTreeMap::new();
    for concept in concepts {
        let (tfs, kinds, key) = match concept {
            QueryConcept::Exact(base) => {
                let (tfs, kinds) = collect_term_tfs(db, visible, &base, false)?;
                (tfs, kinds, Some(base))
            }
            QueryConcept::Prefix(base) => {
                let (tfs, kinds) = collect_term_tfs(db, visible, &base, true)?;
                (tfs, kinds, Some(base))
            }
            QueryConcept::Phrase(parts, prefix) => (
                collect_phrase_tfs(db, visible, &parts, prefix)?,
                BTreeMap::new(),
                None,
            ),
        };
        let df = u32::try_from(tfs.len()).unwrap_or(u32::MAX);
        for (doc, weighted_tf) in tfs {
            if let Some(ref token) = key {
                let kind = kinds
                    .get(&doc)
                    .copied()
                    .unwrap_or(ConceptEvidenceKind::Literal);
                merge_surface_kind(&mut surface_evidence, token, doc, kind);
            }
            per_doc.entry(doc).or_default().push((weighted_tf, df));
        }
    }
    Ok((per_doc, surface_evidence))
}

fn score_visible_hits(
    visible: &BTreeMap<i64, VisibleDoc>,
    per_doc: BTreeMap<i64, Vec<(f64, u32)>>,
    concept_signals: BTreeMap<i64, u16>,
    only_recommendable: bool,
) -> Vec<LexicalCandidateHit> {
    let doc_count = u32::try_from(visible.len()).unwrap_or(u32::MAX);
    let total_tokens: u64 = visible.values().map(|doc| u64::from(doc.token_count)).sum();
    let avgdl = (total_tokens as f64) / f64::from(doc_count);
    let mut all_docs: BTreeSet<i64> = per_doc.keys().copied().collect();
    all_docs.extend(concept_signals.keys().copied());
    let mut scored = Vec::new();
    for doc in all_docs {
        let Some(meta) = visible
            .get(&doc)
            .filter(|m| !only_recommendable || m.record.recommendable)
        else {
            continue;
        };
        let bm25 = per_doc.get(&doc).map_or(0.0, |hits| {
            scoped_bm25_score(meta.token_count, avgdl, doc_count, hits)
        });
        let concept_signal_bps = concept_signals.get(&doc).copied().unwrap_or(0);
        if bm25 < 0.0 || concept_signal_bps > 0 {
            scored.push(LexicalCandidateHit {
                record: meta.record.clone(),
                evidence: LexicalEvidence {
                    bm25,
                    project_scope_match: meta.project_match,
                    concept_signal_bps,
                    ..LexicalEvidence::default()
                },
            });
        }
    }
    scored
}

fn sort_hits(hits: &mut [LexicalCandidateHit]) {
    hits.sort_by(|a, b| {
        (b.evidence.bm25 < 0.0)
            .cmp(&(a.evidence.bm25 < 0.0))
            .then_with(|| a.evidence.bm25.total_cmp(&b.evidence.bm25))
            .then_with(|| {
                b.evidence
                    .concept_signal_bps
                    .cmp(&a.evidence.concept_signal_bps)
            })
            .then_with(|| a.record.key.scope_root_id.cmp(&b.record.key.scope_root_id))
            .then_with(|| a.record.key.skill_id.cmp(&b.record.key.skill_id))
    });
}

fn any_phase2_arm(arms: RetrievalArmConfig) -> bool {
    arms.protected_literals || arms.morphology || arms.aho_corasick_concepts
}

fn prepare_surface_concepts(
    fts_query: &str,
    arms: RetrievalArmConfig,
) -> Result<Vec<QueryConcept>, ApplicationError> {
    let surface_query = if arms.aho_corasick_concepts {
        Phase2LexicalAnalyzer::shared()?.strip_negative_spans(fts_query)
    } else {
        fts_query.to_string()
    };
    parse_concepts(&surface_query, arms.aho_corasick_concepts)
}

pub(in crate::sqlite_store) fn query_scoped_dual(
    db: &Connection,
    project: &str,
    query: DualLexicalQuery<'_>,
) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
    let arms = query.arms;
    let concepts = prepare_surface_concepts(query.fts, arms)?;
    let has_phase2 = any_phase2_arm(arms);
    if concepts.is_empty() && !has_phase2 {
        return Ok(Vec::new());
    }
    let visible = load_visible_population(db, project)?;
    if visible.is_empty() {
        return Ok(Vec::new());
    }
    let (mut per_doc, surface_evidence) = collect_surface_hits(db, &visible, concepts)?;
    let concept_signals = if has_phase2 {
        arms::collect_phase2_signals(
            db,
            &visible,
            query.raw,
            arms,
            &surface_evidence,
            &mut per_doc,
        )?
    } else {
        BTreeMap::new()
    };
    let mut hits = score_visible_hits(&visible, per_doc, concept_signals, !query.pull_scope);
    sort_hits(&mut hits);
    Ok(hits)
}
