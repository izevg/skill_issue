use std::path::Path;

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::{
    ApplicationError,
    ports::{RootKind, StateStorePort},
    scoring::key_builder::{score_lexical_candidates_at_revision, select_semantic_shortlist},
};
use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};

use super::{
    super::{TestResult, database, index},
    retrieval_root, write_custom_skill, write_named_skill,
};

fn seed_65_visible_skills(dir: &Path) -> TestResult {
    write_named_skill(dir, "s00-rollback", "Database helper", "rollback guide")?;
    for i in 1..=64 {
        write_named_skill(
            dir,
            &format!("s{i:02}-mig"),
            "Database helper",
            "migration guide",
        )?;
    }
    Ok(())
}

fn seed_100_hidden_project_skills(dir: &Path) -> TestResult {
    for i in 0..100 {
        write_named_skill(
            dir,
            &format!("pb-{i:03}-rollback"),
            "Database helper",
            "rollback guide",
        )?;
    }
    Ok(())
}

fn run_online_shortlist(
    store: &SqliteStore,
    project: &str,
    query: &str,
    cap: usize,
) -> TestResult<Vec<(String, String, u16)>> {
    let (rev, eligible) = store.list_eligible_skills_with_revision(project)?;
    let scored =
        score_lexical_candidates_at_revision(store, project, query, &eligible, rev, false)?;
    let outcome = select_shortlist(query, &scored, cap, Stage1Mode::OnlineSemantic);
    let ShortlistOutcome::Shortlisted(items) = outcome else {
        return Err(format!("Expected online shortlist, got {outcome:?}").into());
    };
    Ok(items
        .into_iter()
        .map(|c| (c.scope_root_id, c.skill_id, c.lex_score_bps))
        .collect())
}

#[test]
fn single_online_winner_passes_through_without_a_lexical_match() -> TestResult {
    // Arrange
    let (dir, store, _) = database()?;
    let path = dir.path().join("single");
    write_named_skill(&path, "s00-rollback", "Database helper", "rollback guide")?;
    let global = retrieval_root(&path, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[global])?;
    let (rev, rows) = store.list_eligible_skills_with_revision("/project")?;

    // Act
    let single = select_semantic_shortlist(&store, "/project", "unmatched", 1, rev, rows)?;

    // Assert
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].key.skill_id, "s00-rollback");
    Ok(())
}

#[test]
fn hidden_project_rows_preserve_the_ordered_shortlist_for_65_winners() -> TestResult {
    // Arrange
    let (dir, store, _) = database()?;
    let global_dir = dir.path().join("global-root");
    let proj_b_dir = dir.path().join("proj-b-root");
    let project_a = "/project-a";
    let query = "rollback migration";
    let global = retrieval_root(&global_dir, RootKind::Global, "global", 10, None)?;
    seed_65_visible_skills(&global_dir)?;
    index(&store, dir.path(), std::slice::from_ref(&global))?;
    let before_cap1 = run_online_shortlist(&store, project_a, query, 1)?;
    let before_cap16 = run_online_shortlist(&store, project_a, query, 16)?;
    let before_cap64 = run_online_shortlist(&store, project_a, query, 64)?;
    let before_cap128 = run_online_shortlist(&store, project_a, query, 128)?;

    seed_100_hidden_project_skills(&proj_b_dir)?;
    let proj_b = retrieval_root(
        &proj_b_dir,
        RootKind::Project,
        "project:proj-b",
        100,
        Some("/project-b"),
    )?;
    index(&store, dir.path(), &[global, proj_b])?;

    // Act
    let after_cap1 = run_online_shortlist(&store, project_a, query, 1)?;
    let after_cap16 = run_online_shortlist(&store, project_a, query, 16)?;
    let after_cap64 = run_online_shortlist(&store, project_a, query, 64)?;
    let after_cap128 = run_online_shortlist(&store, project_a, query, 128)?;

    // Assert
    assert_eq!(before_cap1.len(), 1);
    assert_eq!(before_cap1[0].1, "s00-rollback");
    assert_eq!(before_cap16.len(), 16);
    assert_eq!(before_cap64.len(), 64);
    assert_eq!(before_cap128.len(), 65);
    assert_eq!(after_cap1, before_cap1);
    assert_eq!(after_cap16, before_cap16);
    assert_eq!(after_cap64, before_cap64);
    assert_eq!(after_cap128, before_cap128);
    Ok(())
}

fn sparse_catalog() -> TestResult<(tempfile::TempDir, SqliteStore)> {
    let (dir, store, _) = database()?;
    let root = dir.path().join("global-sparse");
    seed_65_visible_skills(&root)?;
    let global = retrieval_root(&root, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[global])?;
    Ok((dir, store))
}

#[test]
fn large_catalog_with_zero_positive_hits_returns_empty_lexical() -> TestResult {
    // Arrange
    let (_dir, store) = sparse_catalog()?;
    let (rev, eligible) = store.list_eligible_skills_with_revision("/project")?;
    let query = "nonexistenttoken";

    // Act
    let scored =
        score_lexical_candidates_at_revision(&store, "/project", query, &eligible, rev, false)?;
    let outcome = select_shortlist(query, &scored, 64, Stage1Mode::OnlineSemantic);

    // Assert
    assert_eq!(outcome, ShortlistOutcome::EmptyLexical);
    Ok(())
}

fn check_sparse_cap(cap: usize) -> TestResult {
    // Arrange
    let (_dir, store) = sparse_catalog()?;
    let (rev, eligible) = store.list_eligible_skills_with_revision("/project")?;
    let scored = score_lexical_candidates_at_revision(
        &store, "/project", "rollback", &eligible, rev, false,
    )?;
    let expected = scored
        .iter()
        .find(|item| item.skill_id == "s00-rollback")
        .ok_or("missing target")?
        .clone();

    // Act
    let outcome = select_shortlist("rollback", &scored, cap, Stage1Mode::OnlineSemantic);

    // Assert
    assert_eq!(outcome, ShortlistOutcome::Shortlisted(vec![expected]));
    Ok(())
}

#[test]
fn sparse_cap_underflow_keeps_the_only_hit() -> TestResult {
    check_sparse_cap(0)
}

#[test]
fn sparse_cap_overflow_never_pads_with_zeroes() -> TestResult {
    check_sparse_cap(500)
}

fn lexical_ids(outcome: ShortlistOutcome) -> TestResult<Vec<(String, String, u16)>> {
    let ShortlistOutcome::LexicalHits(items) = outcome else {
        return Err(format!("Expected lexical hits, got {outcome:?}").into());
    };
    Ok(items
        .into_iter()
        .map(|c| (c.scope_root_id, c.skill_id, c.lex_score_bps))
        .collect())
}

#[test]
fn tied_lexical_scores_break_deterministically_by_scope_root_then_skill_id() -> TestResult {
    // Arrange
    let (_dir, store) = super::precedence::tied_catalog()?;
    let (rev, eligible) = store.list_eligible_skills_with_revision("/project")?;

    // Act
    let scored = score_lexical_candidates_at_revision(
        &store,
        "/project",
        "quartzite",
        &eligible,
        rev,
        true,
    )?;
    let outcome = select_shortlist(
        "quartzite",
        &scored,
        64,
        Stage1Mode::LexicalPull { limit: 10 },
    );

    let ids = lexical_ids(outcome)?;

    // Assert. Equal evidence gives 2 ln(1.2), or 3646 bps with the unit floor.
    assert_eq!(
        ids,
        [
            ("extra:b".into(), "z-skill".into(), 3_646),
            ("global".into(), "a-skill".into(), 3_646),
        ]
    );
    Ok(())
}

#[test]
fn forced_publish_between_listing_and_lexical_query_returns_binding_conflict() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let global_dir = dir.path().join("global-race");
    write_named_skill(&global_dir, "s00", "Desc", "rollback")?;
    let global = retrieval_root(&global_dir, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), std::slice::from_ref(&global))?;
    let (rev, eligible) = store.list_eligible_skills_with_revision("/project")?;
    // Interleave a publication before the lexical query runs.
    write_named_skill(&global_dir, "s01", "Desc", "migration")?;
    index(&store, dir.path(), &[global])?;

    // Act
    let result =
        score_lexical_candidates_at_revision(&store, "/project", "rollback", &eligible, rev, false);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

fn seed_1000_winners(dir: &Path) -> TestResult {
    write_custom_skill(
        dir,
        "w0000",
        "Rare Target",
        "Guide",
        "sharedcommon",
        "rareneedle sharedcommon",
    )?;
    for i in 1..1000 {
        write_custom_skill(
            dir,
            &format!("w{i:04}"),
            "Common Entry",
            "Guide",
            "sharedcommon",
            "sharedcommon body text",
        )?;
    }
    Ok(())
}

#[test]
fn narrow_evidence_retains_every_positive_winner_before_selection() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root_dir = dir.path().join("global-1000");
    seed_1000_winners(&root_dir)?;
    let global = retrieval_root(&root_dir, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[global])?;
    let rev = store.health_check()?.catalog_revision;

    // Act
    let common_hits =
        store.query_lexical_candidates_at_revision("/project", "sharedcommon", rev)?;
    let sparse_hits = store.query_lexical_candidates_at_revision("/project", "rareneedle", rev)?;

    // Assert
    assert_eq!(common_hits.len(), 1000);
    assert_eq!(sparse_hits.len(), 1);
    assert_eq!(sparse_hits[0].record.key.skill_id, "w0000");
    Ok(())
}

#[test]
fn publication_before_batch_hydration_rejects_even_unchanged_keys() -> TestResult {
    // Arrange
    let (dir, store) = sparse_catalog()?;
    let (rev, rows) = store.list_eligible_skills_with_revision("/project")?;
    let global = retrieval_root(
        &dir.path().join("global-sparse"),
        RootKind::Global,
        "global",
        10,
        None,
    )?;
    index(&store, dir.path(), &[global])?;

    // Act
    let result = store.hydrate_winners_at_revision("/project", rev, &[rows[0].key.clone()]);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

fn weighted_catalog() -> TestResult<(tempfile::TempDir, SqliteStore)> {
    let (dir, store, _) = database()?;
    let root = dir.path().join("weighted");
    // Each row has five tokens. Headings also appear once in body_text.
    write_custom_skill(&root, "name", "ore", "Guide", "key", "plain text")?;
    write_custom_skill(&root, "description", "Doc", "ore", "key", "plain text")?;
    write_custom_skill(&root, "keywords", "Doc", "Guide", "ore", "plain text")?;
    write_custom_skill(&root, "heading", "Doc", "Guide", "key", "# ore")?;
    write_custom_skill(&root, "body", "Doc", "Guide", "key", "ore text")?;
    let global = retrieval_root(&root, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[global])?;
    Ok((dir, store))
}

#[test]
fn indexed_field_weights_match_five_independent_signed_bm25_oracles() -> TestResult {
    // Arrange
    let (_dir, store) = weighted_catalog()?;
    // One exact concept, N = df = 5, dl/avg = 1. Frozen TF values are
    // 8, 4+1, 5, 3 and 1. No production scorer or weight constants in the oracle.
    let expected =
        [8.0, 5.0, 5.0, 3.0, 1.0].map(|tf| -(12.0_f64 / 11.0).ln() * 2.2 * tf / (tf + 1.2));

    // Act
    let hits = store.query_lexical_candidates("/project", "ore")?;
    let ids: Vec<_> = hits
        .iter()
        .map(|hit| hit.record.key.skill_id.as_str())
        .collect();
    let scores: Vec<_> = hits.iter().map(|hit| hit.evidence.bm25).collect();

    // Assert
    assert_eq!(ids, ["name", "heading", "keywords", "description", "body"]);
    assert!(
        scores
            .iter()
            .zip(expected)
            .all(|(actual, want)| (actual - want).abs() < 1e-12),
        "{scores:?}"
    );
    Ok(())
}

#[test]
fn field_weights_and_scoped_tie_order_determine_the_pull_cutoff() -> TestResult {
    // Arrange
    let (_dir, store) = weighted_catalog()?;
    let (rev, rows) = store.list_pull_skills_with_revision("/project")?;

    // Act
    let scored = score_lexical_candidates_at_revision(&store, "/project", "ore", &rows, rev, true)?;
    let ids = lexical_ids(select_shortlist(
        "ore",
        &scored,
        64,
        Stage1Mode::LexicalPull { limit: 2 },
    ))?;

    // Assert
    assert_eq!(
        ids,
        [
            ("global".into(), "name".into(), 1665),
            ("global".into(), "heading".into(), 1544)
        ]
    );
    Ok(())
}
