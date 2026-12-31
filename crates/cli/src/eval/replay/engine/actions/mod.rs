mod corrupt_hook;
mod setup;
mod skill_repair;

pub(super) use corrupt_hook::observe_corrupt_hook;

use std::fs::{self, OpenOptions};

use serde_json::{Value, json};
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::{
    ApplicationError,
    library::{RepairDeps, RepairMode, RepairOutcome, RepairRequest, repair_skill},
    ports::{ClockPort, IndexedSkillRecord, LibraryFsPort, SkillFileTarget, StateStorePort},
    push::{
        HostReceiptEvidence, ToolInput, ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest,
        handle_tool_observed,
    },
};
use skill_issue_domain::{
    governor::{NativeOrigin, Visibility},
    session::SessionRef,
};

use crate::{commands::issue_json, output::Failure};

use super::{
    super::super::fixtures::{field, hash, verify},
    data::{Engine, project},
};

impl Engine<'_> {
    pub(in crate::eval::replay::engine) fn admin_event(
        &mut self,
        event: &Value,
        kind: &str,
    ) -> Result<Value, Failure> {
        match kind {
            "index_refresh" => {
                self.index()?;
                self.catalog()
            }
            "doctor" | "storage_checkpoint" => self.catalog(),
            "storage_fault" => self.corrupt(),
            "storage_recover" => self.recover_storage(),
            "catalog_mutation" | "project_mutation" => self.mutation(event, kind),
            "setup" | "uninstall" => setup::run(&self.base, self.harness_snapshots, event, kind),
            "dry_run_repair" | "operator_repair" | "operator_rollback" => {
                self.repair_event(event, kind)
            }
            _ => Err(Failure::usage("Replay event adapter is unavailable")),
        }
    }

    fn catalog(&self) -> Result<Value, Failure> {
        let health = self.store.health_check()?;
        let records = self
            .store
            .list_eligible_skills(&self.base.to_string_lossy())?;
        let skills: Vec<_> = records.iter().map(|record| &record.key.skill_id).collect();
        let issues: Vec<_> = self
            .store
            .list_skill_issues(None)?
            .iter()
            .map(issue_json)
            .collect();
        let check = skill_repair::catalog_diagnostics(self)?;
        Ok(json!({
            "skills":skills,"wal_mode":health.wal_and_fts_ok,"index_healthy":health.wal_and_fts_ok,
            "sqlite_integrity_check":self.store.replay_integrity_check()?,
            "issues":issues,"catalog_revision":health.catalog_revision,
            "diagnostics_include":check.0,"name_conflict_paths_exact":check.1,"originals_mutated":false,
        }))
    }

    fn corrupt(&self) -> Result<Value, Failure> {
        OpenOptions::new()
            .write(true)
            .open(self.store.path())?
            .set_len(64)?;
        Ok(json!({"storage_fault":"truncate_header_64_bytes"}))
    }

    fn recover_storage(&mut self) -> Result<Value, Failure> {
        let path = self.store.path().to_owned();
        fs::rename(&path, self.base.join("corrupt-state.db"))?;
        self.store = SqliteStore::open_with_clock(&path, self.clock.clone())?;
        self.index()?;
        self.catalog()
    }

    fn mutation(&self, event: &Value, kind: &str) -> Result<Value, Failure> {
        let payload = &event["payload"];
        let (path, field_canonical, key) = if kind == "catalog_mutation" {
            (
                self.skill_path(event)?.to_owned(),
                "after_raw_markdown",
                "after_version_hash",
            )
        } else {
            (
                project(&self.base, event)?.join("AGENTS.md"),
                "after_bytes",
                "after_hash",
            )
        };
        let applied_hash = write_mutation(&path, payload, field_canonical, key)?;
        if kind == "catalog_mutation" {
            self.index()?;
        }
        Ok(json!({"applied_hash":applied_hash}))
    }

    fn skill_path(&self, event: &Value) -> Result<&std::path::Path, Failure> {
        let skill = field(event, "skill_id")?;
        self.skill_paths
            .get(skill)
            .map(|path| path.as_path())
            .ok_or_else(|| ApplicationError::SkillNotFound(skill.into()).into())
    }

    fn repair_event(&self, event: &Value, kind: &str) -> Result<Value, Failure> {
        let request = repair_request(self, event)?;
        let deps = RepairDeps { fs: &self.fs };
        if kind == "operator_rollback" {
            return self.rollback_event(event, request);
        }
        let result = repair_skill(&deps, &request)?;
        if kind == "dry_run_repair" {
            return Ok(json!({"originals_mutated":false}));
        }
        if event["payload"]["approved"] == true && event["payload"].get("after_bytes").is_some() {
            skill_repair::approve(self, &request, &event["payload"])?;
        } else {
            apply_proposed_repair(&deps, request, result)?;
        }
        self.index()?;
        Ok(json!({"originals_mutated":true}))
    }

    fn rollback_event(&self, event: &Value, request: RepairRequest) -> Result<Value, Failure> {
        let target = SkillFileTarget {
            scope_root_id: request.root.scope_root_id,
            skill_id: request.skill_id,
            target_rel_path: request.rel_path,
        };
        let selected = self
            .fs
            .rollback_repair(&target, None, false)?
            .ok_or_else(|| {
                Failure::new(
                    4,
                    "BACKUP_NOT_FOUND",
                    "Replay rollback has no matching backup",
                )
            })?;
        let restored = self
            .fs
            .rollback_repair(&target, Some(&selected.backup_id), true)?
            .ok_or_else(|| Failure::new(4, "BACKUP_NOT_FOUND", "Replay rollback backup changed"))?;
        self.index()?;
        let sha256 = format!("sha256:{}", restored.post_image_sha256);
        if let Some(expected) = event["payload"].get("restored_sha256") {
            verify(fs::read(self.skill_path(event)?)?, expected)?;
        }
        Ok(json!({"rollback_sha256_exact":sha256}))
    }

    pub(in crate::eval::replay::engine) fn native_read(
        &self,
        event: &Value,
        session: &SessionRef,
        record: &IndexedSkillRecord,
    ) -> Result<Value, Failure> {
        let path = self.skill_path(event)?.to_string_lossy().into_owned();
        let stat = self
            .fs
            .stat_skill_artifact(&record.key.scope_root_id, &path)?
            .ok_or_else(|| ApplicationError::SkillNotFound(record.key.skill_id.clone()))?;
        let time = i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX);
        let complete = event["outcome"] == "ok";
        let evidence = complete.then(|| HostReceiptEvidence {
            origin: NativeOrigin::Unsolicited,
            pending_origin_retained: false,
            pending_slot_matches: false,
            invocation_id: 0,
            skill_key: record.key.clone(),
            observed_path: stat.canonical_path,
            observed_handle: stat.file_handle,
            observed_bytes: stat.utf8_bytes,
            observed_digest: stat.digest,
            receipt_ts_ms: time,
        });
        let outcome = handle_tool_observed(
            &ToolObserveDeps {
                store: &self.store,
                fs: &self.fs,
                clock: self.clock.as_ref(),
            },
            &ToolObserveRequest {
                session: session.clone(),
                tool_id: field(event, "event_id")?.into(),
                input: ToolInput::ReadFile {
                    path: evidence
                        .as_ref()
                        .map_or(path, |receipt| receipt.observed_path.clone()),
                    success: Some(true),
                    visible: if complete {
                        Visibility::Complete
                    } else {
                        Visibility::Unknown
                    },
                    has_range: false,
                    has_filter: false,
                },
                workspace_rel_path: None,
                host_receipt: evidence,
                event_ts_ms: time,
            },
        );
        let delivered = matches!(outcome, ToolObserveOutcome::DeliveredUnsolicited);
        Ok(json!({"loaded_tokens":if delivered { record.bytes.div_ceil(4) } else { 0 }}))
    }
}

fn apply_proposed_repair(
    deps: &RepairDeps<'_>,
    mut request: RepairRequest,
    result: RepairOutcome,
) -> Result<(), Failure> {
    let RepairOutcome::Planned {
        plan_id,
        pre_image_sha256,
        ..
    } = result
    else {
        return Err(Failure::usage("Replay repair has no applicable plan"));
    };
    request.mode = RepairMode::Apply;
    request.plan_id = Some(plan_id);
    request.expected_sha256 = Some(pre_image_sha256);
    repair_skill(deps, &request)?;
    Ok(())
}

fn write_mutation(
    path: &std::path::Path,
    payload: &Value,
    field: &str,
    digest_key: &str,
) -> Result<String, Failure> {
    if let Some(before) = payload["before_bytes"].as_str()
        && fs::read(path)? != before.as_bytes()
    {
        return Err(Failure::new(
            6,
            "PRE_IMAGE_MISMATCH",
            "Replay mutation pre-image differs",
        ));
    }
    let after = payload[field]
        .as_str()
        .or_else(|| payload["after_bytes"].as_str())
        .ok_or_else(|| Failure::usage("Missing replay mutation bytes"))?;
    verify(
        after,
        payload.get(digest_key).unwrap_or(&payload["after_hash"]),
    )?;
    fs::write(path, after)?;
    Ok(hash(after))
}

fn repair_request(engine: &Engine<'_>, event: &Value) -> Result<RepairRequest, Failure> {
    let path = engine.skill_path(event)?;
    let root = engine
        .roots
        .iter()
        .find(|root| path.starts_with(&root.root_path))
        .cloned()
        .ok_or_else(|| Failure::usage("Replay repair target has no root"))?;
    let rel = path
        .strip_prefix(&root.root_path)
        .map_err(|_| Failure::usage("Invalid repair path"))?;
    let skill = field(event, "skill_id")?;
    Ok(RepairRequest {
        root,
        skill_id: skill.into(),
        rel_path: rel.to_string_lossy().into_owned(),
        dir_slug: skill.into(),
        mode: RepairMode::DryRun,
        plan_id: None,
        expected_sha256: None,
        keyword_edit: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{
        TestResult, engine, error_code, fixture, require,
    };

    #[test]
    fn operator_apply_requires_a_proposed_repair() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let engine = engine(dir.path(), &row)?;
        let requested = require(repair_request(&engine, &json!({"skill_id":"sql-migrate"})))?;
        let deps = RepairDeps { fs: &engine.fs };

        // Act
        let code = error_code(apply_proposed_repair(
            &deps,
            requested,
            RepairOutcome::NoRepairNeeded,
        ));

        // Assert
        assert_eq!(code, "INVALID_ARGS");
        Ok(())
    }

    #[test]
    fn operator_repair_does_not_install_unapproved_replacement_bytes() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let row = fixture("R08")?;
        let mut engine = engine(dir.path(), &row)?;
        let path = engine
            .skill_paths
            .get("sql-migrate")
            .ok_or("Missing skill fixture")?
            .clone();
        let original = fs::read_to_string(&path)?;
        let replacement = "---\nname: sql-migrate\ndescription: Review schema changes.\n---\n";
        let event = json!({
            "skill_id":"sql-migrate",
            "payload":{
                "approved":false, "after_bytes":replacement, "after_sha256":hash(replacement),
                "backup_bytes":original, "backup_sha256":hash(&original),
            },
        });

        // Act
        let code = error_code(engine.admin_event(&event, "operator_repair"));
        let contents = fs::read_to_string(path)?;

        // Assert
        assert_eq!(code, "INVALID_ARGS");
        assert_eq!(contents, original);
        Ok(())
    }
}
