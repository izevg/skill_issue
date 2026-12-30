use std::{fs, path::Path, sync::Arc};

use crate::{CompositionEnv, HttpReply, LoopbackServer, TestResult, full_terminal, stage_commit};
use skill_issue_adapters::{clock::SystemClock, library_fs::ContainedLibraryFs};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{ClockPort, RootKind, ScopedSkillRoot, StateStorePort},
    pull::{SearchRequest, search_skills},
};

fn document(root: &Path, id: &str, desc: &str, tags: &str, body: &str) -> TestResult {
    let dir = root.join(id);
    fs::create_dir_all(&dir)?;
    let text = format!(
        "---\nname: Doc\ndescription: '{desc}'\nkeywords: []\ntags: [{tags}]\n---\n{body}\n"
    );
    fs::write(dir.join("SKILL.md"), text)?;
    Ok(())
}

fn populate(env: &CompositionEnv) -> TestResult {
    let root = Path::new(&env.root.root_path);
    let local = env.dir.path().join("local");
    document(root, "shared", "Global", "", "ore ore ore ore")?;
    document(root, "peer", "Guide", "", "ore text")?;
    document(root, "muted", "Guide", "", "ore ore")?;
    document(root, "manual", "Guide", "workflow", "ore")?;
    document(root, "read", "Guide", "", "ore ore")?;
    document(&local, "shared", "", "", "ore text plain")?;
    let project = ScopedSkillRoot {
        scope_root_id: "project:main".into(),
        scope_kind: RootKind::Project,
        priority: 100,
        project_key: Some("/project".into()),
        root_path: local.to_str().ok_or("invalid path")?.into(),
        portable_namespace: None,
    };
    let roots = [env.root.clone(), project];
    let library = ContainedLibraryFs::new(roots.clone(), env.dir.path().join("backups"))?;
    index_library(
        &IndexDeps {
            store: &env.store,
            fs: &library,
        },
        &roots,
    )?;
    super::toggle(env, "muted", false)?;
    let read = env
        .store
        .load_skill_record("/project", "read")?
        .ok_or("missing read skill")?;
    let at = i64::try_from(env.clock.now_ms())?;
    env.store.stage_load_request(&stage_commit(
        &env.session,
        &env.root,
        &read,
        7,
        at,
        at + 5000,
    ))?;
    env.store
        .apply_load_terminal_report(&full_terminal(&env.session, &read, 7, at, at))?;
    Ok(())
}

fn check_bound_pull(offline: bool, reason: &str, posts: usize) -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| HttpReply::status(502, "gateway")))?;
    let env = CompositionEnv::build(SystemClock.now_ms(), &[], server.endpoint.clone())?;
    populate(&env)?;
    let req = SearchRequest {
        query: "ore".into(),
        limit: 10,
        include_delivered: false,
        offline,
        session: Some(env.session.clone()),
        project_root: "/project".into(),
        operation_id: "bound-search".into(),
        turn_seq: None,
    };

    // Act
    let response = search_skills(&env.push_deps(), &req)?;
    let actual = server.finish()?;
    let hits: Vec<_> = response
        .results
        .iter()
        .map(|hit| {
            (
                hit.scope_root_id.as_str(),
                hit.skill_id.as_str(),
                hit.score_bps,
            )
        })
        .collect();

    // Assert
    // Five winners, each length four, all contain the one exact body term.
    // ln(12/11) rounds to 870 bps. The project hit adds 5000 bps.
    assert!(response.bound);
    assert_eq!(response.ranker, "fts5");
    assert_eq!(response.degraded_reason, Some(reason));
    assert_eq!(actual, posts);
    assert_eq!(
        hits,
        [("project:main", "shared", 5870), ("global", "peer", 870)]
    );
    Ok(())
}

#[test]
fn bound_offline_pull_scores_blank_override_and_excludes_ineligible_hits() -> TestResult {
    check_bound_pull(true, "scorer_disabled", 0)
}

#[test]
fn bound_transport_fallback_scores_blank_override_and_excludes_ineligible_hits() -> TestResult {
    check_bound_pull(false, "transport", 1)
}
