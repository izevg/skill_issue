use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::{
    ApplicationError,
    ports::{RootKind, ScopedSkillRoot, StateStorePort},
};
use skill_issue_domain::safety::SkillIssueCode;

use super::{
    super::{TestResult, database, index},
    retrieval_root, write_custom_skill, write_named_skill,
};

struct ShadowFixture {
    _dir: tempfile::TempDir,
    store: SqliteStore,
    roots: Vec<ScopedSkillRoot>,
    rev: u64,
}

impl ShadowFixture {
    fn new() -> TestResult<Self> {
        let (dir, store, _clock) = database()?;
        let global_dir = dir.path().join("global-root");
        let project_dir = dir.path().join("project-root");
        write_named_skill(&global_dir, "shared", "Global shared", "globalneedle")?;
        write_named_skill(&project_dir, "shared", "", "localneedle")?;
        write_named_skill(
            &global_dir,
            "other",
            "Unrelated skill",
            "quartzite reference",
        )?;
        let global = retrieval_root(&global_dir, RootKind::Global, "global", 10, None)?;
        let project = retrieval_root(
            &project_dir,
            RootKind::Project,
            "project:main",
            100,
            Some("/project"),
        )?;
        let roots = vec![global, project];
        index(&store, dir.path(), &roots)?;
        let rev = store.health_check()?.catalog_revision;
        Ok(Self {
            _dir: dir,
            store,
            roots,
            rev,
        })
    }

    fn republish(&self) -> TestResult {
        index(&self.store, self._dir.path(), &self.roots)?;
        Ok(())
    }
}

#[test]
fn blank_project_override_shadows_global_skill_in_online_retrieval() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;

    // Act
    let global_online =
        fx.store
            .query_lexical_candidates_at_revision("/project", "globalneedle", fx.rev)?;
    let local_online =
        fx.store
            .query_lexical_candidates_at_revision("/project", "localneedle", fx.rev)?;
    let eligible = fx
        .store
        .list_eligible_skills_at_revision("/project", fx.rev)?;

    // Assert
    assert!(global_online.is_empty());
    assert!(local_online.is_empty());
    assert_eq!(
        eligible
            .iter()
            .map(|r| (r.key.scope_root_id.as_str(), r.key.skill_id.as_str()))
            .collect::<Vec<_>>(),
        [("global", "other")]
    );
    Ok(())
}

#[test]
fn blank_project_override_is_searchable_in_lexical_pull_without_leaking_global() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;

    // Act
    let global_pull =
        fx.store
            .query_pull_lexical_candidates_at_revision("/project", "globalneedle", fx.rev)?;
    let local_pull =
        fx.store
            .query_pull_lexical_candidates_at_revision("/project", "localneedle", fx.rev)?;
    let pull_list = fx.store.list_pull_skills_at_revision("/project", fx.rev)?;

    // Assert
    assert!(global_pull.is_empty());
    assert_eq!(local_pull.len(), 1);
    assert_eq!(local_pull[0].record.key.scope_root_id, "project:main");
    assert_eq!(local_pull[0].record.key.skill_id, "shared");
    assert!(!local_pull[0].record.recommendable);
    assert_eq!(
        pull_list
            .iter()
            .map(|r| (r.key.scope_root_id.as_str(), r.key.skill_id.as_str()))
            .collect::<Vec<_>>(),
        [("global", "other"), ("project:main", "shared")]
    );
    Ok(())
}

#[test]
fn online_and_pull_assign_identical_bm25_to_unrelated_visible_records_at_one_revision() -> TestResult
{
    // Arrange
    let fx = ShadowFixture::new()?;

    // Act
    let online = fx
        .store
        .query_lexical_candidates_at_revision("/project", "quartzite", fx.rev)?;
    let pull =
        fx.store
            .query_pull_lexical_candidates_at_revision("/project", "quartzite", fx.rev)?;

    // Assert
    assert_eq!(online.len(), 1);
    assert_eq!(pull.len(), 1);
    assert_eq!(online[0].record.key, pull[0].record.key);
    assert!((online[0].evidence.bm25 - pull[0].evidence.bm25).abs() < 1e-12);
    Ok(())
}

#[test]
fn load_skill_record_and_active_catalog_resolve_the_blank_project_winner() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;

    // Act
    let loaded = fx
        .store
        .load_skill_record("/project", "shared")?
        .ok_or("Missing winning project shared skill")?;
    let registry = fx.store.load_registry()?;
    let active_winner = registry.catalog.active_winner("/project", "shared");

    // Assert
    assert_eq!(loaded.key.scope_root_id, "project:main");
    assert!(loaded.available);
    assert!(!loaded.recommendable);
    assert_eq!(
        active_winner.map(|entry| entry.key.scope_root_id.as_str()),
        Some("project:main")
    );
    Ok(())
}

#[test]
fn blank_description_skill_persists_missing_description_warning() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;

    // Act
    let issues = fx.store.list_skill_issues(Some("project:main"))?;

    // Assert
    assert!(issues.iter().any(|issue| {
        issue.skill_id.as_deref() == Some("shared")
            && issue.code == SkillIssueCode::MissingDescription
    }));
    Ok(())
}

#[test]
fn stale_revision_fence_rejects_online_lexical_query() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;
    fx.republish()?;

    // Act
    let result = fx
        .store
        .query_lexical_candidates_at_revision("/project", "quartzite", fx.rev);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

#[test]
fn stale_revision_fence_rejects_pull_skill_listing() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;
    fx.republish()?;

    // Act
    let result = fx.store.list_pull_skills_at_revision("/project", fx.rev);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

#[test]
fn stale_revision_fence_rejects_pull_lexical_query() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;
    fx.republish()?;

    // Act
    let result =
        fx.store
            .query_pull_lexical_candidates_at_revision("/project", "quartzite", fx.rev);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

pub(super) fn tied_catalog() -> TestResult<(tempfile::TempDir, SqliteStore)> {
    let (dir, store, _) = database()?;
    let global_dir = dir.path().join("global-tie");
    let extra_dir = dir.path().join("extra-tie");
    write_custom_skill(&global_dir, "a-skill", "Tie", "Guide", "", "quartzite")?;
    write_custom_skill(&extra_dir, "z-skill", "Tie", "Guide", "", "quartzite")?;
    let global = retrieval_root(&global_dir, RootKind::Global, "global", 10, None)?;
    let extra = retrieval_root(&extra_dir, RootKind::Extra, "extra:b", 50, None)?;
    index(&store, dir.path(), &[global, extra])?;
    Ok((dir, store))
}

#[test]
fn direct_bm25_ties_order_scope_before_skill_id() -> TestResult {
    // Arrange
    let (_dir, store) = tied_catalog()?;

    // Act
    let hits = store.query_lexical_candidates("/project", "quartzite")?;
    let slots: Vec<_> = hits.iter().map(|hit| hit.record.key.slot_id()).collect();

    // Assert
    assert_eq!(
        slots,
        [
            ("extra:b".into(), "z-skill".into()),
            ("global".into(), "a-skill".into()),
        ]
    );
    assert_eq!(hits[0].evidence.bm25, hits[1].evidence.bm25);
    Ok(())
}

#[test]
fn same_revision_hydration_rejects_a_shadowed_global_key() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;
    let loser = fx
        .store
        .load_skill_record("/other", "shared")?
        .ok_or("Missing global skill")?;

    // Act
    let result = fx
        .store
        .hydrate_winners_at_revision("/project", fx.rev, &[loser.key]);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog winner changed".into()
        ))
    );
    Ok(())
}

#[test]
fn same_revision_hydration_rejects_a_stale_fingerprint_in_a_batch() -> TestResult {
    // Arrange
    let fx = ShadowFixture::new()?;
    let rows = fx.store.list_pull_skills_at_revision("/project", fx.rev)?;
    let mut keys: Vec<_> = rows.into_iter().map(|r| r.key).collect();
    keys[1].version_hash = "stale-fingerprint".into();

    // Act
    let result = fx
        .store
        .hydrate_winners_at_revision("/project", fx.rev, &keys);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog winner changed".into()
        ))
    );
    Ok(())
}
