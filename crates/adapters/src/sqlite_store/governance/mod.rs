//! SQLite governance projections: facets/overlay decoding, replay attestations, snapshots, and observations.

pub(super) mod projection;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Serialize, de::DeserializeOwned};
use skill_issue_application::{
    ApplicationError,
    ports::{
        GovernanceAuditSnapshot, GovernanceScopeObservation, IndexedSkillRecord,
        LocalReplayAttestation, SkillGovernanceMeta, governance::BindingCounts,
    },
};
use skill_issue_domain::governance::{
    EffectiveEvidenceStatus, LiveSkillDigest, OverlayStatus, ScopeTier,
};

use super::catalog;

impl super::SqliteStore {
    /// Whether a previous refresh projected overlay data into the shared catalog.
    pub fn has_overlay_projection(&self) -> Result<bool, ApplicationError> {
        self.read(|db| {
            db.query_row(
                "SELECT overlay_json IS NOT NULL OR alias_set_digest NOT IN ('', ?1)
                 FROM catalog_meta WHERE singleton = 1",
                [skill_issue_application::library::empty_alias_set_digest(
                    crate::digest::sha256_hex,
                )],
                |row| row.get(0),
            )
            .map_err(sql_error)
        })
    }
}

pub(super) fn sql_error(error: rusqlite::Error) -> ApplicationError {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    if matches!(
        error.sqlite_error_code(),
        Some(DatabaseCorrupt | NotADatabase)
    ) {
        return ApplicationError::StoreCorrupt(error.to_string());
    }
    ApplicationError::StoreUnavailable(error.to_string())
}

pub(super) fn encode(value: &impl Serialize) -> Result<String, ApplicationError> {
    serde_json::to_string(value)
        .map_err(|error| ApplicationError::StoreUnavailable(error.to_string()))
}

pub(super) fn decode<T: DeserializeOwned>(json: &str) -> Result<T, ApplicationError> {
    serde_json::from_str(json).map_err(|error| ApplicationError::StoreCorrupt(error.to_string()))
}

pub(super) fn rows<T>(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, ApplicationError> {
    db.prepare(sql)
        .map_err(sql_error)?
        .query_map(params, map)
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)
}

fn scope_tier_from_priority(priority: u16) -> ScopeTier {
    match priority {
        100 => ScopeTier::Project,
        50 => ScopeTier::Extra,
        _ => ScopeTier::Global,
    }
}

fn read_text_digest(row: &Row<'_>) -> rusqlite::Result<String> {
    let text_digest: String = row.get("text_digest")?;
    if text_digest.is_empty() {
        row.get("file_sha256")
    } else {
        Ok(text_digest)
    }
}

pub(super) fn read_governance_meta(
    row: &Row<'_>,
    scope_priority: u16,
) -> rusqlite::Result<SkillGovernanceMeta> {
    let overlay_raw: String = row.get("overlay_status")?;
    let evidence_raw: Option<String> = row.get("evidence_status")?;
    Ok(SkillGovernanceMeta {
        text_digest: read_text_digest(row)?,
        roles: catalog::field(row, "roles_json")?,
        domain: row.get("domain")?,
        scope_tier: scope_tier_from_priority(scope_priority),
        effective_aliases: catalog::field(row, "aliases_json")?,
        overlay_status: OverlayStatus::parse(&overlay_raw).unwrap_or(OverlayStatus::None),
        evidence_status: evidence_raw
            .as_deref()
            .and_then(EffectiveEvidenceStatus::parse),
    })
}

pub(super) fn alias_set_digest(db: &Connection) -> Result<String, ApplicationError> {
    db.query_row(
        "SELECT alias_set_digest FROM catalog_meta WHERE singleton = 1",
        [],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

pub(super) fn visible_winners(
    db: &Connection,
    project: &str,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    catalog::query_winners(db, project, false)
}

pub(super) fn load_replay_attestation(
    db: &Connection,
) -> Result<Option<LocalReplayAttestation>, ApplicationError> {
    db.query_row(
        "SELECT corpus_digest, rules_digest, alias_digest, test_set_digest, attested_at_ms
         FROM local_replay_attestations WHERE singleton = 1",
        [],
        |row| {
            Ok(LocalReplayAttestation {
                corpus_digest: row.get(0)?,
                rules_digest: row.get(1)?,
                alias_digest: row.get(2)?,
                test_set_digest: row.get(3)?,
                attested_at_ms: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(sql_error)
}

pub(super) fn save_replay_attestation(
    db: &Connection,
    attestation: &LocalReplayAttestation,
) -> Result<(), ApplicationError> {
    db.execute(
        "INSERT INTO local_replay_attestations
            (singleton, corpus_digest, rules_digest, alias_digest, test_set_digest, attested_at_ms)
         VALUES (1, ?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(singleton) DO UPDATE SET
            corpus_digest = excluded.corpus_digest,
            rules_digest = excluded.rules_digest,
            alias_digest = excluded.alias_digest,
            test_set_digest = excluded.test_set_digest,
            attested_at_ms = excluded.attested_at_ms",
        params![
            attestation.corpus_digest,
            attestation.rules_digest,
            attestation.alias_digest,
            attestation.test_set_digest,
            attestation.attested_at_ms,
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn all_active_skills(db: &Connection) -> Result<Vec<LiveSkillDigest>, ApplicationError> {
    rows(
        db,
        "SELECT scope_root_id, skill_id,
                CASE WHEN text_digest = '' THEN file_sha256 ELSE text_digest END
         FROM skills WHERE is_active = 1
         ORDER BY scope_root_id, skill_id",
        [],
        |row| {
            Ok(LiveSkillDigest {
                scope_root_id: row.get(0)?,
                skill_id: row.get(1)?,
                text_digest: row.get(2)?,
            })
        },
    )
}

fn publication(db: &Connection) -> Result<(u64, String, Option<String>), ApplicationError> {
    db.query_row(
        "SELECT revision, alias_set_digest, overlay_json FROM catalog_meta WHERE singleton = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .map_err(sql_error)
}

pub(super) fn audit_snapshot(
    db: &Connection,
    project_root: &str,
) -> Result<GovernanceAuditSnapshot, ApplicationError> {
    let (catalog_revision, alias_digest, published) = publication(db)?;
    Ok(GovernanceAuditSnapshot {
        catalog_revision,
        overlay: published
            .as_deref()
            .map(|raw| projection::read(raw, &alias_digest))
            .transpose()?,
        alias_set_digest: alias_digest,
        visible_winners: visible_winners(db, project_root)?,
        all_active_skills: all_active_skills(db)?,
        all_roots: catalog::roots(db)?,
        issues: catalog::issues(db, None)?,
        observations: observations(db, Some(project_root))?,
        replay_attestation: load_replay_attestation(db)?,
    })
}

fn binding_counts(row: &Row<'_>) -> rusqlite::Result<BindingCounts> {
    Ok(BindingCounts {
        delivered: row.get(5)?,
        recommended: row.get(6)?,
        unknown: row.get(7)?,
    })
}

fn map_observation_row(row: &Row<'_>) -> rusqlite::Result<GovernanceScopeObservation> {
    let raw_harness: String = row.get(1)?;
    Ok(GovernanceScopeObservation {
        project_root: row.get(0)?,
        harness_id: raw_harness.trim_matches('"').to_ascii_lowercase(),
        capability: row.get(2)?,
        context_generation: row.get(3)?,
        session_count: row.get(4)?,
        bindings: binding_counts(row)?,
        pinned_count: row.get(8)?,
        muted_count: row.get(9)?,
    })
}

pub(super) fn observations(
    db: &Connection,
    project_root: Option<&str>,
) -> Result<Vec<GovernanceScopeObservation>, ApplicationError> {
    rows(
        db,
        "WITH binding_stats AS (
            SELECT session_pk,
                COUNT(*) FILTER (WHERE delivery_state = 'delivered') AS delivered,
                COUNT(*) FILTER (WHERE delivery_state = 'recommended') AS recommended,
                COUNT(*) FILTER (WHERE delivery_state = 'unknown') AS unknown,
                MAX(CASE WHEN COALESCE(delivered_via, pending_channel) = 'mcp' THEN 1 ELSE 0 END) AS has_mcp,
                MAX(CASE WHEN COALESCE(delivered_via, pending_channel) = 'native_read' THEN 1 ELSE 0 END) AS has_native,
                MAX(CASE WHEN COALESCE(delivered_via, pending_channel) = 'cli' THEN 1 ELSE 0 END) AS has_cli
            FROM session_skill_states
            GROUP BY session_pk
        ),
        session_caps AS (
            SELECT s.session_pk, s.project_key, s.harness_id, s.context_generation,
                CASE
                    WHEN COALESCE(b.has_mcp, 0) + COALESCE(b.has_native, 0) + COALESCE(b.has_cli, 0) > 1 THEN 'mixed'
                    WHEN COALESCE(b.has_mcp, 0) = 1 THEN 'mcp'
                    WHEN COALESCE(b.has_native, 0) = 1 THEN 'native_read'
                    WHEN COALESCE(b.has_cli, 0) = 1 THEN 'cli'
                    ELSE 'push_only'
                END AS capability,
                COALESCE(b.delivered, 0) AS delivered,
                COALESCE(b.recommended, 0) AS recommended,
                COALESCE(b.unknown, 0) AS unknown,
                json_array_length(s.pinned_skills_json) AS pinned,
                json_array_length(s.muted_skills_json) AS muted
            FROM sessions s
            LEFT JOIN binding_stats b USING (session_pk)
            WHERE (?1 IS NULL OR s.project_key = ?1)
        )
        SELECT project_key, harness_id, capability, context_generation,
            COUNT(DISTINCT session_pk) AS session_count,
            COALESCE(SUM(delivered), 0) AS delivered_bindings,
            COALESCE(SUM(recommended), 0) AS recommended_bindings,
            COALESCE(SUM(unknown), 0) AS unknown_bindings,
            COALESCE(SUM(pinned), 0) AS pinned_count,
            COALESCE(SUM(muted), 0) AS muted_count
        FROM session_caps
        GROUP BY project_key, harness_id, capability, context_generation
        ORDER BY project_key, harness_id, capability, context_generation",
        [project_root],
        map_observation_row,
    )
}
