use super::*;
use skill_issue_application::ports::IndexedSkillRecord;
use skill_issue_domain::governance::{LiveSkillDigest, ScopeTier};

fn publication(
    root: ScopedSkillRoot,
    record: IndexedSkillRecord,
    catalog: ActiveCatalog,
) -> CatalogPublishRequest {
    CatalogPublishRequest {
        roots: vec![root],
        records: vec![record],
        catalog,
        expected_revision: 1,
        issues_by_root: vec![],
        alias_set_digest: String::new(),
        overlay: None,
    }
}

#[test]
fn publication_requires_a_next_revision_and_a_matching_record_projection() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let (root, _, row) = crate::sessions::indexed_session(&store, dir.path())?;
    let mut next = store.load_registry()?.catalog;
    let skipped_revision = publication(root.clone(), row.clone(), next.clone());
    next.revision += 1;
    next.entries.clear();
    let inconsistent = publication(root, row, next);

    // Act
    let bad_revision = store.publish_catalog_atomic(&skipped_revision);
    let bad_projection = store.publish_catalog_atomic(&inconsistent);
    let remaining = store.health_check()?;

    // Assert
    assert!(matches!(
        bad_revision,
        Err(ApplicationError::InvalidArgs(_))
    ));
    assert!(matches!(
        bad_projection,
        Err(ApplicationError::InvalidArgs(_))
    ));
    assert_eq!(
        (remaining.catalog_revision, remaining.indexed_skills),
        (1, 1)
    );
    Ok(())
}

#[test]
fn publication_rejects_digest_byte_count_and_priority_drift_independently() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let (root, _, row) = crate::sessions::indexed_session(&store, dir.path())?;
    let mut next = store.load_registry()?.catalog;
    next.revision += 1;
    let changes: [fn(&mut IndexedSkillRecord); 3] = [
        |record| record.digest = "changed".into(),
        |record| record.bytes += 1,
        |record| record.scope_priority += 1,
    ];
    let requests = changes.map(|change| {
        let mut row = row.clone();
        change(&mut row);
        publication(root.clone(), row, next.clone())
    });

    // Act
    let results = requests.map(|request| store.publish_catalog_atomic(&request));

    // Assert
    assert_eq!(
        results,
        std::array::from_fn(|_| Err(ApplicationError::FingerprintMismatch("format".into())))
    );
    Ok(())
}

#[test]
fn governance_snapshot_round_trips_root_kinds_and_all_active_skill_digests() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let roots = [
        scoped_root(
            dir.path(),
            RootKind::Project,
            "project",
            100,
            Some("/project"),
        )?,
        scoped_root(dir.path(), RootKind::Extra, "extra", 50, None)?,
    ];
    index(&store, dir.path(), &roots)?;
    let project = store
        .load_skill_record("/project", "format")?
        .ok_or("Missing project winner")?;
    let extra = store
        .load_skill_record("/outside", "format")?
        .ok_or("Missing extra winner")?;

    // Act
    let listed = store.list_skill_roots()?;
    let audit = store.load_governance_audit_snapshot("/project")?;
    let tiers = [project.governance.scope_tier, extra.governance.scope_tier];
    let digests = [extra, project].map(|record| LiveSkillDigest {
        scope_root_id: record.key.scope_root_id,
        skill_id: record.key.skill_id,
        text_digest: record.governance.text_digest,
    });

    // Assert
    assert_eq!(listed, roots);
    assert_eq!(tiers, [ScopeTier::Project, ScopeTier::Extra]);
    assert_eq!(audit.all_active_skills, digests);
    Ok(())
}

#[test]
fn issue_listing_returns_only_indexed_records_with_diagnostics() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    write_custom_skill(
        Path::new(&root.root_path),
        "needs-keywords",
        "Other",
        "Guide",
        "",
        "Body",
    )?;
    index(&store, dir.path(), &[root])?;

    // Act
    let issues = store.list_catalog_records_with_issues("/project")?;
    let ids = issues
        .into_iter()
        .map(|record| record.key.skill_id)
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(ids, ["needs-keywords"]);
    Ok(())
}

#[test]
fn published_search_body_starts_after_the_complete_frontmatter_delimiter() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    let body = "# Café\r\nNormalize columns.\r\n";
    let file = format!(
        "---\r\nname: Format\r\ndescription: Tables\r\nkeywords: [tables]\r\n---\r\n{body}"
    );
    std::fs::write(Path::new(&root.root_path).join("format/SKILL.md"), file)?;

    // Act
    index(&store, dir.path(), &[root])?;
    let db = Connection::open(store.path())?;
    let projection: (String, String) = db.query_row(
        "SELECT search_body, search_headings FROM skills",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    // Assert
    assert_eq!(projection, (body.into(), "Café".into()));
    Ok(())
}

#[test]
fn overlay_projection_reflects_persisted_catalog_metadata() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let db = Connection::open(store.path())?;

    // Act
    let initially = store.has_overlay_projection()?;
    db.execute("UPDATE catalog_meta SET overlay_json = '{}'", [])?;
    let published = store.has_overlay_projection()?;

    // Assert
    assert!(!initially);
    assert!(published);
    Ok(())
}
