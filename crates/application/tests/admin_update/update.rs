use std::cell::RefCell;

use skill_issue_application::ApplicationError;
use skill_issue_application::update::{UpdateDeps, UpdateOutcome, run_update};
use skill_issue_domain::update::{Target, UpdateInvocationMode, UpdateState, Version};

use crate::fixtures::system_fakes::{FixedClock, MockUpdate, StaticConfig};

fn mock_updater(
    current: &str,
    latest: &str,
    sums: &str,
    computed: &str,
) -> Result<MockUpdate, String> {
    let cur = Version::parse(current).map_err(|e| e.to_string())?;
    let lat = Version::parse(latest).map_err(|e| e.to_string())?;
    Ok(MockUpdate {
        current: cur,
        target: Some(Target::MacArm64),
        exe_path: "/usr/local/bin/skill-issue".into(),
        state: RefCell::new(UpdateState::default()),
        latest: Ok(lat),
        checksums: sums.into(),
        archive: b"archive".to_vec(),
        computed_sha256: computed.into(),
        fetch_calls: RefCell::new(0),
        install_calls: RefCell::new(Vec::new()),
    })
}

#[test]
fn no_update_env_disables_manual_and_background_modes() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.no_update_env = true;
    let updater = mock_updater("0.1.0", "0.2.0", "", "")?;
    let clock = FixedClock::at(10_000);
    let deps = UpdateDeps {
        config: &cfg,
        update: &updater,
        clock: &clock,
    };

    let manual =
        run_update(&deps, UpdateInvocationMode::ManualUpdate).map_err(|e| e.to_string())?;
    let bg = run_update(&deps, UpdateInvocationMode::Background).map_err(|e| e.to_string())?;

    assert_eq!(manual, UpdateOutcome::Disabled);
    assert_eq!(bg, UpdateOutcome::Disabled);
    assert_eq!(*updater.fetch_calls.borrow(), 0);
    Ok(())
}

#[test]
fn manual_update_bypasses_auto_false_and_24h_throttle() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.update_auto = false;
    let v2 = Version::parse("0.2.0").map_err(|e| e.to_string())?;
    let asset = Target::MacArm64.archive_name(&v2);
    let hash = "a".repeat(64);
    let sums = format!("{hash}  {asset}\n");
    let updater = mock_updater("0.1.0", "0.2.0", &sums, &hash)?;
    updater.state.borrow_mut().record_checked(1_000, &v2);
    let clock = FixedClock::at(2_000);
    let deps = UpdateDeps {
        config: &cfg,
        update: &updater,
        clock: &clock,
    };

    let out = run_update(&deps, UpdateInvocationMode::ManualUpdate).map_err(|e| e.to_string())?;

    assert_eq!(
        out,
        UpdateOutcome::Updated {
            from: Version::parse("0.1.0").map_err(|e| e.to_string())?,
            to: v2,
        }
    );
    assert_eq!(updater.install_calls.borrow().len(), 1);
    Ok(())
}

#[test]
fn dev_build_refuses_self_update() -> Result<(), String> {
    let cfg = StaticConfig::valid()?;
    let updater = mock_updater("0.0.0", "0.2.0", "", "")?;
    let clock = FixedClock::at(10_000);
    let deps = UpdateDeps {
        config: &cfg,
        update: &updater,
        clock: &clock,
    };

    let out = run_update(&deps, UpdateInvocationMode::ManualUpdate).map_err(|e| e.to_string())?;

    assert_eq!(out, UpdateOutcome::DevBuild);
    assert_eq!(*updater.fetch_calls.borrow(), 0);
    Ok(())
}

#[test]
fn checksum_mismatch_leaves_binary_untouched() -> Result<(), String> {
    let cfg = StaticConfig::valid()?;
    let v2 = Version::parse("0.2.0").map_err(|e| e.to_string())?;
    let asset = Target::MacArm64.archive_name(&v2);
    let expected = "a".repeat(64);
    let actual = "b".repeat(64);
    let sums = format!("{expected}  {asset}\n");
    let updater = mock_updater("0.1.0", "0.2.0", &sums, &actual)?;
    let clock = FixedClock::at(10_000);
    let deps = UpdateDeps {
        config: &cfg,
        update: &updater,
        clock: &clock,
    };

    let res = run_update(&deps, UpdateInvocationMode::ManualUpdate);

    assert!(matches!(res, Err(ApplicationError::UpdateFailed(_))));
    assert!(updater.install_calls.borrow().is_empty());
    Ok(())
}
