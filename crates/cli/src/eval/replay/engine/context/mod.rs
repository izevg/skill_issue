mod cache;

use std::{collections::BTreeSet, fs, path::Path};

use cache::{ArtifactKind, Entry, ReplayCache};
use serde_json::{Value, json};

use crate::output::Failure;

use super::{
    super::{
        super::fixtures::field,
        validation::{optional_array, rooted},
    },
    data::{Engine, project},
};

pub(super) struct ContextReplay {
    cache: ReplayCache,
    seeded: Option<u64>,
    markers: BTreeSet<String>,
}

impl ContextReplay {
    pub fn new(base: &Path) -> Self {
        Self {
            cache: ReplayCache::new(base.join("cache/replay-observation")),
            seeded: None,
            markers: BTreeSet::new(),
        }
    }

    pub fn observe(
        &mut self,
        engine: &Engine<'_>,
        event: &Value,
        result: &mut Value,
    ) -> Result<(), Failure> {
        let seq = event["seq"].as_u64().ok_or_else(invalid)?;
        let scopes = optional_array(&event["payload"], "seed_project_scopes");
        if !scopes.is_empty() {
            return self.seed(engine, scopes, seq, result);
        }
        let Some(seed) = self.seeded else {
            return Ok(());
        };
        match field(event, "type")? {
            "catalog_mutation" => self.update_skill(engine, event, seq, seed, result),
            "project_mutation" | "hook_event" => {
                self.observe_project(engine, event, seq, seed, result)
            }
            _ => Ok(()),
        }
    }

    fn seed(
        &mut self,
        engine: &Engine<'_>,
        scopes: &[Value],
        seq: u64,
        result: &mut Value,
    ) -> Result<(), Failure> {
        for scope in scopes {
            let key = scope.as_str().ok_or_else(invalid)?;
            let path = rooted(&engine.base, key)?.join("AGENTS.md");
            self.project_entry(key, seq, &path)?;
        }
        for (skill, path) in &engine.skill_paths {
            self.cache.observe(ArtifactKind::Skill, skill, seq, path)?;
        }
        result["cache_entries_seeded"] = json!(self.retained(seq)?);
        self.seeded = Some(seq);
        Ok(())
    }

    fn update_skill(
        &mut self,
        engine: &Engine<'_>,
        event: &Value,
        seq: u64,
        seed: u64,
        result: &mut Value,
    ) -> Result<(), Failure> {
        let skill = field(event, "skill_id")?;
        let path = engine.skill_paths.get(skill).ok_or_else(invalid)?;
        self.cache.observe(ArtifactKind::Skill, skill, seq, path)?;
        result["unrelated_cache_preserved"] =
            json!(self.cache.retained(ArtifactKind::Skill, seed)?);
        Ok(())
    }

    fn observe_project(
        &mut self,
        engine: &Engine<'_>,
        event: &Value,
        seq: u64,
        seed: u64,
        result: &mut Value,
    ) -> Result<(), Failure> {
        let key = format!(
            "{}/{}",
            field(event, "repo_root")?,
            field(event, "worktree_id")?
        );
        let path = project(&engine.base, event)?.join("AGENTS.md");
        let (text, entry) = self.project_entry(&key, seq, &path)?;
        let request = optional_array(result, "scorer_request_bodies").first();
        let sent_state = request
            .and_then(Value::as_str)
            .map(serde_json::from_str::<Value>)
            .transpose()
            .map_err(|_| invalid())?;
        let text = sent_state
            .as_ref()
            .and_then(|body| body["state"].as_str())
            .or_else(|| (event["type"] == "project_mutation").then_some(text.as_str()))
            .unwrap_or_default();
        let counts: serde_json::Map<_, _> = self
            .markers
            .iter()
            .map(|marker| (marker.clone(), json!(text.match_indices(marker).count())))
            .collect();
        result["context_marker_occurrences"] = json!(counts);
        result["context_uses_project_hash_from_seq"] = json!(entry.observed_at);
        result["project_cache_refresh_count"] =
            json!({"scope":key,"count":entry.generation.saturating_sub(1)});
        let mut retained = self.retained(seed)?;
        retained["since_seq"] = json!(seed);
        result["cache_entries_unchanged_since_seq"] = retained;
        Ok(())
    }

    fn project_entry(
        &mut self,
        scope: &str,
        seq: u64,
        path: &Path,
    ) -> Result<(String, Entry), Failure> {
        let text = fs::read_to_string(path)?;
        self.markers.extend(
            text.split(|ch: char| !(ch.is_ascii_uppercase() || ch == '_' || ch.is_ascii_digit()))
                .filter(|token| token.ends_with("_MARKER"))
                .map(str::to_owned),
        );
        Ok((
            text,
            self.cache
                .observe(ArtifactKind::Project, scope, seq, path)?,
        ))
    }

    fn retained(&self, seq: u64) -> Result<Value, Failure> {
        Ok(json!({
            "projects":self.cache.retained(ArtifactKind::Project, seq)?,
            "skills":self.cache.retained(ArtifactKind::Skill, seq)?,
        }))
    }
}

fn invalid() -> Failure {
    Failure::usage("Replay context cache event does not resolve to its materialized project")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{TestResult, engine, fixture, require};

    #[test]
    fn project_mutation_without_a_wire_request_counts_the_local_context_markers() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R13")?;
        let engine = engine(dir.path(), &row)?;
        let mut context = ContextReplay::new(&engine.base);
        let mut observed = json!({});
        require(context.observe(&engine, &row["events"][0], &mut observed))?;
        let mut result = json!({});
        let event = &row["events"][2];

        // Act
        require(context.observe(&engine, event, &mut result))?;

        // Assert
        assert_eq!(
            result["context_marker_occurrences"],
            json!({"ALPHA_MARKER":1,"BETA_MARKER":0})
        );
        Ok(())
    }
}
