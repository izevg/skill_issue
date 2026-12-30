//! Preflight and automatic rollback compensation for guarded author `SKILL.md` repair.

use serde_json::{Value, json};
use skill_issue_application::ports::{AliasOverlayStorePort, SkillFileTarget, StateStorePort};

use crate::{output::Failure, runtime::Runtime};

pub(crate) fn preflight_repair_refresh(runtime: &Runtime) -> Result<(), Failure> {
    runtime.store.health_check()?;
    if let Some(overlay_store) = runtime.enabled_overlay()? {
        overlay_store.read_overlay()?;
    }
    Ok(())
}

pub(crate) fn compensate_failed_refresh(
    runtime: &Runtime,
    target: &SkillFileTarget,
    backup_id: &str,
    refresh_err: Failure,
) -> Result<Value, Failure> {
    let reason = refresh_err.envelope["error"]["message"]
        .as_str()
        .unwrap_or("index refresh failed")
        .to_owned();
    match runtime.fs.rollback_repair(target, Some(backup_id), true) {
        Ok(Some(restored)) if restored.applied => {
            let mut err = refresh_err;
            err.envelope["error"]["details"]["rolled_back"] = json!(true);
            err.envelope["error"]["details"]["backup_id"] = json!(backup_id);
            Err(err)
        }
        Ok(_) => {
            let mut err = Failure::unavailable(&format!(
                "Index refresh failed ({reason}) and automatic rollback did not match backup {backup_id}"
            ));
            err.envelope["error"]["details"] = json!({
                "rolled_back": false,
                "recovery_backup_id": backup_id,
                "refresh_error": refresh_err.envelope["error"],
            });
            Err(err)
        }
        Err(rb_err) => {
            let mut err = Failure::unavailable(&format!(
                "Index refresh failed ({reason}) and automatic rollback failed ({rb_err}); recover with backup {backup_id}"
            ));
            err.envelope["error"]["details"] = json!({
                "rolled_back": false,
                "recovery_backup_id": backup_id,
                "refresh_error": refresh_err.envelope["error"],
                "rollback_error": rb_err.to_string(),
            });
            Err(err)
        }
    }
}
