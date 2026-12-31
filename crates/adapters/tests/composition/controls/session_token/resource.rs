use std::fs;

use serde_json::{Value, json};
use skill_issue_adapters::{clock::SystemClock, library_fs::ContainedLibraryFs};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        ClockPort, LifecycleTransition, RootKind, ScopedSkillRoot, SessionEventMeta, StateStorePort,
    },
};
use skill_issue_domain::session::{HarnessNamespace, SessionRef};

use crate::{CompositionEnv, TestResult};

fn write_resource_skill(
    root: &std::path::Path,
    id: &str,
    body: &str,
    reference_md: &str,
) -> TestResult {
    let dir = root.join(id);
    fs::create_dir_all(dir.join("references"))?;
    let skill = format!(
        "---\nname: {id}\ndescription: Extract PDF tables.\nkeywords: [{id}, pdf]\n---\n{body}\n"
    );
    fs::write(dir.join("SKILL.md"), skill)?;
    fs::write(dir.join("references/format.md"), reference_md)?;
    Ok(())
}

fn index_project_resource_skill(
    env: &mut CompositionEnv,
    skill_id: &str,
    body: &str,
    reference_md: &str,
) -> TestResult {
    let project_dir = env.dir.path().join("project-skills");
    write_resource_skill(&project_dir, skill_id, body, reference_md)?;
    let project_root = ScopedSkillRoot {
        scope_root_id: "project:main".into(),
        scope_kind: RootKind::Project,
        priority: 100,
        project_key: Some("/project".into()),
        root_path: project_dir.to_str().ok_or("non-utf8 path")?.into(),
        portable_namespace: None,
    };
    let roots = [env.root.clone(), project_root];
    env.fs = ContainedLibraryFs::new(roots.clone(), env.dir.path().join("backups"))?;
    index_library(
        &IndexDeps {
            store: &env.store,
            fs: &env.fs,
        },
        &roots,
    )?;
    Ok(())
}

fn build_shadowed_env(t0: u64) -> TestResult<(crate::LoopbackServer, CompositionEnv)> {
    let (server, mut env) = CompositionEnv::build_idle(t0, &[("pdf-extract", "Global PDF guide")])?;
    let dir = std::path::Path::new(&env.root.root_path).join("pdf-extract");
    fs::create_dir_all(dir.join("references"))?;
    fs::write(
        dir.join("references/format.md"),
        "# Format\nglobal delimiter\n",
    )?;
    index_project_resource_skill(
        &mut env,
        "pdf-extract",
        "Project PDF body.",
        "# Format\nproject delimiter\n",
    )?;
    Ok((server, env))
}

#[test]
fn project_only_resource_continuation_and_reference_honor_token_without_delivery_mutation()
-> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, mut env) = CompositionEnv::build_idle(t0, &[("global-only", "Global guide")])?;
    let long_ref = format!("# Format\n{}project delimiter tail\n", "a".repeat(1200));
    index_project_resource_skill(&mut env, "proj-pdf", "Project PDF body.", &long_ref)?;
    let token = env
        .store
        .ensure_session_delivery_token(&env.session, t0)?
        .ok_or("missing session token")?;

    // Act
    let miss = env.mcp_call(
        "read_skill_resource",
        json!({"skill_id": "proj-pdf", "path": "references/format.md"}),
        false,
    )?;
    let head = env.mcp_call(
        "read_skill_resource",
        json!({"skill_id": "proj-pdf", "path": "references/format.md", "max_bytes": 1024, "session_token": token}),
        false,
    )?;
    let hb = &head["result"]["structuredContent"];
    let tail = env.mcp_call(
        "read_skill_resource",
        json!({
            "skill_id": "proj-pdf", "path": "references/format.md",
            "offset_bytes": hb["next_offset"].as_u64().ok_or("next_offset")?,
            "max_bytes": 1024,
            "expected_fingerprint": hb["resource_fingerprint"].as_str().ok_or("fp")?,
            "session_token": token
        }),
        false,
    )?;
    let reference = env.mcp_call(
        "load_skill_reference",
        json!({"skill_key": "proj-pdf", "section": "Format", "session_token": token}),
        false,
    )?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 10)?
        .ok_or("missing snapshot")?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    assert_eq!(
        miss["result"]["structuredContent"]["error"]["code"],
        "SKILL_NOT_FOUND"
    );
    assert_eq!(hb["session_binding"], "bound");
    assert_eq!(hb["context_generation"], 1);
    let tb = &tail["result"]["structuredContent"];
    assert_eq!(tb["session_binding"], "bound");
    assert_eq!(tb["next_offset"], Value::Null);
    let combined = format!(
        "{}{}",
        hb["content"].as_str().ok_or("head")?,
        tb["content"].as_str().ok_or("tail")?
    );
    assert_eq!(combined, long_ref);
    let rb = &reference["result"]["structuredContent"];
    assert_eq!(rb["session_binding"], "bound");
    assert_eq!(rb["context_generation"], 1);
    assert_eq!(rb["references_md"], long_ref);
    assert!(snap.bindings.is_empty());
    Ok(())
}

#[test]
fn shadowed_resource_and_reference_reads_select_project_winner_with_token_and_global_without()
-> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, env) = build_shadowed_env(t0)?;
    let token = env
        .store
        .ensure_session_delivery_token(&env.session, t0)?
        .ok_or("missing session token")?;

    // Act
    let proj_res = env.mcp_call(
        "read_skill_resource",
        json!({"skill_id": "pdf-extract", "path": "references/format.md", "session_token": token}),
        false,
    )?;
    let proj_ref = env.mcp_call(
        "load_skill_reference",
        json!({"skill_key": "pdf-extract", "section": "Format", "session_token": token}),
        false,
    )?;
    let global_res = env.mcp_call(
        "read_skill_resource",
        json!({"skill_id": "pdf-extract", "path": "references/format.md"}),
        false,
    )?;
    let global_ref = env.mcp_call(
        "load_skill_reference",
        json!({"skill_key": "pdf-extract", "section": "Format"}),
        false,
    )?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 10)?
        .ok_or("missing snapshot")?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    assert_eq!(
        proj_res["result"]["structuredContent"]["content"],
        "# Format\nproject delimiter\n"
    );
    assert_eq!(
        proj_res["result"]["structuredContent"]["session_binding"],
        "bound"
    );
    assert_eq!(
        proj_ref["result"]["structuredContent"]["references_md"],
        "# Format\nproject delimiter\n"
    );
    assert_eq!(
        proj_ref["result"]["structuredContent"]["session_binding"],
        "bound"
    );
    assert_eq!(
        global_res["result"]["structuredContent"]["content"],
        "# Format\nglobal delimiter\n"
    );
    assert_eq!(
        global_res["result"]["structuredContent"]["session_binding"],
        "unbound"
    );
    assert_eq!(
        global_ref["result"]["structuredContent"]["references_md"],
        "# Format\nglobal delimiter\n"
    );
    assert_eq!(
        global_ref["result"]["structuredContent"].get("session_binding"),
        None
    );
    assert!(snap.bindings.is_empty());
    Ok(())
}

#[test]
fn stale_token_fails_open_to_global_for_resource_and_reference_reads() -> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, env) = build_shadowed_env(t0)?;
    let stale_token = env
        .store
        .ensure_session_delivery_token(&env.session, t0)?
        .ok_or("missing gen1 token")?;
    env.store.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: env.session.clone(),
            source_id: "compact-res".into(),
            event_ts_ms: i64::try_from(t0 + 10)?,
        },
        expected_gen: 1,
    })?;

    // Act
    let stale_res = env.mcp_call(
        "read_skill_resource",
        json!({"skill_id": "pdf-extract", "path": "references/format.md", "session_token": stale_token}),
        false,
    )?;
    let stale_ref = env.mcp_call(
        "load_skill_reference",
        json!({"skill_key": "pdf-extract", "section": "Format", "session_token": stale_token}),
        false,
    )?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    let res_body = &stale_res["result"]["structuredContent"];
    let ref_body = &stale_ref["result"]["structuredContent"];
    assert_eq!(res_body["content"], "# Format\nglobal delimiter\n");
    assert_eq!(res_body["session_binding"], "unbound");
    assert_eq!(res_body["session_token_stale"], true);
    assert_eq!(ref_body["references_md"], "# Format\nglobal delimiter\n");
    assert_eq!(ref_body["session_binding"], "unbound");
    assert_eq!(ref_body["session_token_stale"], true);
    Ok(())
}

#[test]
fn resource_and_reference_reject_cross_session_binding_conflicts() -> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, env) = build_shadowed_env(t0)?;
    let other = SessionRef::try_root(
        HarnessNamespace::Codex,
        env.session.scope.clone(),
        "other-resource-session",
    )?;
    env.store
        .apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
            session: other.clone(),
            source_id: "start-other-res".into(),
            event_ts_ms: i64::try_from(t0 + 20)?,
        }))?;
    let other_token = env
        .store
        .ensure_session_delivery_token(&other, t0 + 20)?
        .ok_or("missing other token")?;

    // Act
    let conflict_res = env.mcp_call(
        "read_skill_resource",
        json!({"skill_id": "pdf-extract", "path": "references/format.md", "session_token": other_token}),
        true,
    )?;
    let conflict_ref = env.mcp_call(
        "load_skill_reference",
        json!({"skill_key": "pdf-extract", "section": "Format", "session_token": other_token}),
        true,
    )?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    assert_eq!(
        conflict_res["result"]["structuredContent"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    assert_eq!(
        conflict_ref["result"]["structuredContent"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    Ok(())
}
