use super::*;
use skill_issue_adapters::sqlite_store::SkillToggle;
use skill_issue_domain::session::SessionRef;

#[test]
fn toggle_keys_distinguish_pin_and_mute_and_bind_enabled_value() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = target()?;
    start(&store, &target)?;
    let toggle = SkillToggle {
        session_pk: session_primary_key(&target.key),
        root: "global".into(),
        skill: "format".into(),
        expected_generation: target.generation,
        pin: true,
        enabled: true,
    };
    let slot = (toggle.root.clone(), toggle.skill.clone());

    // Act
    let pin = apply(&store, "key", ControlAction::Toggle(toggle.clone()))?;
    let mute = apply(
        &store,
        "key",
        ControlAction::Toggle(SkillToggle {
            pin: false,
            ..toggle.clone()
        }),
    )?;
    let conflict = apply(
        &store,
        "key",
        ControlAction::Toggle(SkillToggle {
            enabled: false,
            ..toggle.clone()
        }),
    )?;
    let snapshot = store.read_ui_snapshot()?;
    let settings = &snapshot.skill_settings[&toggle.session_pk];

    // Assert
    assert_eq!(pin.body["pinned"], true);
    assert_eq!(mute.body["muted"], true);
    assert_eq!(conflict.status, 409);
    assert_eq!(settings.pinned, [slot.clone()].into());
    assert_eq!(settings.muted, [slot].into());
    Ok(())
}

fn invalidate(pk: &str, generation: u64) -> ControlAction {
    ControlAction::Invalidate {
        session_pk: pk.into(),
        expected_generation: generation,
        reason: "Reset context".into(),
    }
}

#[test]
fn invalidation_only_compacts_the_matching_session_and_generation() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = target()?;
    let other = SessionRef::try_root(target.key.harness.clone(), target.scope.clone(), "other")?;
    start(&store, &target)?;
    start(&store, &other)?;
    let pk = session_primary_key(&target.key);
    let generation = target.generation;

    // Act
    let wrong_key = apply(&store, "unknown-pk", invalidate("missing", generation))?;
    let stale = apply(&store, "stale-gen", invalidate(&pk, generation + 1))?;
    let applied = apply(&store, "valid", invalidate(&pk, generation))?;
    let sessions = store.list_sessions()?;

    // Assert
    assert_eq!(
        (wrong_key.status, stale.status, applied.status),
        (409, 409, 200)
    );
    assert_eq!(applied.body["context_generation"], generation + 1);
    assert!(sessions.contains(&other));
    assert!(sessions.contains(&SessionRef {
        generation: generation + 1,
        ..target
    }));
    assert_eq!(sessions.len(), 2);
    Ok(())
}
