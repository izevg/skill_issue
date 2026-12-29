use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use skill_issue_application::ApplicationError;
use skill_issue_domain::{
    activation::Tier,
    session::{
        BindingReason, BindingRecord, BindingStatus, DeliveryChannel, PendingSlot,
        ScoreObservation, SessionState, SkillKey,
    },
};

use super::{pk, rows, sql_error};

fn invalid() -> ApplicationError {
    ApplicationError::StoreCorrupt("Invalid persisted skill binding".into())
}

struct BindingRow {
    binding: BindingRecord,
    state: String,
    pending: Option<PendingSlot>,
    channel: Option<String>,
    tier: Option<String>,
}

fn channel_name(channel: DeliveryChannel) -> &'static str {
    match channel {
        DeliveryChannel::Mcp => "mcp",
        DeliveryChannel::Cli => "cli",
        DeliveryChannel::Native => "native_read",
    }
}

fn channel(raw: &str) -> Result<DeliveryChannel, ApplicationError> {
    match raw {
        "mcp" => Ok(DeliveryChannel::Mcp),
        "cli" => Ok(DeliveryChannel::Cli),
        "native_read" => Ok(DeliveryChannel::Native),
        _ => Err(invalid()),
    }
}

fn tier_name(tier: Tier) -> &'static str {
    match tier {
        Tier::Required => "required",
        Tier::Optional => "optional",
        Tier::None => "none",
    }
}

fn tier(raw: &str) -> Result<Tier, ApplicationError> {
    match raw {
        "required" => Ok(Tier::Required),
        "optional" => Ok(Tier::Optional),
        "none" => Ok(Tier::None),
        _ => Err(invalid()),
    }
}

impl BindingRow {
    fn into_binding(self) -> Result<BindingRecord, ApplicationError> {
        let mut binding = self.binding;
        binding.status = status(&self.state, self.pending)?;
        binding.delivered_via = self.channel.as_deref().map(channel).transpose()?;
        if let Some((score, raw)) = binding.score.as_mut().zip(self.tier.as_deref()) {
            score.tier = tier(raw)?;
        }
        Ok(binding)
    }
}

fn status(state: &str, pending: Option<PendingSlot>) -> Result<BindingStatus, ApplicationError> {
    Ok(match state {
        "discovered" => BindingStatus::Fresh,
        "eligible" => BindingStatus::Eligible,
        "recommended" => BindingStatus::Recommended,
        "delivered" => BindingStatus::Delivered,
        "load_requested" => BindingStatus::LoadPending(pending.ok_or_else(invalid)?),
        "unknown" => BindingStatus::LoadUnknown,
        "stale" => BindingStatus::Deactivated,
        _ => return Err(invalid()),
    })
}

pub(super) fn load(
    db: &Connection,
    id: &str,
) -> Result<BTreeMap<(String, String), BindingRecord>, ApplicationError> {
    rows(
        db,
        "SELECT * FROM session_skill_states WHERE session_pk = ?1",
        [id],
        parse,
    )?
    .into_iter()
    .map(|row| {
        row.into_binding()
            .map(|binding| (binding.key.slot_id(), binding))
    })
    .collect()
}

fn parse(row: &rusqlite::Row<'_>) -> rusqlite::Result<BindingRow> {
    let binding = base_binding(row)?;
    let state = row.get::<_, String>("delivery_state")?;
    let pending = (state == "load_requested")
        .then(|| pending(row, &binding.key, binding.generation))
        .transpose()?;
    Ok(BindingRow {
        state,
        pending,
        channel: row.get("delivered_via")?,
        tier: row.get("last_tier")?,
        binding,
    })
}

fn read_key(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillKey> {
    Ok(SkillKey::new(
        row.get::<_, String>("scope_root_id")?,
        row.get::<_, String>("skill_id")?,
        row.get::<_, String>("content_fingerprint")?,
    ))
}

fn base_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<BindingRecord> {
    let reason: Option<String> = row.get("last_reason")?;
    Ok(BindingRecord {
        key: read_key(row)?,
        generation: row.get("context_generation")?,
        score: score(row)?,
        last_reason: reason.as_deref().and_then(BindingReason::parse),
        status: BindingStatus::Fresh,
        delivered_via: None,
        delivered_at_ms: row.get("delivered_at_ms")?,
        last_recommended_turn: row.get("last_recommended_turn_seq")?,
        rec_count: row.get("recommended_count")?,
        reentry_armed: row.get("re_entry_armed")?,
        applied_seq_floor: row.get("last_applied_turn_seq")?,
    })
}

fn score(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<ScoreObservation>> {
    row.get::<_, Option<u16>>("last_probability_bps")?
        .map(|score_bps| -> rusqlite::Result<_> {
            Ok(ScoreObservation {
                score_bps,
                ema_bps: row.get("ema_probability_bps")?,
                tier: Tier::None,
                eligible: row.get("score_eligible")?,
            })
        })
        .transpose()
}

fn pending(
    row: &rusqlite::Row<'_>,
    key: &SkillKey,
    generation: u64,
) -> rusqlite::Result<PendingSlot> {
    let pending_channel = row.get::<_, String>("pending_channel")?;
    let bad_column = || {
        rusqlite::Error::InvalidColumnType(
            0,
            "pending load data".into(),
            rusqlite::types::Type::Text,
        )
    };
    Ok(PendingSlot {
        invocation_id: row
            .get::<_, String>("last_invocation_id")?
            .parse()
            .map_err(|_| bad_column())?,
        channel: channel(&pending_channel).map_err(|_| bad_column())?,
        version_hash: key.version_hash.clone(),
        generation,
        expected_bytes: row.get("pending_total_bytes")?,
        expected_digest: row.get("pending_file_sha256")?,
        deadline_ms: row.get("pending_deadline_ms")?,
        whole_file: row.get("pending_is_full")?,
        tool_id: row.get("pending_tool_id")?,
    })
}

pub(in crate::sqlite_store) fn save_bindings(
    db: &Connection,
    state: &SessionState,
    at: u64,
) -> Result<(), ApplicationError> {
    let id = pk(&state.session_ref().key);
    db.execute(
        "DELETE FROM session_skill_states WHERE session_pk = ?1",
        [&id],
    )
    .map_err(sql_error)?;
    let mut stmt = db.prepare(
        "INSERT INTO session_skill_states (session_pk, scope_root_id, skill_id, content_fingerprint,
          context_generation, delivery_state, last_invocation_id, pending_channel, pending_file_sha256,
          pending_total_bytes, pending_is_full, pending_deadline_ms, pending_tool_id, re_entry_armed,
          last_recommended_turn_seq, last_applied_turn_seq, last_probability_bps, ema_probability_bps,
          last_tier, score_eligible, last_reason, delivered_via, delivered_at_ms, recommended_count,
          updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
          ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
    ).map_err(sql_error)?;
    for binding in state.bindings.values() {
        save_row(&mut stmt, &id, binding, at)?;
    }
    Ok(())
}

fn save_row(
    stmt: &mut rusqlite::Statement<'_>,
    id: &str,
    row: &BindingRecord,
    at: u64,
) -> Result<(), ApplicationError> {
    let (state, pending) = match &row.status {
        BindingStatus::Fresh => ("discovered", None),
        BindingStatus::Eligible => ("eligible", None),
        BindingStatus::Recommended => ("recommended", None),
        BindingStatus::LoadPending(slot) => ("load_requested", Some(slot)),
        BindingStatus::Delivered => ("delivered", None),
        BindingStatus::LoadUnknown => ("unknown", None),
        BindingStatus::Deactivated => ("stale", None),
    };
    stmt.execute(params![
        id,
        row.key.scope_root_id,
        row.key.skill_id,
        row.key.version_hash,
        row.generation,
        state,
        pending.map(|slot| slot.invocation_id.to_string()),
        pending.map(|slot| channel_name(slot.channel)),
        pending.map(|slot| &slot.expected_digest),
        pending.map(|slot| slot.expected_bytes),
        pending.map(|slot| slot.whole_file),
        pending.map(|slot| slot.deadline_ms),
        pending.and_then(|slot| slot.tool_id.as_ref()),
        row.reentry_armed,
        row.last_recommended_turn,
        row.applied_seq_floor,
        row.score.map(|score| score.score_bps),
        row.score.map(|score| score.ema_bps),
        row.score.map(|score| tier_name(score.tier)),
        row.score.map(|score| score.eligible),
        row.last_reason.map(|reason| reason.as_str()),
        row.delivered_via.map(channel_name),
        row.delivered_at_ms,
        row.rec_count,
        at
    ])
    .map_err(sql_error)?;
    Ok(())
}
