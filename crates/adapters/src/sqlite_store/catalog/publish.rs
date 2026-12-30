use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use skill_issue_application::{
    ApplicationError,
    ports::{
        CatalogPublishOutcome, CatalogPublishRequest, IndexedSkillRecord, LexicalAnalyzerPort,
        RootKind, ScopedSkillRoot,
    },
};
use skill_issue_domain::{
    retrieval::{ANALYZER_VERSION, DocumentTextFields, GLOSSARY_VERSION},
    safety::SkillIssueSeverity,
    session::{CatalogEntry, TransitionOutcome},
};

use super::text::SearchText;
use super::{ResourceRow, revision};
use crate::sqlite_store::{encode, feed, governance::projection, session, sql_error};

pub(in crate::sqlite_store) fn persist_publication(
    db: &Connection,
    registry: &skill_issue_domain::session::SessionRegistry,
    now: u64,
) -> Result<(), ApplicationError> {
    for (key, state) in &registry.sessions {
        session::save_bindings(db, state, now)?;
        session::save_native_origins(db, registry, key)?;
    }
    publish_revision(db, registry.catalog.revision, now)
}

pub(in crate::sqlite_store) fn publish(
    db: &Connection,
    request: &CatalogPublishRequest,
    search: &[SearchText],
    now: u64,
) -> Result<CatalogPublishOutcome, ApplicationError> {
    let current = revision(db)?;
    if current != request.expected_revision {
        return Ok(CatalogPublishOutcome::RevisionConflict);
    }
    let mut registry = session::registry(db)?;
    let previous = registry.catalog.clone();
    if registry.apply_catalog_updated(current, &previous, request.catalog.clone())
        != TransitionOutcome::Applied
        || !catalog_consistent(request)
    {
        return Err(ApplicationError::InvalidArgs(
            "Invalid catalog revision or inconsistent records".into(),
        ));
    }
    replace_index(db, request, search, now)?;
    let overlay = request
        .overlay
        .as_ref()
        .map(projection::write)
        .transpose()?;
    db.execute(
        "UPDATE catalog_meta
         SET alias_set_digest = ?1, overlay_json = ?2, analyzer_version = ?3, glossary_version = ?4
         WHERE singleton = 1",
        params![
            request.alias_set_digest,
            overlay,
            ANALYZER_VERSION,
            GLOSSARY_VERSION
        ],
    )
    .map_err(sql_error)?;
    persist_publication(db, &registry, now)?;
    let next = request.catalog.revision;
    Ok(CatalogPublishOutcome::Published { revision: next })
}

fn replace_index(
    db: &Connection,
    request: &CatalogPublishRequest,
    search: &[SearchText],
    now: u64,
) -> Result<(), ApplicationError> {
    db.execute("DELETE FROM skill_roots", [])
        .map_err(sql_error)?;
    for root in &request.roots {
        insert_root(db, root, now)?;
    }
    for (record, text) in request.records.iter().zip(search) {
        insert_skill(db, record, text, now)?;
    }
    backfill_indexed_token_counts(db)?;
    insert_issues(db, request, now)
}

const TOKEN_SCAN: &str = "SELECT doc, col FROM skills_fts_vocab";

fn indexed_token_counts(db: &Connection) -> Result<BTreeMap<i64, u32>, ApplicationError> {
    // The instance vocabulary is term-ordered, so grouping in SQL would sort it.
    // Count only the five canonical content columns so auxiliary `analysis` tokens leave `dl` invariant.
    let mut counts = BTreeMap::<i64, u32>::new();
    let mut scan = db.prepare(TOKEN_SCAN).map_err(sql_error)?;
    let mut docs = scan.query([]).map_err(sql_error)?;
    while let Some(row) = docs.next().map_err(sql_error)? {
        let col: String = row.get(1).map_err(sql_error)?;
        if col == "analysis" {
            continue;
        }
        let count = counts.entry(row.get(0).map_err(sql_error)?).or_default();
        *count = count
            .checked_add(1)
            .ok_or_else(|| ApplicationError::StoreCorrupt("Indexed token count overflow".into()))?;
    }
    Ok(counts)
}

pub(in crate::sqlite_store) fn backfill_indexed_token_counts(
    db: &Connection,
) -> Result<(), ApplicationError> {
    // Both callers start with DEFAULT 0 (fresh inserts or ADD COLUMN).
    let counts = indexed_token_counts(db)?;
    let mut update = db
        .prepare("UPDATE skills SET indexed_token_count = ?1 WHERE rowid_id = ?2")
        .map_err(sql_error)?;
    for (doc, count) in counts {
        if update.execute(params![count, doc]).map_err(sql_error)? != 1 {
            return Err(ApplicationError::StoreCorrupt(
                "Orphaned FTS document".into(),
            ));
        }
    }
    Ok(())
}

fn publish_revision(db: &Connection, next: u64, now: u64) -> Result<(), ApplicationError> {
    db.execute(
        "UPDATE catalog_meta SET revision = ?1 WHERE singleton = 1",
        [next],
    )
    .map_err(sql_error)?;
    feed::event(
        db,
        None,
        "library_updated",
        &serde_json::json!({"catalog_revision": next}),
        now,
    )
}

fn catalog_consistent(request: &CatalogPublishRequest) -> bool {
    let roots: BTreeMap<&str, &ScopedSkillRoot> = request
        .roots
        .iter()
        .map(|root| (root.scope_root_id.as_str(), root))
        .collect();
    let projection = request
        .records
        .iter()
        .filter_map(|row| {
            let root = roots.get(row.key.scope_root_id.as_str())?;
            Some((
                row.key.slot_id(),
                CatalogEntry {
                    key: row.key.clone(),
                    digest: row.digest.clone(),
                    bytes: row.bytes,
                    available: row.available,
                    scope_priority: root.priority,
                    project_key: root.project_key.clone(),
                    rel_path: row.rel_path.clone(),
                },
            ))
        })
        .collect::<BTreeMap<_, _>>();
    projection.len() == request.records.len() && projection == request.catalog.entries
}

fn insert_root(db: &Connection, root: &ScopedSkillRoot, now: u64) -> Result<(), ApplicationError> {
    let kind = match root.scope_kind {
        RootKind::Global => "global",
        RootKind::Extra => "extra",
        RootKind::Project => "project",
    };
    let namespace = root
        .portable_namespace
        .as_deref()
        .or_else(|| (root.scope_kind == RootKind::Global).then_some("global"));
    db.execute(
        "INSERT INTO skill_roots VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            root.scope_root_id,
            kind,
            root.project_key,
            root.root_path,
            root.priority,
            now,
            namespace
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn prepare_skill_analysis(
    row: &IndexedSkillRecord,
    words: &str,
    headings_text: &str,
    body: &str,
) -> Result<String, ApplicationError> {
    let analyzer = crate::lexical::Phase2LexicalAnalyzer::shared()?;
    Ok(analyzer
        .analyze_document(&DocumentTextFields {
            name: &row.name,
            description: &row.description,
            keywords: words,
            headings: headings_text,
            body,
        })
        .encoded_analysis_text)
}

fn insert_skill(
    db: &Connection,
    row: &IndexedSkillRecord,
    text: &SearchText,
    now: u64,
) -> Result<(), ApplicationError> {
    let words = row
        .keywords
        .iter()
        .chain(&row.tags)
        .chain(&row.governance.effective_aliases)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    let resources = row
        .resources
        .iter()
        .cloned()
        .map(ResourceRow)
        .collect::<Vec<_>>();
    let text_digest = if row.governance.text_digest.is_empty() {
        row.digest.as_str()
    } else {
        row.governance.text_digest.as_str()
    };
    let headings_text = text.headings.join(" ");
    let analysis_text = prepare_skill_analysis(row, &words, &headings_text, &text.body)?;
    let evidence_status = row.governance.evidence_status.map(|s| s.as_str());
    db.execute(
        "INSERT INTO skills (scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            keywords_json, tags_json, requires_json, conflicts_json, version, is_workflow_skill,
            is_active, is_recommendable, content_fingerprint, file_sha256, body_bytes,
            search_keywords, token_estimate, resources_json, is_pinned, is_muted, mtime_ns,
            indexed_at_ms, search_headings, search_body, heading_index_json,
            text_digest, roles_json, domain, aliases_json, overlay_status, evidence_status,
            search_analysis)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
            ?17, ?18, ?19, ?20, ?21, ?22, 0, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33)",
        params![
            row.key.scope_root_id,
            row.key.skill_id,
            row.rel_path,
            text.canonical_dir,
            row.name,
            row.description,
            encode(&row.keywords)?,
            encode(&row.tags)?,
            encode(&row.requires)?,
            encode(&row.conflicts_with)?,
            row.version,
            row.workflow_only,
            row.available,
            row.recommendable,
            row.key.version_hash,
            row.digest,
            row.bytes,
            words,
            row.token_estimate,
            encode(&resources)?,
            row.pinned,
            row.muted,
            now,
            headings_text,
            text.body,
            encode(&text.headings)?,
            text_digest,
            encode(&row.governance.roles)?,
            row.governance.domain,
            encode(&row.governance.effective_aliases)?,
            row.governance.overlay_status.as_str(),
            evidence_status,
            analysis_text
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn insert_issues(
    db: &Connection,
    req: &CatalogPublishRequest,
    now: u64,
) -> Result<(), ApplicationError> {
    let mut insert = db
        .prepare(
            "INSERT INTO skill_issues
        (scope_root_id, path, skill_id, severity, code, message, pre_image_sha256, detected_at_ms)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(sql_error)?;
    for (root, diagnostics) in &req.issues_by_root {
        for issue in diagnostics {
            let severity = match issue.severity {
                SkillIssueSeverity::Error => "error",
                SkillIssueSeverity::Warning => "warning",
            };
            insert
                .execute(params![
                    root,
                    issue.path,
                    issue.skill_id,
                    severity,
                    issue.code.wire_code(),
                    issue.message,
                    issue.pre_image_sha256,
                    now
                ])
                .map_err(sql_error)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vocabulary_scan_uses_one_virtual_table_scan_without_temp_sort() -> rusqlite::Result<()> {
        // Arrange
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {TOKEN_SCAN}"))?;

        // Act
        let details = plan
            .query_map([], |r| r.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;

        // Assert
        assert_eq!(details.len(), 1);
        assert!(details[0].contains("SCAN skills_fts_vocab VIRTUAL TABLE"));
        assert!(!details[0].contains("USE TEMP B-TREE"));
        Ok(())
    }
}
