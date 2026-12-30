use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use skill_issue_application::{
    ApplicationError,
    ports::{
        CatalogPublishOutcome, CatalogPublishRequest, IndexedSkillRecord, RootKind, ScopedSkillRoot,
    },
};
use skill_issue_domain::{
    safety::SkillIssueSeverity,
    session::{CatalogEntry, TransitionOutcome},
};

use super::text::SearchText;
use super::{ResourceRow, revision};
use crate::sqlite_store::{encode, feed, session, sql_error};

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

const TOKEN_SCAN: &str = "SELECT doc FROM skills_fts_vocab";

fn indexed_token_counts(db: &Connection) -> Result<BTreeMap<i64, u32>, ApplicationError> {
    // The instance vocabulary is term-ordered, so grouping in SQL would sort it.
    let mut counts = BTreeMap::<i64, u32>::new();
    let mut scan = db.prepare(TOKEN_SCAN).map_err(sql_error)?;
    let mut docs = scan.query([]).map_err(sql_error)?;
    while let Some(row) = docs.next().map_err(sql_error)? {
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
    db.execute(
        "INSERT INTO skill_roots VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            root.scope_root_id,
            kind,
            root.project_key,
            root.root_path,
            root.priority,
            now
        ],
    )
    .map_err(sql_error)?;
    Ok(())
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
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    let resources = row
        .resources
        .iter()
        .cloned()
        .map(ResourceRow)
        .collect::<Vec<_>>();
    db.execute(
        "INSERT INTO skills (scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            keywords_json, tags_json, requires_json, conflicts_json, version, is_workflow_skill,
            is_active, is_recommendable, content_fingerprint, file_sha256, body_bytes,
            search_keywords, token_estimate, resources_json, is_pinned, is_muted, mtime_ns,
            indexed_at_ms, search_headings, search_body, heading_index_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
            ?17, ?18, ?19, ?20, ?21, ?22, 0, ?23, ?24, ?25, ?26)",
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
            text.headings.join(" "),
            text.body,
            encode(&text.headings)?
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
