//! Revision-fenced winner projections and ordered batch hydration.
#[cfg(test)]
pub(in crate::sqlite_store) mod tests;
use super::{ranked_visible_winners, read_record, skill_key};
use crate::sqlite_store::{encode, rows};
use rusqlite::{Connection, Row, params};
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, RetrievalSkill},
};
use skill_issue_domain::session::SkillKey;

pub(in crate::sqlite_store) fn current(
    db: &Connection,
    project: &str,
    only_recommendable: bool,
) -> Result<(u64, Vec<RetrievalSkill>), ApplicationError> {
    Ok((
        super::revision(db)?,
        winners(db, project, only_recommendable)?,
    ))
}

pub(super) fn projection(row: &Row<'_>) -> rusqlite::Result<RetrievalSkill> {
    Ok(RetrievalSkill {
        key: skill_key(row)?,
        available: row.get("is_active")?,
        recommendable: row.get("is_recommendable")?,
        workflow_only: row.get("is_workflow_skill")?,
        pinned: row.get("is_pinned")?,
        muted: row.get("is_muted")?,
    })
}

pub(super) const WINNER_COLUMNS: &str =
    "s.rowid_id, s.scope_root_id, s.skill_id, s.content_fingerprint,
    s.is_active, s.is_recommendable, s.is_workflow_skill, s.is_pinned, s.is_muted";

pub(in crate::sqlite_store) fn winners(
    db: &Connection,
    project: &str,
    only_recommendable: bool,
) -> Result<Vec<RetrievalSkill>, ApplicationError> {
    let ranked = ranked_visible_winners(WINNER_COLUMNS);
    rows(
        db,
        &format!(
            "{ranked} SELECT * FROM ranked
         WHERE rank = 1 AND (NOT ?2 OR is_recommendable = 1) ORDER BY skill_id"
        ),
        params![project, only_recommendable],
        projection,
    )
}

pub(in crate::sqlite_store) fn hydrate(
    db: &Connection,
    project: &str,
    keys: &[SkillKey],
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let slots: Vec<_> = keys
        .iter()
        .map(|k| (&k.scope_root_id, &k.skill_id, &k.version_hash))
        .collect();
    let ranked = ranked_visible_winners("s.rowid_id");
    // Decode the selected keys once. Drive the indexed slot lookup from that
    // small batch before checking winner membership. Array offsets are integers.
    let selected = rows(
        db,
        &format!(
            "{ranked},
         wanted AS MATERIALIZED (
             SELECT key, json_extract(value, '$[0]') AS scope,
                    json_extract(value, '$[1]') AS skill, json_extract(value, '$[2]') AS version
             FROM json_each(?2)
         )
         SELECT s.*, r.priority FROM wanted
         CROSS JOIN skills s ON s.scope_root_id = wanted.scope
             AND s.skill_id = wanted.skill AND s.content_fingerprint = wanted.version
         CROSS JOIN ranked ON ranked.rowid_id = s.rowid_id AND ranked.rank = 1
         JOIN skill_roots r ON r.scope_root_id = s.scope_root_id
         ORDER BY wanted.key"
        ),
        params![project, encode(&slots)?],
        read_record,
    )?;
    if selected.len() != keys.len() {
        return Err(ApplicationError::SessionBindingConflict(
            "Catalog winner changed".into(),
        ));
    }
    Ok(selected)
}
