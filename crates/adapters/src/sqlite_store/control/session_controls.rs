use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta},
};
use skill_issue_domain::session::SessionRef;

use super::{
    super::{catalog, decode, encode, feed, rows, session, sql_error},
    ControlResponse,
};

type Slots = BTreeSet<(String, String)>;

#[derive(Debug, Clone)]
pub struct SkillToggle {
    pub session_pk: String,
    pub root: String,
    pub skill: String,
    pub expected_generation: u64,
    pub pin: bool,
    pub enabled: bool,
}

impl SkillToggle {
    pub(super) fn name(&self) -> &'static str {
        if self.pin { "pin" } else { "mute" }
    }

    pub(super) fn body(&self) -> Value {
        let field = if self.pin { "pinned" } else { "muted" };
        json!({field:self.enabled,"expected_generation":self.expected_generation})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSkillSettings {
    pub pinned: Slots,
    pub muted: Slots,
}

pub(in crate::sqlite_store) fn all_session_settings(
    db: &Connection,
) -> Result<BTreeMap<String, SessionSkillSettings>, ApplicationError> {
    rows(
        db,
        "SELECT session_pk, pinned_skills_json, muted_skills_json FROM sessions",
        [],
        |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?
    .into_iter()
    .map(|(key, pinned, muted)| Ok((key, decode_settings(&pinned, &muted)?)))
    .collect()
}

fn decode_settings(pinned: &str, muted: &str) -> Result<SessionSkillSettings, ApplicationError> {
    Ok(SessionSkillSettings {
        pinned: decode(pinned)?,
        muted: decode(muted)?,
    })
}

fn settings(
    db: &Connection,
    pk: &str,
    generation: u64,
) -> Result<Option<SessionSkillSettings>, ApplicationError> {
    let value = db
        .query_row(
            "SELECT pinned_skills_json, muted_skills_json FROM sessions
        WHERE session_pk = ?1 AND context_generation = ?2",
            params![pk, generation],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    value
        .map(|(pinned, muted)| decode_settings(&pinned, &muted))
        .transpose()
}

pub(in crate::sqlite_store) fn session_skills(
    db: &Connection,
    target: &SessionRef,
    revision: u64,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    if catalog::revision(db)? != revision {
        return Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into(),
        ));
    }
    let settings =
        settings(db, &session::pk(&target.key), target.generation)?.ok_or_else(|| {
            ApplicationError::SessionBindingConflict("Session generation changed".into())
        })?;
    let mut skills = catalog::eligible(db, &target.scope.project_root)?;
    for skill in &mut skills {
        let key = skill.key.slot_id();
        skill.pinned |= settings.pinned.contains(&key);
        skill.muted |= settings.muted.contains(&key);
    }
    Ok(skills)
}

fn generation_mismatch(now: u64) -> ControlResponse {
    ControlResponse::error(
        409,
        "GENERATION_MISMATCH",
        "Session generation changed",
        now,
    )
}

pub(super) fn toggle(
    db: &Connection,
    req: &SkillToggle,
    now: u64,
) -> Result<ControlResponse, ApplicationError> {
    let Some(mut controls) = settings(db, &req.session_pk, req.expected_generation)? else {
        return Ok(generation_mismatch(now));
    };
    let slot = (req.root.clone(), req.skill.clone());
    let slots = if req.pin {
        &mut controls.pinned
    } else {
        &mut controls.muted
    };
    if req.enabled {
        slots.insert(slot);
    } else {
        slots.remove(&slot);
    }
    db.execute(
        "UPDATE sessions SET pinned_skills_json = ?2, muted_skills_json = ?3 WHERE session_pk = ?1",
        params![
            req.session_pk,
            encode(&controls.pinned)?,
            encode(&controls.muted)?
        ],
    )
    .map_err(sql_error)?;
    let mut payload = req.body();
    payload["session_pk"] = json!(req.session_pk);
    payload["scope_root_id"] = json!(req.root);
    payload["skill_id"] = json!(req.skill);
    feed::event(
        db,
        Some(&req.session_pk),
        "skill_control_changed",
        &payload,
        now,
    )?;
    Ok(ControlResponse::ok(200, payload, now))
}

pub(super) fn invalidate(
    db: &Connection,
    pk: &str,
    expected: u64,
    key: &str,
    now: u64,
) -> Result<ControlResponse, ApplicationError> {
    let reg = session::registry(db)?;
    let target = reg
        .sessions
        .values()
        .map(|state| state.session_ref())
        .find(|target| target.generation == expected && session::pk(&target.key) == pk);
    let Some(target) = target else {
        return Ok(generation_mismatch(now));
    };
    let now_ms = i64::try_from(now).unwrap_or(i64::MAX);
    let event = LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: target.clone(),
            source_id: format!("operator:{key}"),
            event_ts_ms: now_ms,
        },
        expected_gen: expected,
    };
    if session::lifecycle(db, &event, now_ms)? != LifecycleCommitOutcome::Applied {
        return Ok(generation_mismatch(now));
    }
    Ok(ControlResponse::ok(
        200,
        json!({"session_pk":pk,"context_generation":expected.saturating_add(1)}),
        now,
    ))
}
