mod lexical;
mod publish;
mod snapshot;
#[cfg(test)]
pub(super) use snapshot::tests::observe_queries;
mod text;
pub(super) use snapshot::{current, hydrate, winners};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::{
    ApplicationError,
    ports::{
        IndexedSkillRecord, ResourceEntry, RootKind, ScopedSkillRoot, SkillIssueRecord, StoreHealth,
    },
};
use skill_issue_domain::{
    safety::{SkillIssueCode, SkillIssueSeverity},
    session::{ActiveCatalog, CatalogEntry, SkillKey},
};

use super::{rows, sql_error};

pub(super) use lexical::query_scoped_dual;
use lexical::ranked_visible_winners;
pub(in crate::sqlite_store) use publish::backfill_indexed_token_counts;
pub(super) use publish::{persist_publication, publish};
pub(super) use text::prepare;

#[derive(Clone, Serialize, Deserialize)]
#[serde(remote = "ResourceEntry")]
pub(in crate::sqlite_store) struct ResourceData {
    rel_path: String,
    kind: String,
    bytes: u64,
    sha256: String,
}

#[derive(Serialize, Deserialize)]
pub(in crate::sqlite_store) struct ResourceRow(#[serde(with = "ResourceData")] pub ResourceEntry);

pub(super) fn field<T: serde::de::DeserializeOwned>(
    row: &Row<'_>,
    name: &str,
) -> rusqlite::Result<T> {
    let col = row.as_ref().column_index(name)?;
    let raw: String = row.get(col)?;
    serde_json::from_str(&raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(err))
    })
}

fn read_record(row: &Row<'_>) -> rusqlite::Result<IndexedSkillRecord> {
    #[cfg(test)]
    snapshot::tests::record_decode();
    let metadata = Metadata::read(row)?;
    let index = IndexFields::read(row)?;
    let resources = field::<Vec<ResourceRow>>(row, "resources_json")?
        .into_iter()
        .map(|item| item.0)
        .collect::<Vec<_>>();
    let governance = super::governance::read_governance_meta(row, metadata.priority)?;
    Ok(IndexedSkillRecord {
        key: skill_key(row)?,
        rel_path: metadata.rel_path,
        scope_priority: metadata.priority,
        name: metadata.name,
        description: metadata.description,
        version: metadata.version,
        keywords: index.keywords,
        tags: index.tags,
        requires: index.requires,
        conflicts_with: index.conflicts,
        workflow_only: index.workflow_only,
        pinned: index.pinned,
        muted: index.muted,
        available: index.active,
        recommendable: index.recommendable,
        digest: row.get("file_sha256")?,
        bytes: row.get("body_bytes")?,
        token_estimate: row.get("token_estimate")?,
        resource_count: resources.len(),
        resources,
        governance,
    })
}

fn skill_key(row: &Row<'_>) -> rusqlite::Result<SkillKey> {
    Ok(SkillKey::new(
        row.get::<_, String>("scope_root_id")?,
        row.get::<_, String>("skill_id")?,
        row.get::<_, String>("content_fingerprint")?,
    ))
}

struct Metadata {
    rel_path: String,
    priority: u16,
    name: String,
    description: String,
    version: String,
}

impl Metadata {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            rel_path: row.get("rel_path")?,
            priority: row.get("priority")?,
            name: row.get("name")?,
            description: row.get("description")?,
            version: row.get("version")?,
        })
    }
}

struct IndexFields {
    keywords: Vec<String>,
    tags: Vec<String>,
    requires: Vec<(String, String)>,
    conflicts: Vec<(String, String)>,
    workflow_only: bool,
    pinned: bool,
    muted: bool,
    active: bool,
    recommendable: bool,
}

impl IndexFields {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            keywords: field(row, "keywords_json")?,
            tags: field(row, "tags_json")?,
            requires: field(row, "requires_json")?,
            conflicts: field(row, "conflicts_json")?,
            workflow_only: row.get("is_workflow_skill")?,
            pinned: row.get("is_pinned")?,
            muted: row.get("is_muted")?,
            active: row.get("is_active")?,
            recommendable: row.get("is_recommendable")?,
        })
    }
}

pub(super) fn eligible(
    db: &Connection,
    project: &str,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    query_winners(db, project, true)
}

pub(super) fn query_winners(
    db: &Connection,
    project: &str,
    only_recommendable: bool,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    let ranked = ranked_visible_winners("s.rowid_id");
    let filter = if only_recommendable {
        "AND s.is_recommendable = 1"
    } else {
        ""
    };
    rows(
        db,
        &format!(
            "{ranked} SELECT s.*, r.priority, r.project_key FROM ranked
             JOIN skills s USING (rowid_id) JOIN skill_roots r USING (scope_root_id)
             WHERE ranked.rank = 1 {filter} ORDER BY s.skill_id"
        ),
        [project],
        read_record,
    )
}

pub(super) fn static_catalog_token_estimate(
    db: &Connection,
    project: &str,
) -> Result<u64, ApplicationError> {
    let ranked = ranked_visible_winners("s.rowid_id");
    db.query_row(
        &format!(
            "{ranked} SELECT COALESCE(SUM(
            (length(CAST(s.name AS BLOB)) + length(CAST(s.description AS BLOB)) + 3) / 4
        ), 0) FROM ranked JOIN skills s USING (rowid_id)
        WHERE ranked.rank = 1 AND s.is_recommendable = 1"
        ),
        [project],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

pub(super) fn records_with_issues(
    db: &Connection,
    project: &str,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    rows(
        db,
        "SELECT s.*, r.priority, r.project_key FROM skills s JOIN skill_roots r USING (scope_root_id)
         WHERE (r.scope_kind = 'global' OR r.project_key = ?1
                OR (r.scope_kind = 'extra' AND r.project_key IS NULL))
         AND EXISTS (SELECT 1 FROM skill_issues i
                     WHERE i.scope_root_id = s.scope_root_id AND i.path = s.rel_path)
         ORDER BY s.scope_root_id, s.rel_path",
        [project],
        read_record,
    )
}

pub(super) fn record(
    db: &Connection,
    project: &str,
    skill: &str,
) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
    let ranked = ranked_visible_winners("s.rowid_id");
    db.query_row(
        &format!(
            "{ranked}
             SELECT s.*, r.priority, r.project_key
             FROM ranked
             JOIN skills s USING (rowid_id)
             JOIN skill_roots r USING (scope_root_id)
             WHERE ranked.rank = 1 AND s.skill_id = ?2"
        ),
        params![project, skill],
        read_record,
    )
    .optional()
    .map_err(sql_error)
}

fn parse_root_kind(kind: &str) -> Result<RootKind, ApplicationError> {
    match kind {
        "global" => Ok(RootKind::Global),
        "extra" => Ok(RootKind::Extra),
        "project" => Ok(RootKind::Project),
        _ => Err(ApplicationError::StoreCorrupt(
            "Invalid skill root kind".into(),
        )),
    }
}

pub(super) fn root(db: &Connection, id: &str) -> Result<Option<ScopedSkillRoot>, ApplicationError> {
    let row = db.query_row(
        "SELECT scope_kind, project_key, root_path, priority, portable_namespace FROM skill_roots WHERE scope_root_id = ?1", [id],
        |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(sql_error)?;
    row.map(
        |(kind, project_key, root_path, priority, portable_namespace)| {
            Ok(ScopedSkillRoot {
                scope_root_id: id.into(),
                scope_kind: parse_root_kind(&kind)?,
                project_key,
                root_path,
                priority,
                portable_namespace,
            })
        },
    )
    .transpose()
}

pub(super) fn roots(db: &Connection) -> Result<Vec<ScopedSkillRoot>, ApplicationError> {
    rows(
        db,
        "SELECT scope_root_id, scope_kind, project_key, root_path, priority, portable_namespace
         FROM skill_roots ORDER BY priority DESC, scope_root_id",
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )?
    .into_iter()
    .map(
        |(scope_root_id, kind, project_key, root_path, priority, portable_namespace)| {
            Ok(ScopedSkillRoot {
                scope_root_id,
                scope_kind: parse_root_kind(&kind)?,
                project_key,
                root_path,
                priority,
                portable_namespace,
            })
        },
    )
    .collect()
}

pub(super) fn revision(db: &Connection) -> Result<u64, ApplicationError> {
    db.query_row(
        "SELECT revision FROM catalog_meta WHERE singleton = 1",
        [],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

pub(super) fn analyzer_versions(db: &Connection) -> Result<(String, String), ApplicationError> {
    db.query_row(
        "SELECT analyzer_version, glossary_version FROM catalog_meta WHERE singleton = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(sql_error)
}

fn catalog_entry_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<((String, String), CatalogEntry)> {
    let key = SkillKey::new(
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get::<_, String>(2)?,
    );
    Ok((
        key.slot_id(),
        CatalogEntry {
            key,
            digest: row.get(3)?,
            bytes: row.get(4)?,
            available: row.get(5)?,
            scope_priority: row.get(6)?,
            project_key: row.get(7)?,
            rel_path: row.get(8)?,
        },
    ))
}

pub(super) fn active_catalog(db: &Connection) -> Result<ActiveCatalog, ApplicationError> {
    let entries = rows(
        db,
        "SELECT s.scope_root_id, s.skill_id, s.content_fingerprint, s.file_sha256, s.body_bytes,
                s.is_active, r.priority, r.project_key, s.rel_path
         FROM skills s JOIN skill_roots r USING (scope_root_id)",
        [],
        catalog_entry_row,
    )?
    .into_iter()
    .collect();
    Ok(ActiveCatalog {
        revision: revision(db)?,
        entries,
    })
}

pub(super) fn health(db: &Connection) -> Result<StoreHealth, ApplicationError> {
    let wal: String = db
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(sql_error)?;
    // A MATCH read verifies that the virtual table and its index are available.
    db.query_row(
        "SELECT COUNT(*) FROM skills_fts WHERE skills_fts MATCH 'healthcheck'",
        [],
        |row| row.get::<_, u64>(0),
    )
    .map_err(sql_error)?;
    let (indexed_skills, issue_count) = db.query_row(
        "SELECT (SELECT COUNT(*) FROM skills WHERE is_active), (SELECT COUNT(*) FROM skill_issues)",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(sql_error)?;
    Ok(StoreHealth {
        wal_and_fts_ok: wal.eq_ignore_ascii_case("wal"),
        catalog_revision: revision(db)?,
        indexed_skills,
        issue_count,
        alias_set_digest: super::governance::alias_set_digest(db)?,
    })
}

type IssueRow = (
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
);

fn read_issue_row(row: &Row<'_>) -> rusqlite::Result<IssueRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get::<_, Option<String>>(5)?.unwrap_or_default(),
        row.get(6)?,
    ))
}

pub(super) fn issues(
    db: &Connection,
    root: Option<&str>,
) -> Result<Vec<SkillIssueRecord>, ApplicationError> {
    rows(
        db,
        "SELECT path, skill_id, severity, code, message, pre_image_sha256, scope_root_id FROM skill_issues
        WHERE (?1 IS NULL OR scope_root_id = ?1) ORDER BY scope_root_id, path, id",
        [root],
        read_issue_row,
    )?
    .into_iter()
    .map(
        |(path, skill_id, severity, code, message, pre_image_sha256, scope_root_id)| {
            let severity = if severity == "error" {
                SkillIssueSeverity::Error
            } else {
                SkillIssueSeverity::Warning
            };
            let code = SkillIssueCode::parse_wire_code(&code).ok_or_else(|| {
                ApplicationError::StoreCorrupt(format!("Unknown skill issue code: {code}"))
            })?;
            Ok(SkillIssueRecord {
                scope_root_id,
                path,
                skill_id,
                severity,
                code,
                message,
                pre_image_sha256,
            })
        },
    )
    .collect()
}
