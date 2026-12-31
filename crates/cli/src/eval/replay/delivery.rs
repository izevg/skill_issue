use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use skill_issue_domain::session::SessionRef;

use super::{super::fixtures::field, validation::optional_array};
use crate::output::Failure;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct DeliveryReplay {
    cleared: BTreeMap<String, (u64, BTreeSet<String>)>,
}

impl DeliveryReplay {
    pub fn observe(
        &mut self,
        row: &Value,
        event: &Value,
        active_sessions: &BTreeMap<String, SessionRef>,
        outcome: &mut Value,
    ) -> Result<(), Failure> {
        let states = &outcome["delivery_state_by_session"];
        let Some(sessions) = states.as_object() else {
            return Ok(());
        };
        let current = field(event, "session_id")?;
        self.cleared.retain(|id, (generation, skills)| {
            skills.retain(|skill| states[id][skill] == "stale");
            !skills.is_empty()
                && active_sessions
                    .get(id)
                    .is_some_and(|s| s.generation == *generation)
        });
        self.track_invalidations(
            event,
            current,
            active_sessions.get(current),
            &states[current],
        )?;
        let projected: serde_json::Map<_, _> = sessions
            .iter()
            .map(|(id, state)| (id.clone(), self.session(row, id, state)))
            .collect();
        let active = projected.get(current).cloned().unwrap_or_else(|| json!({}));
        outcome["delivery_state_by_session"] = json!(projected);
        outcome["delivery_state"] = active;
        Ok(())
    }

    fn track_invalidations(
        &mut self,
        event: &Value,
        id: &str,
        session: Option<&SessionRef>,
        state: &Value,
    ) -> Result<(), Failure> {
        match field(event, "type")? {
            "post_compaction" => {
                let generation = session
                    .ok_or_else(|| Failure::unavailable("Missing compacted session"))?
                    .generation;
                let skills = state
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(_, value)| *value == "stale")
                    .map(|(skill, _)| skill.clone())
                    .collect();
                self.cleared.insert(id.into(), (generation, skills));
            }
            "catalog_mutation" => {
                let skill = field(event, "skill_id")?;
                for (_, bindings) in self.cleared.values_mut() {
                    bindings.remove(skill);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn session(&self, row: &Value, id: &str, actual: &Value) -> Value {
        let known = optional_array(row, "skill_catalog")
            .iter()
            .filter_map(|skill| skill["skill_id"].as_str());
        let mut projected: serde_json::Map<_, _> = known
            .map(|key| (key.to_owned(), json!("unknown")))
            .collect();
        for (skill, state) in actual.as_object().into_iter().flatten() {
            let cleared = self
                .cleared
                .get(id)
                .is_some_and(|(_, items)| items.contains(skill));
            let value = match state.as_str() {
                Some("stale") if cleared => json!("unknown"),
                Some("discovered") => json!("unknown"),
                _ => state.clone(),
            };
            projected.insert(skill.clone(), value);
        }
        Value::Object(projected)
    }
}
