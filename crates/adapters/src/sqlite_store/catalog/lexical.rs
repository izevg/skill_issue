//! Scope-isolated Stage 1 lexical retrieval using FTS5 instance vocabulary (`THM-RANK-05`).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, params_from_iter};
use skill_issue_application::{ApplicationError, ports::LexicalCandidateHit};
use skill_issue_domain::retrieval::{
    LexicalEvidence, STAGE1_FIELD_WEIGHTS, build_fts_terms, scoped_bm25_score,
};

use super::snapshot::{WINNER_COLUMNS, projection};
use crate::sqlite_store::{rows, sql_error};

/// Single visible winner population `V` resolved over all active skills before eligibility filtering.
pub(super) fn ranked_visible_winners(columns: &str) -> String {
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

struct VisibleDoc {
    token_count: u32,
    project_match: bool,
    record: skill_issue_application::ports::RetrievalSkill,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum QueryConcept {
    Exact(String),
    Prefix(String),
    Phrase(Vec<String>, bool),
}

struct SqliteNormalizer {
    conn: Connection,
}

impl SqliteNormalizer {
    fn new() -> Result<Self, ApplicationError> {
        let conn = Connection::open_in_memory().map_err(sql_error)?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE norm_fts USING fts5(
                 text,
                 tokenize = 'unicode61 remove_diacritics 2'
             );
             CREATE VIRTUAL TABLE norm_vocab USING fts5vocab(norm_fts, instance);",
        )
        .map_err(sql_error)?;
        Ok(Self { conn })
    }

    fn normalize_tokens(&self, input: &str) -> Result<Vec<String>, ApplicationError> {
        self.conn
            .execute("DELETE FROM norm_fts", [])
            .map_err(sql_error)?;
        self.conn
            .execute("INSERT INTO norm_fts(rowid, text) VALUES (1, ?1)", [input])
            .map_err(sql_error)?;
        rows(
            &self.conn,
            "SELECT term FROM norm_vocab WHERE doc = 1 ORDER BY offset ASC",
            [],
            |row| row.get::<_, String>(0),
        )
    }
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

fn next_prefix_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let next_code = u32::from(last).checked_add(1)?;
        let bumped = if (0xD800..=0xDFFF).contains(&next_code) {
            0xE000
        } else {
            next_code
        };
        if let Some(next_char) = char::from_u32(bumped) {
            chars.push(next_char);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

fn concept_from_parts(parts: Vec<String>, is_prefix: bool) -> Option<QueryConcept> {
    match parts.len() {
        0 => None,
        1 => parts.into_iter().next().map(|tok| {
            if is_prefix {
                QueryConcept::Prefix(tok)
            } else {
                QueryConcept::Exact(tok)
            }
        }),
        _ => Some(QueryConcept::Phrase(parts, is_prefix)),
    }
}

fn classify_normalized_term(
    normalizer: &SqliteNormalizer,
    term: &str,
) -> Result<Option<QueryConcept>, ApplicationError> {
    if let Some(quoted) = term.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Ok(concept_from_parts(
            normalizer.normalize_tokens(quoted)?,
            false,
        ));
    }
    let (raw, is_prefix) = match term.strip_suffix('*') {
        Some(base) => (base, true),
        None => (term, false),
    };
    Ok(concept_from_parts(
        normalizer.normalize_tokens(raw)?,
        is_prefix,
    ))
}

fn parse_concepts(query: &str) -> Result<Vec<QueryConcept>, ApplicationError> {
    let terms = build_fts_terms(query);
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let normalizer = SqliteNormalizer::new()?;
    let mut seen = BTreeSet::new();
    let mut concepts = Vec::new();
    for term in terms {
        if let Some(concept) = classify_normalized_term(&normalizer, &term)?
            && seen.insert(concept.clone())
        {
            concepts.push(concept);
        }
    }
    Ok(concepts)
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

fn accumulate_tf_row(
    row: &rusqlite::Row<'_>,
    visible: &BTreeMap<i64, VisibleDoc>,
    tfs: &mut BTreeMap<i64, f64>,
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
    }
    Ok(())
}

fn collect_term_tfs(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    base: &str,
    prefix: bool,
) -> Result<BTreeMap<i64, f64>, ApplicationError> {
    let (predicate, upper) = position_predicate(base, prefix);
    let sql = format!(
        "SELECT doc, col, COUNT(*) FROM skills_fts_vocab WHERE {predicate} GROUP BY doc, col"
    );
    let args = std::iter::once(base).chain(upper.as_deref());
    let mut stmt = db.prepare(&sql).map_err(sql_error)?;
    let mut iter = stmt.query(params_from_iter(args)).map_err(sql_error)?;
    let mut tfs = BTreeMap::new();
    while let Some(row) = iter.next().map_err(sql_error)? {
        accumulate_tf_row(row, visible, &mut tfs)?;
    }
    Ok(tfs)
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
            let offset: i64 = row.get(2).map_err(sql_error)?;
            out.insert((doc, col, offset));
        }
    }
    Ok(out)
}

fn collect_phrase_tfs(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    parts: &[String],
    prefix: bool,
) -> Result<BTreeMap<i64, f64>, ApplicationError> {
    let Some((first, rest)) = parts.split_first() else {
        return Ok(BTreeMap::new());
    };
    let mut anchors = load_term_positions(db, visible, first, false)?;
    for (idx, part) in rest.iter().enumerate() {
        if anchors.is_empty() {
            return Ok(BTreeMap::new());
        }
        let step = i64::try_from(idx + 1).unwrap_or(i64::MAX);
        let next = load_term_positions(db, visible, part, prefix && idx + 1 == rest.len())?;
        anchors.retain(|(doc, col, off)| {
            off.checked_add(step)
                .is_some_and(|target| next.contains(&(*doc, col.clone(), target)))
        });
    }
    let mut tfs = BTreeMap::new();
    for (doc, col, _) in anchors {
        let weight = field_weight(&col);
        if weight > 0.0 {
            *tfs.entry(doc).or_insert(0.0) += weight;
        }
    }
    Ok(tfs)
}

fn collect_concept_hits(
    db: &Connection,
    visible: &BTreeMap<i64, VisibleDoc>,
    concepts: Vec<QueryConcept>,
) -> Result<BTreeMap<i64, Vec<(f64, u32)>>, ApplicationError> {
    let mut per_doc: BTreeMap<i64, Vec<(f64, u32)>> = BTreeMap::new();
    for concept in concepts {
        let tfs = match concept {
            QueryConcept::Exact(base) => collect_term_tfs(db, visible, &base, false)?,
            QueryConcept::Prefix(base) => collect_term_tfs(db, visible, &base, true)?,
            QueryConcept::Phrase(parts, prefix) => collect_phrase_tfs(db, visible, &parts, prefix)?,
        };
        let df = u32::try_from(tfs.len()).unwrap_or(u32::MAX);
        for (doc, weighted_tf) in tfs {
            per_doc.entry(doc).or_default().push((weighted_tf, df));
        }
    }
    Ok(per_doc)
}

fn score_visible_hits(
    visible: &BTreeMap<i64, VisibleDoc>,
    per_doc: BTreeMap<i64, Vec<(f64, u32)>>,
    only_recommendable: bool,
) -> Vec<LexicalCandidateHit> {
    let doc_count = u32::try_from(visible.len()).unwrap_or(u32::MAX);
    let total_tokens: u64 = visible.values().map(|doc| u64::from(doc.token_count)).sum();
    let avgdl = (total_tokens as f64) / f64::from(doc_count);
    let mut scored = Vec::new();
    for (doc, term_hits) in per_doc {
        let Some(meta) = visible
            .get(&doc)
            .filter(|m| !only_recommendable || m.record.recommendable)
        else {
            continue;
        };
        let bm25 = scoped_bm25_score(meta.token_count, avgdl, doc_count, &term_hits);
        if bm25 < 0.0 {
            scored.push(LexicalCandidateHit {
                record: meta.record.clone(),
                evidence: LexicalEvidence {
                    bm25,
                    project_scope_match: meta.project_match,
                    ..LexicalEvidence::default()
                },
            });
        }
    }
    scored
}

fn sort_hits(hits: &mut [LexicalCandidateHit]) {
    hits.sort_by(|a, b| {
        a.evidence
            .bm25
            .total_cmp(&b.evidence.bm25)
            .then_with(|| a.record.key.scope_root_id.cmp(&b.record.key.scope_root_id))
            .then_with(|| a.record.key.skill_id.cmp(&b.record.key.skill_id))
    });
}

pub(in crate::sqlite_store) fn query_scoped(
    db: &Connection,
    project: &str,
    query: &str,
    only_recommendable: bool,
) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
    let concepts = parse_concepts(query)?;
    if concepts.is_empty() {
        return Ok(Vec::new());
    }
    let visible = load_visible_population(db, project)?;
    if visible.is_empty() {
        return Ok(Vec::new());
    }
    let per_doc = collect_concept_hits(db, &visible, concepts)?;
    let mut hits = score_visible_hits(&visible, per_doc, only_recommendable);
    sort_hits(&mut hits);
    Ok(hits)
}
