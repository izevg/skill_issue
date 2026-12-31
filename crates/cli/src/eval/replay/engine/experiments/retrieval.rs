use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::{Value, json};
use skill_issue_application::{
    admin::replay::{ReplayAnchor, anchor_shortlist},
    ports::{IndexedSkillRecord, StateStorePort},
};

use super::{Engine, Failure, field, optional_array};

pub(super) struct Selection {
    pub keys: Vec<String>,
    pub evidence: Value,
}

impl Selection {
    pub fn full(catalog: &[IndexedSkillRecord]) -> Self {
        Self {
            keys: catalog
                .iter()
                .map(|skill| skill.key.skill_id.clone())
                .collect(),
            evidence: json!({}),
        }
    }
}

pub(super) fn shortlist(
    engine: &Engine<'_>,
    row: &Value,
    event: &Value,
    catalog: &[IndexedSkillRecord],
    project: &str,
) -> Result<Selection, Failure> {
    let config = &row["runtime_config"];
    let limit = size(config, "shortlist_m", 64)?;
    match config["retrieval_fixture_boundary"].as_str() {
        Some("fts5_alias_rank") => glossary_rank(engine, config, event, catalog, limit),
        Some("ranked_rrf_stream") => reserve(row, event, catalog, limit),
        _ if catalog.len() <= limit => Ok(Selection::full(catalog)),
        _ => {
            let ranked = engine
                .store
                .query_lexical_candidates(project, field(event, "prompt")?)?;
            let mut selection = Selection::full(catalog);
            selection.keys = tail(
                ranked.into_iter().map(|hit| hit.record.key.skill_id),
                &selection.keys,
                limit,
            );
            Ok(selection)
        }
    }
}

fn glossary_rank(
    engine: &Engine<'_>,
    config: &Value,
    event: &Value,
    catalog: &[IndexedSkillRecord],
    limit: usize,
) -> Result<Selection, Failure> {
    let glossary = config["fts5_aliases"]
        .as_object()
        .ok_or_else(|| Failure::usage("Replay FTS5 glossary is missing"))?;
    let index = engine.store.replay_fts()?;
    for skill in catalog {
        let raw = read_indexed_document(engine, &skill.key.skill_id)?;
        let body = raw
            .split_once("\n---")
            .and_then(|(_, section)| section.split_once('\n'))
            .map_or("", |(_, body)| body);
        let aliases = aliases(glossary, &skill.description);
        index.insert(
            &skill.key.skill_id,
            &skill.name,
            &skill.description,
            body,
            &aliases,
        )?;
    }
    let terms: BTreeSet<_> = glossary
        .iter()
        .flat_map(|(key, names)| {
            std::iter::once(key.as_str()).chain(
                names
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
        })
        .collect();
    let matched: Vec<_> = index
        .tokenize(field(event, "prompt")?)?
        .into_iter()
        .filter(|token| terms.contains(token.as_str()))
        .collect();
    let hits = match matched.as_slice() {
        [token] => index.rank(token)?,
        _ => Vec::new(),
    };
    Ok(Selection {
        keys: tail(hits, &Selection::full(catalog).keys, limit),
        evidence: json!({"lexical_query_tokens": matched}),
    })
}

fn read_indexed_document(engine: &Engine<'_>, id: &str) -> Result<String, Failure> {
    let path = engine
        .skill_paths
        .get(id)
        .ok_or_else(|| Failure::usage("Indexed replay skill is missing its fixture document"))?;
    Ok(fs::read_to_string(path)?)
}

fn aliases(glossary: &serde_json::Map<String, Value>, description: &str) -> String {
    let folded = description.to_lowercase();
    glossary
        .iter()
        .filter(|(canonical, _)| folded.contains(canonical.as_str()))
        .flat_map(|(_, names)| names.as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

fn tail(hits: impl IntoIterator<Item = String>, full: &[String], limit: usize) -> Vec<String> {
    let valid: BTreeSet<_> = full.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    hits.into_iter()
        .chain(full.iter().cloned())
        .filter(|id| valid.contains(id.as_str()) && seen.insert(id.clone()))
        .take(limit)
        .collect()
}

fn reserve(
    row: &Value,
    event: &Value,
    catalog: &[IndexedSkillRecord],
    limit: usize,
) -> Result<Selection, Failure> {
    let versions = catalog
        .iter()
        .map(|skill| (skill.key.skill_id.as_str(), skill.digest.as_str()))
        .collect::<BTreeMap<_, _>>();
    let anchors = optional_array(row, "initial_anchors")
        .iter()
        .map(anchor)
        .collect::<Result<Vec<_>, _>>()?;
    let ranks: Vec<_> = optional_array(&event["payload"], "rrf_ranked_keys")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let cap = size(&row["runtime_config"], "anchor_cap_a_max", 6)?;
    let shortlist = anchor_shortlist(anchors, &versions, &ranks, limit, cap);
    let keys: Vec<_> = shortlist
        .reserved
        .iter()
        .chain(&shortlist.fill)
        .map(|id| (*id).to_owned())
        .collect();
    Ok(Selection {
        evidence: json!({
            "reserved_anchors_exact":shortlist.reserved,"stale_anchor_evicted":shortlist.stale,
            "anchor_overflow_evicted_exact":shortlist.overflow,"shortlist_size_exact":keys.len(),
            "rrf_fill_keys_exact":shortlist.fill,
        }),
        keys,
    })
}

fn anchor(value: &Value) -> Result<ReplayAnchor<'_>, Failure> {
    Ok(ReplayAnchor {
        skill_id: field(value, "skill_id")?,
        version: field(value, "version_hash")?,
        last_active_turn: value["last_active_turn_seq"].as_u64().unwrap_or_default(),
        score: value["last_score"].as_f64().unwrap_or_default(),
    })
}

fn size(config: &Value, key: &str, default: usize) -> Result<usize, Failure> {
    config[key].as_u64().map_or(Ok(default), |size| {
        usize::try_from(size).map_err(|_| Failure::usage("Replay shortlist limit is out of range"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{TestResult, engine, fixture, require};

    #[test]
    fn lexical_fill_skips_stale_and_duplicate_hits() {
        // Arrange
        let hits = ["removed", "sql-migrate", "sql-migrate"].map(String::from);
        let eligible = ["git-rebase", "sql-migrate"].map(String::from);

        // Act
        let selected = tail(hits, &eligible, 2);

        // Assert
        assert_eq!(selected, ["sql-migrate", "git-rebase"]);
    }

    #[test]
    fn a_catalog_at_the_limit_is_kept_without_a_lexical_query() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let engine = engine(dir.path(), &row)?;
        let project = engine.base.to_string_lossy();
        let catalog = engine.store.list_eligible_skills(&project)?;
        let settings = json!({"runtime_config":{"shortlist_m":2}});

        // Act
        let selected = require(shortlist(
            &engine,
            &settings,
            &json!({}),
            &catalog,
            &project,
        ))?;

        // Assert
        assert_eq!(selected.keys, ["git-rebase", "sql-migrate"]);
        Ok(())
    }

    #[test]
    fn indexed_document_reads_include_the_actual_skill_body() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let engine = engine(dir.path(), &row)?;

        // Act
        let document = require(read_indexed_document(&engine, "sql-migrate"))?;

        // Assert
        assert_eq!(row["skill_catalog"][0]["raw_markdown"], document);
        Ok(())
    }
}
