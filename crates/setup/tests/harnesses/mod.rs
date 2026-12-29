mod coexistence;
mod fixtures;
mod payloads;

use std::fs;

use skill_issue_setup::{ALL_HARNESSES, HarnessId, Scope, detect};

use super::TestResult;
use super::fixture::Sandbox;

fn exercise(id: HarnessId) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let initial = fixtures::files(id);
    initial
        .iter()
        .try_for_each(|(path, source)| sandbox.write(path, source).map(drop))?;

    // Act
    sandbox.install(id)?;
    let statuses = detect(&sandbox.env, &sandbox.project)?;
    let second_setup = sandbox.setup_plan(id)?.changes().len();
    sandbox.install(id)?;
    let removal = sandbox.uninstall_plan(id, false)?;
    let paths = removal
        .changes()
        .map(|edit| edit.path().to_owned())
        .collect::<Vec<_>>();
    sandbox.uninstall(id, false)?;
    let second_removal = sandbox.uninstall_plan(id, false)?.changes().len();
    sandbox.uninstall(id, false)?;
    let actual = initial
        .iter()
        .map(|(name, _)| fs::read_to_string(sandbox.path(name)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let expected = initial
        .iter()
        .map(|(_, source)| *source)
        .collect::<Vec<_>>();
    let initial_paths = initial
        .iter()
        .map(|(name, _)| dunce::canonicalize(sandbox.path(name)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let leftover = paths
        .iter()
        .filter(|path| path.exists() && !initial_paths.contains(path))
        .count();

    // Assert
    assert_eq!(statuses.len(), ALL_HARNESSES.len());
    assert!(
        statuses
            .into_iter()
            .find(|status| status.harness == id)
            .is_some_and(|status| status.installed(Scope::default_for(id))),
        "{id:?}"
    );
    assert_eq!(second_setup, 0, "{id:?}");
    assert_eq!(second_removal, 0, "{id:?}");
    assert_eq!(actual, expected);
    assert_eq!(leftover, 0);
    Ok(())
}

macro_rules! harness_cycle {
    ($($name:ident => $id:ident),+ $(,)?) => {
        $(
            #[test]
            fn $name() -> TestResult {
                exercise(HarnessId::$id)
            }
        )+
    };
}

harness_cycle! {
    codex_round_trip => Codex, antigravity_round_trip => Antigravity, claude_round_trip => Claude,
    cursor_round_trip => Cursor, qoder_round_trip => Qoder, zcode_round_trip => ZCode,
    kimi_round_trip => Kimi, opencode_round_trip => Opencode, hermes_round_trip => Hermes,
    pi_round_trip => Pi, openclaw_round_trip => Openclaw,
}
