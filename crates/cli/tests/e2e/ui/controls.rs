use std::{fs, thread, time::Duration};

use serde_json::{Value, json};
use skill_issue_adapters::{
    clock::SystemClock,
    sqlite_store::{
        ControlAction, ControlRequest, OperationKind, SqliteStore, session_primary_key,
    },
};
use skill_issue_application::ports::{
    ClockPort, LifecycleTransition, LoadStageCommit, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{
    DeliveryChannel, HarnessNamespace, PendingSlot, ScopeKey, SessionRef,
};

use crate::support::{json_response, loopback_probe};

use super::{Dashboard, Http, Sandbox, TestResult, launch::available_port};

const REPAIR_PATH: &str = ".agents/custom-dir/SKILL.md";
const ORIGINAL: &str =
    "---\nid: public-id\ndescription: Test dashboard repair.\n---\n\n# Repair fixture\n";

pub(super) fn tracked_session(sandbox: &Sandbox) -> TestResult<(SqliteStore, SessionRef)> {
    let project = dunce::canonicalize(sandbox.project())?
        .to_string_lossy()
        .into_owned();
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(&project, &project),
        "dashboard-session",
    )?;
    let now = i64::try_from(SystemClock.now_ms())?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "dashboard-start".into(),
        event_ts_ms: now,
    }))?;
    let record = store
        .load_skill_record(&project, "pdf-extract")?
        .ok_or("Indexed skill missing")?;
    let root = store
        .load_skill_root("global")?
        .ok_or("Indexed root missing")?;
    store.stage_load_request(&LoadStageCommit {
        session: session.clone(),
        key: record.key.clone(),
        root,
        rel_path: record.rel_path,
        resources: record.resources,
        event_ts_ms: now,
        slot: PendingSlot {
            invocation_id: 1,
            channel: DeliveryChannel::Mcp,
            version_hash: record.key.version_hash,
            generation: session.generation,
            expected_bytes: record.bytes,
            expected_digest: record.digest,
            deadline_ms: now + 60_000,
            whole_file: true,
            tool_id: None,
        },
    })?;
    Ok((store, session))
}

#[test]
fn session_controls_update_both_projections_and_fence_stale_requests() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    let (_, session) = tracked_session(&sandbox)?;
    let pk = session_primary_key(&session.key);
    let dashboard = Dashboard::start(&sandbox)?;
    let base = format!("/api/v1/sessions/{pk}");
    let target = format!("{base}/skills/global/pdf-extract");
    let invalidate = format!("{base}/invalidate");

    // Act
    let pin = dashboard.post(
        &format!("{target}/pin"),
        1,
        json!({"pinned":true,"expected_generation":1}),
    )?;
    let mute = dashboard.post(
        &format!("{target}/mute"),
        2,
        json!({"muted":true,"expected_generation":1}),
    )?;
    let detail = dashboard.get(&base)?.json()?;
    let snapshot = dashboard
        .get(&format!("/api/v1/snapshot?session_pk={pk}"))?
        .json()?;
    let invalidated = dashboard.post(
        &invalidate,
        3,
        json!({"reason":"manual","expected_generation":1}),
    )?;
    let stale = dashboard.post(
        &invalidate,
        4,
        json!({"reason":"manual","expected_generation":1}),
    )?;
    let fresh = dashboard.get(&base)?.json()?;

    // Assert
    assert_eq!(
        [pin.status, mute.status, invalidated.status, stale.status],
        [200, 200, 200, 409]
    );
    assert_eq!(stale.json()?["error"]["code"], "GENERATION_MISMATCH");
    assert_eq!(detail["skills"][0]["skill_id"], "pdf-extract");
    assert_eq!(detail["skills"][0]["delivery_state"], "load_requested");
    assert_eq!(detail["skills"][0]["pinned"], true);
    assert_eq!(detail["skills"][0]["muted"], true);
    assert_eq!(detail["skills"][0]["recommended_count"], 0);
    assert_eq!(detail["skills"], snapshot["sessions"][0]["skills"]);
    assert_eq!(fresh["context_generation"], 2);
    assert_eq!(fresh["skills"][0]["delivery_state"], "stale");
    Ok(())
}

#[test]
fn skill_preview_is_read_only_for_an_existing_delivery_state_and_feed() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    let (db, _) = tracked_session(&sandbox)?;
    let dashboard = Dashboard::start(&sandbox)?;
    let before = db.read_ui_snapshot()?;

    // Act
    let preview = dashboard.get("/api/v1/skills/global/pdf-extract/preview")?;
    let after = db.read_ui_snapshot()?;
    let document = preview.json()?;

    // Assert
    assert_eq!(preview.status, 200);
    assert_eq!(document["read_only"], true);
    assert!(
        document["content"]
            .as_str()
            .is_some_and(|value| value.contains("Extract PDF tables"))
    );
    assert_eq!(after, before);
    Ok(())
}

#[test]
fn issue_only_catalog_lists_invalid_and_blank_description_documents() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(
        ".agents/skills/missing-fm/SKILL.md",
        "# Missing frontmatter\n",
    )?;
    sandbox.write(
        ".agents/skills/no-description/SKILL.md",
        "---\nname: no-description\ndescription: ''\n---\n",
    )?;
    sandbox.run(&["index", "refresh"])?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let report = dashboard.get("/api/v1/skills?issues_only=true")?.json()?;
    let entries = report["skills"].as_array().ok_or("Expected catalog rows")?;
    let missing = entries
        .iter()
        .find(|row| row["skill_id"] == "missing-fm")
        .ok_or("Invalid document omitted")?;
    let blank = entries
        .iter()
        .find(|row| row["skill_id"] == "no-description")
        .ok_or("Blank description omitted")?;
    let query = dashboard
        .get("/api/v1/skills?issues_only=true&q=missing-fm")?
        .json()?;

    // Assert
    assert_eq!(entries.len(), 2);
    assert_eq!(missing["scope_root_id"], "global");
    assert_eq!(
        missing["validation_issues"][0]["code"],
        "INVALID_FRONTMATTER"
    );
    assert_eq!(blank["description"], "");
    assert_eq!(blank["available"], false);
    assert!(
        blank["validation_issues"]
            .as_array()
            .is_some_and(|issues| !issues.is_empty())
    );
    assert_eq!(query["skills"].as_array().map(Vec::len), Some(1));
    Ok(())
}

fn repair_plan(dashboard: &Dashboard) -> TestResult<Value> {
    dashboard
        .post_json(
            "/api/v1/library/repair/plan",
            1,
            json!({"scope_root_id":"global","skill_id":"public-id"}),
            " Application/JSON \t; charset=utf-8",
        )?
        .json()
}

fn repair_body(plan: &Value, confirmed: bool) -> Value {
    json!({
        "scope_root_id":"global","skill_id":"public-id",
        "plan_id":plan["plan_id"],"expect_sha256":plan["pre_image_sha256"],
        "confirm_maintenance":confirmed,
    })
}

fn completed(dashboard: &Dashboard, accepted: &Http) -> TestResult<Value> {
    let body = accepted.json()?;
    let id = body["operation_id"]
        .as_str()
        .ok_or("Expected a queued operation ID")?;
    let path = format!("/api/v1/operations/{id}");
    (0..80)
        .map(|_| {
            thread::sleep(Duration::from_millis(20));
            dashboard.get(&path).and_then(|http| http.json())
        })
        .find(|result| {
            result.as_ref().map_or(true, |body| {
                ["succeeded", "failed", "needs_confirmation"]
                    .iter()
                    .any(|status| body["status"] == *status)
            })
        })
        .ok_or("Operation did not reach a terminal state")?
}

#[test]
fn unconfirmed_ui_repair_returns_plan_details_and_does_not_write() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(REPAIR_PATH, ORIGINAL)?;
    let dashboard = Dashboard::start(&sandbox)?;
    let plan = repair_plan(&dashboard)?;

    // Act
    let denied = dashboard.post("/api/v1/library/repair/apply", 2, repair_body(&plan, false))?;
    let error = denied.json()?;
    let diagnostic = &error["error"]["details"];
    let bytes = fs::read_to_string(path)?;

    // Assert
    assert_eq!(plan["status"], "planned");
    assert_eq!(denied.status, 422);
    assert_eq!(error["error"]["code"], "GUARDED_WRITE_REQUIRED");
    assert!(
        ["plan_id", "pre_image_sha256", "post_image_sha256"]
            .iter()
            .all(|name| { diagnostic[*name].is_string() && diagnostic[*name] == plan[*name] })
    );
    assert_eq!(bytes, ORIGINAL);
    assert!(!sandbox.path().join("data/backups/repair").exists());
    Ok(())
}

#[test]
fn confirmed_ui_repair_and_rollback_publish_durable_job_results() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(REPAIR_PATH, ORIGINAL)?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let mut plan = repair_plan(&dashboard)?;
    let cli = sandbox.run(&[
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "public-id",
        "--plan",
        "--json",
    ])?;
    let cli_report = json_response(&cli)?;
    plan.as_object_mut()
        .ok_or("Repair plan object")?
        .remove("generated_at_ms");
    let canonical = dunce::canonicalize(&path)?;
    let apply = dashboard.post("/api/v1/library/repair/apply", 2, repair_body(&plan, true))?;
    let applied = completed(&dashboard, &apply)?;
    let repaired = fs::read_to_string(&path)?;
    let rollback = dashboard.post("/api/v1/library/repair/rollback", 3, json!({
        "scope_root_id":"global","skill_id":"public-id","backup_id":applied["result"]["backup_id"],
        "confirm_maintenance":true,
    }))?;
    let restored = completed(&dashboard, &rollback)?;
    let live = fs::read_to_string(path)?;

    // Assert
    assert_eq!(cli.status.code(), Some(0));
    assert_eq!(plan, cli_report);
    assert_eq!(
        plan["target"],
        json!({
            "scope_root_id":"global","skill_id":"public-id","rel_path":"custom-dir/SKILL.md",
            "canonical_path":canonical,
        })
    );
    let diff = plan["frontmatter_diff"]
        .as_str()
        .ok_or("Frontmatter diff")?;
    assert!(diff.contains("+name:"));
    assert!(!diff.contains("# Repair fixture"));
    assert_eq!([apply.status, rollback.status], [202, 202]);
    assert_eq!(applied["status"], "succeeded");
    assert_eq!(applied["result"]["status"], "applied");
    assert_eq!(plan["proposed_content"], repaired);
    assert_eq!(restored["status"], "succeeded");
    assert_eq!(restored["result"]["status"], "rolled_back");
    assert_eq!(live, ORIGINAL);
    Ok(())
}

#[test]
fn live_doctor_control_probes_loopback_and_records_the_operation_result() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let (url, server) = loopback_probe()?;
    let mut command = sandbox.command();
    command.arg("ui").env("SYSTEMONE_MODEL_URL", url);
    let dashboard = Dashboard::from_command(command)?;

    // Act
    let accepted = dashboard.post("/api/v1/doctor/run", 1, json!({"probe_scorer":true}))?;
    let result = completed(&dashboard, &accepted)?;
    let request = server
        .join()
        .map_err(|_| "Doctor fixture server failed")??;

    // Assert
    assert_eq!(accepted.status, 202);
    assert_eq!(request, "POST /v1/systemone HTTP/1.1\r\n");
    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["result"]["posts_sent"], 1);
    assert_eq!(result["result"]["probe"]["status"], "ok");
    Ok(())
}

#[test]
fn dashboard_launch_recovers_interrupted_jobs_to_needs_confirmation() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let queued = store.apply_ui_control(&ControlRequest {
        principal: "local-operator",
        key: "interrupted-fixture",
        action: ControlAction::Queue {
            operation_id: "interrupted-op".into(),
            job: OperationKind::Reindex { full: false },
        },
    })?;
    let claimed = store
        .claim_ui_operation("local-operator")?
        .ok_or("Missing claimed operation")?;

    // Act
    let mut command = sandbox.command();
    command.args(["ui", "--port", &available_port()?, "--json-ready"]);
    let dashboard = Dashboard::ready(command)?;
    let operation = dashboard.get("/api/v1/operations/interrupted-op")?;
    let body = operation.json()?;

    // Assert
    assert_eq!(queued.status, 202);
    assert_eq!(claimed.id, "interrupted-op");
    assert_eq!(operation.status, 200);
    assert_eq!(body["status"], "needs_confirmation");
    assert_eq!(body["result"]["error"]["code"], "OPERATION_INTERRUPTED");
    Ok(())
}
