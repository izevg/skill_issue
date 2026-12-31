use skill_issue_domain::DomainError;
use skill_issue_domain::safety::{
    Doc, Entry, FileImage, GuardedTargetSnapshot, ObjId, Ownership, PatchOutcome, PatchPlan,
    ReplacementCapability, ScopedEntry, apply_patch, plan_patch, remove_patch,
    verify_guarded_replace,
};

fn base_plan(parse_ok: bool) -> (PatchPlan, GuardedTargetSnapshot, GuardedTargetSnapshot) {
    let parent = ObjId { dev: 1, ino: 10 };
    let pre_img = FileImage::Present {
        identity: ObjId { dev: 1, ino: 20 },
        sha256: "pre".to_string(),
    };
    let post_img = FileImage::Present {
        identity: ObjId { dev: 1, ino: 21 },
        sha256: "post".to_string(),
    };
    let plan = PatchPlan {
        expected_parent_dir: parent,
        expected_pre: pre_img.clone(),
        expected_post: post_img.clone(),
        parse_ok,
    };
    let pre = GuardedTargetSnapshot {
        parent_dir_identity: parent,
        image: pre_img,
    };
    let post = GuardedTargetSnapshot {
        parent_dir_identity: parent,
        image: post_img,
    };
    (plan, pre, post)
}

#[test]
fn ownership_patch_is_idempotent_and_preserves_foreign_entry() -> Result<(), DomainError> {
    // Arrange
    let foreign = ScopedEntry {
        container: vec!["hooks".to_string()],
        entry: Entry {
            key: "hookah".to_string(),
            payload: "keep".to_string(),
        },
    };
    let doc = Doc {
        entries: vec![foreign.clone()],
        existing_containers: vec![vec!["hooks".to_string()]],
    };
    let patch = plan_patch(
        vec!["hooks".to_string()],
        vec![Entry {
            key: "skill-issue".to_string(),
            payload: "cmd".to_string(),
        }],
        vec![vec!["hooks".to_string()]],
    )?;

    // Act
    let (once, own) = apply_patch(&patch, &doc);
    let (twice, _) = apply_patch(&patch, &once);
    let restored = remove_patch(&own, &once);

    // Assert
    assert_eq!(once, twice);
    assert_eq!(restored, doc);
    assert!(once.entries.contains(&foreign));
    Ok(())
}

#[test]
fn guarded_replace_refuses_when_capability_unavailable() {
    // Arrange
    let (plan, pre, post) = base_plan(true);

    // Act
    let outcome =
        verify_guarded_replace(&plan, ReplacementCapability::Unavailable, &pre, &pre, &post);

    // Assert
    assert_eq!(outcome, PatchOutcome::GuardedWriteRequired);
}

#[test]
fn guarded_replace_rejects_live_parent_identity_drift() {
    // Arrange
    let (plan, pre, post) = base_plan(true);
    let drifted_live = GuardedTargetSnapshot {
        parent_dir_identity: ObjId { dev: 1, ino: 99 },
        ..pre.clone()
    };

    // Act
    let outcome = verify_guarded_replace(
        &plan,
        ReplacementCapability::Conditional,
        &pre,
        &drifted_live,
        &post,
    );

    // Assert
    assert_eq!(outcome, PatchOutcome::PreImageMismatch);
}

#[test]
fn guarded_replace_applies_only_when_post_image_matches() {
    // Arrange
    let (plan, pre, post) = base_plan(true);

    // Act
    let ok = verify_guarded_replace(&plan, ReplacementCapability::Conditional, &pre, &pre, &post);
    let bad = verify_guarded_replace(&plan, ReplacementCapability::Conditional, &pre, &pre, &pre);

    // Assert
    assert_eq!(ok, PatchOutcome::Applied);
    assert_eq!(bad, PatchOutcome::PostImageMismatch);
}

fn container(path: &[&str]) -> Vec<String> {
    path.iter().map(|segment| (*segment).to_owned()).collect()
}

#[test]
fn owned_entry_is_visible_at_its_target_after_apply() -> Result<(), DomainError> {
    // Arrange
    let target = container(&["hooks", "agent"]);
    let entry = Entry {
        key: "skill-issue".into(),
        payload: "command".into(),
    };
    let patch = plan_patch(target.clone(), vec![entry.clone()], vec![target.clone()])?;

    // Act
    let (applied, _) = apply_patch(&patch, &Doc::default());

    // Assert
    assert_eq!(
        applied.entries,
        vec![ScopedEntry {
            container: target,
            entry
        }]
    );
    Ok(())
}

#[test]
fn removal_prunes_owned_containers_only_when_empty_and_childless() {
    // Arrange
    let vacant = container(&["vacant"]);
    let owned_child = container(&["vacant", "child"]);
    let occupied = container(&["occupied"]);
    let with_child = container(&["with-child"]);
    let foreign_child = container(&["with-child", "foreign"]);
    let foreign = ScopedEntry {
        container: occupied.clone(),
        entry: Entry {
            key: "foreign".into(),
            payload: "keep".into(),
        },
    };
    let doc = Doc {
        entries: vec![foreign.clone()],
        existing_containers: vec![
            vacant.clone(),
            owned_child.clone(),
            occupied.clone(),
            with_child.clone(),
            foreign_child.clone(),
        ],
    };
    let own = Ownership {
        target_container: vacant.clone(),
        owned_keys: vec![],
        created_containers: vec![vacant, owned_child, occupied.clone(), with_child.clone()],
    };

    // Act
    let pruned = remove_patch(&own, &doc);

    // Assert
    assert_eq!(
        pruned,
        Doc {
            entries: vec![foreign],
            existing_containers: vec![occupied, with_child, foreign_child]
        }
    );
}
