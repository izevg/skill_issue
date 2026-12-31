use std::{error::Error, path::Path};

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[cfg(unix)]
#[test]
fn dropping_the_guard_unlocks_even_with_a_duplicate_handle() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("update.lock");
    let lock = state::lock_file(&path)?;
    let contender = state::lock_file(&path)?;
    let duplicate = lock.try_clone()?;
    lock.try_lock()?;
    let guard = UnlockOnDrop(lock);

    // Act
    drop(guard);
    let acquired = contender.try_lock();
    drop(duplicate);

    // Assert
    assert!(acquired.is_ok(), "{acquired:?}");
    Ok(())
}

pub(super) fn version(text: &str) -> TestResult<Version> {
    Version::parse(text).map_err(|error| error.to_string().into())
}

fn updater(root: &Path, version: Version) -> TestResult<SelfUpdater> {
    let executable = root.join("skill-issue");
    fs::write(&executable, b"old")?;
    Ok(SelfUpdater::new(root.join("cache"), version, executable)?)
}

#[test]
fn executable_path_reports_the_installed_file() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let updater = updater(dir.path(), version("1.0.0")?)?;
    let expected = dunce::canonicalize(dir.path().join("skill-issue"))?;
    // Act
    let actual = updater.executable_path();
    // Assert
    assert_eq!(Path::new(&actual), expected);
    Ok(())
}

#[test]
fn locked_state_read_returns_the_persisted_value() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let version = version("1.0.0")?;
    let updater = updater(dir.path(), version)?;
    let mut expected = UpdateState::default();
    expected.record_checked(456, &version);
    updater.with_update_lock(&mut |ops| ops.save_update_state(&expected))?;
    // Act
    let mut actual = None;
    updater.with_update_lock(&mut |ops| {
        actual = Some(ops.load_update_state()?);
        Ok(())
    })?;
    // Assert
    assert_eq!(actual, Some(expected));
    Ok(())
}

#[test]
fn a_directory_in_place_of_state_json_is_a_failure() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let updater = updater(dir.path(), version("1.0.0")?)?;
    fs::create_dir_all(dir.path().join("cache/update/state.json"))?;
    // Act
    let result = updater.with_update_lock(&mut |ops| ops.load_update_state().map(|_| ()));
    // Assert
    assert!(matches!(result, Err(ApplicationError::UpdateFailed(_))));
    Ok(())
}

#[test]
fn exclusive_lifecycle_lock_defers_a_notice_claim() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let version = version("1.0.0")?;
    let updater = updater(dir.path(), version)?;
    let mut pending = UpdateState::default();
    pending.record_available(&version);
    updater.with_update_lock(&mut |ops| ops.save_update_state(&pending))?;
    // Act
    let busy = updater.with_exclusive_lifecycle(|| updater.claim_pending_notice("session"))?;
    let released = updater.claim_pending_notice("session")?;
    // Assert
    assert_eq!(busy, None);
    assert_eq!(
        released,
        Some(Event::Available {
            version: "1.0.0".into()
        })
    );
    Ok(())
}

fn proposal(updater: &SelfUpdater, new_version: Version) -> TestResult<UpdateInstallRequest> {
    Ok(UpdateInstallRequest {
        current_version: updater.current_version(),
        new_version,
        target: updater
            .current_target()
            .ok_or("Host must have a release target")?,
        archive_bytes: b"candidate".to_vec(),
        expected_sha256: sha256_hex(b"candidate"),
        smoke_checked_version: new_version,
    })
}

#[test]
fn install_rejects_each_independent_release_mismatch() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let installed = version("1.0.0")?;
    let proposed = version("2.0.0")?;
    let updater = updater(dir.path(), installed)?;
    let locked = Locked {
        updater: &updater,
        dir: dir.path().to_owned(),
        smoked: None,
    };
    let mut stale = proposal(&updater, proposed)?;
    stale.current_version = proposed;
    let mut foreign = proposal(&updater, proposed)?;
    foreign.target =
        [Target::WindowsX64, Target::LinuxX64][usize::from(foreign.target == Target::WindowsX64)];
    let downgrade = proposal(&updater, installed)?;
    // Act
    let outcomes =
        [stale, foreign, downgrade].map(|request| locked.verify_install_source(&request));
    // Assert
    assert!(outcomes.into_iter().all(|outcome| matches!(outcome,
        Err(ApplicationError::UpdateFailed(reason)) if reason == "Update does not target this installed release")));
    Ok(())
}

#[test]
fn dev_build_cannot_install_a_release() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let updater = updater(dir.path(), Version::DEV)?;
    let request = proposal(&updater, version("1.0.0")?)?;
    // Act
    let outcome = updater.with_update_lock(&mut |ops| ops.replace_verified_binary(&request));
    // Assert
    assert!(
        matches!(outcome, Err(ApplicationError::UpdateFailed(reason))
        if reason == "Update does not target this installed release")
    );
    Ok(())
}

#[test]
fn install_requires_the_smoke_checked_version_and_archive_under_the_same_lock() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let old = version("1.0.0")?;
    let new = version("2.0.0")?;
    let updater = updater(dir.path(), old)?;
    let good = proposal(&updater, new)?;
    let mut stale = proposal(&updater, new)?;
    stale.smoke_checked_version = old;
    let locked = Locked {
        updater: &updater,
        dir: dir.path().to_owned(),
        smoked: Some(Smoked {
            target: good.target,
            version: new,
            digest: good.expected_sha256.clone(),
        }),
    };
    // Act
    let wrong_version = locked.verify_install_source(&stale);
    let not_smoked = Locked {
        smoked: None,
        ..locked
    }
    .verify_install_source(&good);
    // Assert
    assert!([wrong_version, not_smoked].into_iter().all(|outcome| matches!(outcome,
        Err(ApplicationError::UpdateFailed(reason)) if reason == "Archive and version must pass a smoke check under this lock")));
    Ok(())
}
