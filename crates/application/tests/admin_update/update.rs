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
    smoke: &str,
) -> Result<MockUpdate, String> {
    let cur = Version::parse(current).map_err(|e| e.to_string())?;
    let lat = Version::parse(latest).map_err(|e| e.to_string())?;
    let smk = Version::parse(smoke).map_err(|e| e.to_string())?;
    Ok(MockUpdate {
        current: cur,
        target: Some(Target::MacArm64),
        exe_path: "/usr/local/bin/skill-issue".into(),
        state: RefCell::new(UpdateState::default()),
        latest: Ok(lat),
        checksums: sums.into(),
        archive: b"archive".to_vec(),
        computed_sha256: computed.into(),
        smoke_version: Ok(smk),
        lock_entries: RefCell::new(0),
        fetch_calls: RefCell::new(0),
        smoke_calls: RefCell::new(0),
        install_calls: RefCell::new(Vec::new()),
        claimed_keys: RefCell::new(Vec::new()),
        notice_error: RefCell::new(None),
    })
}

fn valid_release_pair() -> Result<(Version, String, String), String> {
    let v2 = Version::parse("0.2.0").map_err(|e| e.to_string())?;
    let asset = Target::MacArm64.archive_name(&v2);
    let hash = "a".repeat(64);
    Ok((v2, format!("{hash}  {asset}\n"), hash))
}

fn run_both_disabled_modes(
    cfg: &StaticConfig,
) -> Result<(UpdateOutcome, UpdateOutcome, usize), String> {
    let updater = mock_updater("0.1.0", "0.2.0", "", "", "0.2.0")?;
    let clock = FixedClock::at(10_000);
    let deps = UpdateDeps {
        config: cfg,
        update: &updater,
        clock: &clock,
    };
    let manual =
        run_update(&deps, UpdateInvocationMode::ManualUpdate).map_err(|e| e.to_string())?;
    let bg = run_update(&deps, UpdateInvocationMode::Background).map_err(|e| e.to_string())?;
    let fetches = *updater.fetch_calls.borrow();
    Ok((manual, bg, fetches))
}

fn run_manual_with(
    updater: &MockUpdate,
    cfg: &StaticConfig,
    now_ms: u64,
) -> Result<UpdateOutcome, ApplicationError> {
    let clock = FixedClock::at(now_ms);
    let deps = UpdateDeps {
        config: cfg,
        update: updater,
        clock: &clock,
    };
    run_update(&deps, UpdateInvocationMode::ManualUpdate)
}

#[test]
fn no_update_env_disables_manual_and_background_modes() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.no_update_env = true;

    let (manual, bg, fetches) = run_both_disabled_modes(&cfg)?;

    assert_eq!(manual, UpdateOutcome::Disabled);
    assert_eq!(bg, UpdateOutcome::Disabled);
    assert_eq!(fetches, 0);
    Ok(())
}

#[test]
fn update_config_check_false_disables_manual_and_background() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.update_check = false;

    let (manual, bg, fetches) = run_both_disabled_modes(&cfg)?;

    assert_eq!(manual, UpdateOutcome::Disabled);
    assert_eq!(bg, UpdateOutcome::Disabled);
    assert_eq!(fetches, 0);
    Ok(())
}

#[test]
fn manual_update_bypasses_auto_false_and_24h_throttle_inside_lock() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.update_auto = false;
    let (v2, sums, hash) = valid_release_pair()?;
    let updater = mock_updater("0.1.0", "0.2.0", &sums, &hash, "0.2.0")?;
    updater.state.borrow_mut().record_checked(1_000, &v2);

    let out = run_manual_with(&updater, &cfg, 2_000).map_err(|e| e.to_string())?;

    assert_eq!(
        out,
        UpdateOutcome::Updated {
            from: Version::parse("0.1.0").map_err(|e| e.to_string())?,
            to: v2,
        }
    );
    assert_eq!(*updater.lock_entries.borrow(), 1);
    assert_eq!(*updater.smoke_calls.borrow(), 1);
    assert_eq!(updater.install_calls.borrow().len(), 1);
    Ok(())
}

#[test]
fn update_smoke_check_mismatch_refuses_replacement() -> Result<(), String> {
    let cfg = StaticConfig::valid()?;
    let (_v2, sums, hash) = valid_release_pair()?;
    let updater = mock_updater("0.1.0", "0.2.0", &sums, &hash, "0.1.9")?;

    let res = run_manual_with(&updater, &cfg, 10_000);

    assert!(matches!(res, Err(ApplicationError::UpdateFailed(_))));
    assert_eq!(*updater.smoke_calls.borrow(), 1);
    assert!(updater.install_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn dev_build_refuses_self_update() -> Result<(), String> {
    let cfg = StaticConfig::valid()?;
    let updater = mock_updater("0.0.0", "0.2.0", "", "", "0.2.0")?;

    let out = run_manual_with(&updater, &cfg, 10_000).map_err(|e| e.to_string())?;

    assert_eq!(out, UpdateOutcome::DevBuild);
    assert_eq!(*updater.fetch_calls.borrow(), 0);
    Ok(())
}

#[test]
fn checksum_mismatch_leaves_binary_untouched() -> Result<(), String> {
    let cfg = StaticConfig::valid()?;
    let (_v2, sums, _) = valid_release_pair()?;
    let updater = mock_updater("0.1.0", "0.2.0", &sums, &"b".repeat(64), "0.2.0")?;

    let res = run_manual_with(&updater, &cfg, 10_000);

    assert!(matches!(res, Err(ApplicationError::UpdateFailed(_))));
    assert_eq!(*updater.smoke_calls.borrow(), 0);
    assert!(updater.install_calls.borrow().is_empty());
    Ok(())
}
