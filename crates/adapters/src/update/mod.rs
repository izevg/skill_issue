//! GitHub Releases self-update adapter.

mod github;
mod install;
mod state;

#[cfg(test)]
mod tests;

use std::{fs, path::PathBuf};

use skill_issue_application::{
    ApplicationError,
    ports::{SmokeCheckRequest, UpdateInstallRequest, UpdateLockedOps, UpdatePort},
};
use skill_issue_domain::update::{Event, Target, UpdateState, Version, managed_by};

use crate::digest::sha256_hex;

/// Executable and cache paths are supplied by the composition root.
pub struct SelfUpdater {
    version: Version,
    executable: PathBuf,
    cache_dir: PathBuf,
    releases: github::Releases,
}

struct UnlockOnDrop(fs::File);

impl Drop for UnlockOnDrop {
    fn drop(&mut self) {
        let _unlock_best_effort = self.0.unlock(); // invariant: OS closes fd on drop if unlock fails
    }
}

impl SelfUpdater {
    pub fn new(
        cache_dir: impl Into<PathBuf>,
        version: Version,
        executable: impl Into<PathBuf>,
    ) -> Result<Self, ApplicationError> {
        let executable = dunce::canonicalize(executable.into()).map_err(failed)?;
        Ok(Self {
            version,
            executable,
            cache_dir: cache_dir.into(),
            releases: github::Releases::official(version),
        })
    }

    /// Routes release checks and downloads to a literal loopback test service.
    #[cfg(any(test, debug_assertions))]
    pub fn with_test_base(mut self, base: &str) -> Result<Self, ApplicationError> {
        self.releases = github::Releases::local(base, self.version)?;
        Ok(self)
    }

    /// Holds the exclusive lifecycle lock while an operator removes updater state.
    pub fn with_exclusive_lifecycle<T>(
        &self,
        operation: impl FnOnce() -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        let lock = self.lifecycle_file()?;
        lock.try_lock().map_err(failed)?;
        let _guard = UnlockOnDrop(lock);
        operation()
    }

    fn lifecycle_file(&self) -> Result<fs::File, ApplicationError> {
        fs::create_dir_all(&self.cache_dir).map_err(failed)?;
        state::lock_file(&self.cache_dir.join("update-lifecycle.lock"))
    }
}

impl UpdatePort for SelfUpdater {
    fn current_version(&self) -> Version {
        self.version
    }

    fn current_target(&self) -> Option<Target> {
        Target::from_triple(env!("SKILL_ISSUE_TARGET"))
    }

    fn executable_path(&self) -> String {
        self.executable.display().to_string()
    }

    fn with_update_lock(
        &self,
        op: &mut dyn FnMut(&mut dyn UpdateLockedOps) -> Result<(), ApplicationError>,
    ) -> Result<(), ApplicationError> {
        let lifecycle = self.lifecycle_file()?;
        lifecycle.lock_shared().map_err(failed)?;
        let _lifecycle_guard = UnlockOnDrop(lifecycle);
        let dir = self.cache_dir.join("update");
        fs::create_dir_all(&dir).map_err(failed)?;
        let update = state::lock_file(&dir.join("update.lock"))?;
        update.lock().map_err(failed)?;
        let _update_guard = UnlockOnDrop(update);
        let mut locked = Locked {
            updater: self,
            dir,
            smoked: None,
        };
        op(&mut locked)
    }

    fn claim_pending_notice(&self, claim_key: &str) -> Result<Option<Event>, ApplicationError> {
        if claim_key.is_empty() {
            return Err(failed("Updater notice claim key is empty"));
        }
        let lifecycle = self.lifecycle_file()?;
        if !state::try_shared(&lifecycle)? {
            return Ok(None);
        }
        let _lifecycle_guard = UnlockOnDrop(lifecycle);
        let dir = self.cache_dir.join("update");
        if !dir.try_exists().map_err(failed)? {
            return Ok(None);
        }
        let update = state::lock_file(&dir.join("update.lock"))?;
        if !state::try_exclusive(&update)? {
            return Ok(None);
        }
        let _update_guard = UnlockOnDrop(update);
        state::claim(&dir, claim_key)
    }
}

struct Locked<'a> {
    updater: &'a SelfUpdater,
    dir: PathBuf,
    smoked: Option<Smoked>,
}

#[derive(PartialEq, Eq)]
struct Smoked {
    target: Target,
    version: Version,
    digest: String,
}

impl UpdateLockedOps for Locked<'_> {
    fn load_update_state(&mut self) -> Result<UpdateState, ApplicationError> {
        state::read(&self.dir).map(|record| record.state())
    }

    fn save_update_state(&mut self, state: &UpdateState) -> Result<(), ApplicationError> {
        state::save(&self.dir, state)
    }

    fn fetch_latest_release(&mut self) -> Result<Version, ApplicationError> {
        self.updater.releases.latest()
    }

    fn fetch_checksums(&mut self, version: &Version) -> Result<String, ApplicationError> {
        self.updater.releases.checksums(version)
    }

    fn fetch_archive(
        &mut self,
        version: &Version,
        target: Target,
    ) -> Result<Vec<u8>, ApplicationError> {
        self.updater.releases.archive(version, target)
    }

    fn sha256_hex(&self, bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }

    fn smoke_check_archive(
        &mut self,
        req: &SmokeCheckRequest,
    ) -> Result<Version, ApplicationError> {
        self.smoked = None;
        let executable = install::extract(&req.archive_bytes, req.target)?;
        install::smoke(&self.dir, &executable, req.target, req.expected_version)?;
        self.smoked = Some(Smoked {
            target: req.target,
            version: req.expected_version,
            digest: sha256_hex(&req.archive_bytes),
        });
        Ok(req.expected_version)
    }

    fn replace_verified_binary(
        &mut self,
        req: &UpdateInstallRequest,
    ) -> Result<(), ApplicationError> {
        self.verify_install_source(req)?;
        let executable = install::extract(&req.archive_bytes, req.target)?;
        install::replace(&self.updater.executable, &executable)?;
        self.smoked = None;
        Ok(())
    }
}

impl Locked<'_> {
    fn verify_install_source(&self, req: &UpdateInstallRequest) -> Result<(), ApplicationError> {
        let current = self.updater.version;
        if req.current_version != current
            || current.is_dev()
            || req.new_version <= current
            || self.updater.current_target() != Some(req.target)
        {
            return Err(failed("Update does not target this installed release"));
        }
        if let Some(manager) = managed_by(&self.updater.executable) {
            return Err(failed(format!("Installation belongs to {manager}")));
        }
        let digest = sha256_hex(&req.archive_bytes);
        if digest != req.expected_sha256 {
            return Err(failed("Release archive SHA-256 mismatch"));
        }
        let smoked = Smoked {
            target: req.target,
            version: req.new_version,
            digest,
        };
        if req.smoke_checked_version != req.new_version || self.smoked.as_ref() != Some(&smoked) {
            return Err(failed(
                "Archive and version must pass a smoke check under this lock",
            ));
        }
        Ok(())
    }
}

fn failed(error: impl std::fmt::Display) -> ApplicationError {
    ApplicationError::UpdateFailed(error.to_string())
}
