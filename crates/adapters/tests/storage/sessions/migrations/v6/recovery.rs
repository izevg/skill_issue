use std::fs;

use skill_issue_adapters::{
    config::CentralAliasOverlayStore, library_fs::ContainedLibraryFs, sqlite_store::SqliteStore,
};
use skill_issue_application::{
    ApplicationError,
    library::{
        AliasApplyOutcome, AliasesDeps, apply_alias_upsert, plan_alias_upsert,
        rollback_alias_overlay,
    },
    ports::{
        AliasOverlayStorePort, ClockPort, OverlayBackupRequest, OverlayReplaceRequest,
        OverlayRollbackResult, ScopedSkillRoot, StoredOverlaySnapshot,
    },
};
use skill_issue_domain::{governance::AliasOverlayFile, safety::PatchOutcome};

use super::{
    TestResult, database,
    overlay::{confirm_guard, overlay_store_at, setup_single_skill, tool_input},
};

pub(super) fn prepare<'a>(
    overlay: &'a CentralAliasOverlayStore,
    fs: &'a ContainedLibraryFs,
    store: &'a SqliteStore,
    clock: &'a dyn ClockPort,
    roots: &[ScopedSkillRoot],
) -> TestResult<(AliasesDeps<'a>, AliasApplyOutcome, Vec<u8>)> {
    let deps = AliasesDeps {
        overlay,
        fs,
        store,
        clock,
        overlay_enabled: true,
    };
    let input = tool_input("survivesrollback");
    let plan = plan_alias_upsert(&deps, roots, &input)?;
    let applied = apply_alias_upsert(&deps, roots, &input, &confirm_guard(&plan))?;
    let original = fs::read(overlay.overlay_path())?;
    rusqlite::Connection::open(store.path())?.execute_batch(
        "CREATE TRIGGER abort_refresh BEFORE DELETE ON skill_roots BEGIN SELECT RAISE(ABORT, 'injected abort'); END;"
    )?;
    Ok((deps, applied, original))
}

// Opening an append handle leaves an existing file untouched, but recreates a removed file.
// This injects a competing edit after the restored image has been read for indexing.
struct AppendOnRead<'a>(&'a CentralAliasOverlayStore);

impl AliasOverlayStorePort for AppendOnRead<'_> {
    fn overlay_path(&self) -> &str {
        self.0.overlay_path()
    }
    fn read_overlay(&self) -> Result<StoredOverlaySnapshot, ApplicationError> {
        let image = self.0.read_overlay()?;
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.overlay_path())
            .map_err(|error| ApplicationError::IoError(error.to_string()))?;
        Ok(image)
    }
    fn parse_untrusted_overlay(&self, raw: &str) -> Result<AliasOverlayFile, ApplicationError> {
        self.0.parse_untrusted_overlay(raw)
    }
    fn render_overlay(&self, file: &AliasOverlayFile) -> Result<String, ApplicationError> {
        self.0.render_overlay(file)
    }
    fn sha256_hex(&self, bytes: &[u8]) -> String {
        self.0.sha256_hex(bytes)
    }
    fn create_backup(&self, req: &OverlayBackupRequest) -> Result<String, ApplicationError> {
        self.0.create_backup(req)
    }
    fn apply_replacement(
        &self,
        req: &OverlayReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError> {
        self.0.apply_replacement(req)
    }
    fn rollback(
        &self,
        id: Option<&str>,
        confirm: bool,
    ) -> Result<Option<OverlayRollbackResult>, ApplicationError> {
        self.0.rollback(id, confirm)
    }
}

#[test]
fn intervening_empty_file_survives_failed_rollback_with_recovery_details() -> TestResult {
    let (dir, store, clock) = database()?;
    let (root, fs_port, _) = setup_single_skill(&dir, &store)?;
    let path = dir.path().join("config/aliases.toml");
    let overlay = overlay_store_at(&dir, &path)?;
    let roots = std::slice::from_ref(&root);
    let (deps, applied, original) = prepare(&overlay, &fs_port, &store, clock.as_ref(), roots)?;
    let writer = AliasesDeps {
        overlay: &AppendOnRead(&overlay),
        ..deps
    };

    let failure = rollback_alias_overlay(&writer, roots, Some(&applied.backup_id), true)
        .err()
        .ok_or("expected rollback compensation refusal")?;
    let envelope = skill_issue_harness::mcp::error_envelope(&failure);
    let details = &envelope["error"]["details"];
    let id = details["recovery_backup_id"]
        .as_str()
        .ok_or("missing recovery ID")?;
    let recovery = fs::read(dir.path().join(format!("backups/aliases/{id}.bak")))?;
    let edited = fs::read(path)?;
    let preview = overlay.rollback(Some(id), false);

    assert_eq!(envelope["error"]["code"], "OVERLAY_RECOVERY_REQUIRED");
    assert_eq!(details["refresh_error"], "STORE_BUSY");
    assert_eq!(details["rollback_error"], "PRE_IMAGE_MISMATCH");
    assert_eq!(recovery, original);
    assert_eq!(edited, b"");
    assert!(matches!(
        preview,
        Err(ApplicationError::PreImageMismatch(_))
    ));
    Ok(())
}
