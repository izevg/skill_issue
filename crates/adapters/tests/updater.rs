#![cfg(all(unix, debug_assertions))]

#[path = "updater/network.rs"]
mod network;
mod support;

use std::{fs, net::TcpListener, path::Path};

use skill_issue_adapters::{clock::SystemClock, config::CentralConfig, update::SelfUpdater};
use skill_issue_application::{
    ApplicationError,
    ports::{SmokeCheckRequest, UpdateInstallRequest, UpdatePort},
    update::service::{UpdateDeps, UpdateOutcome, run_update},
};
use skill_issue_domain::update::{Event, UpdateInvocationMode, UpdateState, Version};

use support::{Request, TestResult, accept, joined, read_request, reply, server};

const SCRIPT: &[u8] = b"#!/bin/sh\nprintf '%s\\n' 'skill-issue 0.2.0'\n";
const RELEASE: &[u8] = br#"{"tag_name":"v0.2.0","draft":false,"prerelease":false,
"assets":[{"name":"SHA256SUMS","browser_download_url":"http://127.0.0.1:1/wrong-url"}]}"#;

fn version(text: &str) -> TestResult<Version> {
    Version::parse(text).map_err(|error| error.to_string().into())
}

fn archive() -> TestResult<Vec<u8>> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut output = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(SCRIPT.len() as u64);
    header.set_mode(0o755);
    output.append_data(&mut header, "inside-release/skill-issue", SCRIPT)?;
    let encoder = output.into_inner()?;
    Ok(encoder.finish()?)
}

fn updater(directory: &Path) -> TestResult<(SelfUpdater, std::path::PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    let executable = directory.join("skill-issue");
    fs::write(&executable, "old release")?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    let updater = SelfUpdater::new(directory.join("cache"), version("0.1.0")?, &executable)?;
    Ok((updater, executable))
}

fn serve(listener: &TcpListener, body: &[u8]) -> TestResult<Request> {
    let mut stream = accept(listener)?;
    let request = read_request(&mut stream)?;
    reply(&mut stream, 200, "", body)?;
    Ok(request)
}

struct ReleaseHarness {
    dir: tempfile::TempDir,
    updater: SelfUpdater,
    executable: std::path::PathBuf,
    worker: std::thread::JoinHandle<TestResult<Vec<Request>>>,
    expected_asset: String,
}

impl ReleaseHarness {
    fn prepare(correct_digest: bool) -> TestResult<Self> {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir()?;
        let (updater, executable) = updater(dir.path())?;
        let target = updater
            .current_target()
            .ok_or("Platform has no release target")?;
        let expected_asset = target.archive_name(&version("0.2.0")?);
        let archive = archive()?;
        let checksum_bytes =
            [b"corrupt".as_slice(), archive.as_slice()][usize::from(correct_digest)];
        let sha = Sha256::digest(checksum_bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let checksums = format!("{sha}  {expected_asset}\n");
        let (addr, worker) = server(move |listener| {
            Ok(vec![
                serve(&listener, RELEASE)?,
                serve(&listener, checksums.as_bytes())?,
                serve(&listener, &archive)?,
            ])
        })?;
        let updater = updater.with_test_base(&format!("http://{addr}"))?;
        Ok(Self {
            dir,
            updater,
            executable,
            worker,
            expected_asset,
        })
    }

    fn run(&self) -> Result<UpdateOutcome, ApplicationError> {
        let config = CentralConfig::new(self.dir.path().join("config.toml"));
        run_update(
            &UpdateDeps {
                config: &config,
                update: &self.updater,
                clock: &SystemClock,
            },
            UpdateInvocationMode::ManualUpdate,
        )
    }
}

#[test]
fn local_release_is_verified_smoke_checked_and_replaced() -> TestResult {
    // Arrange
    let harness = ReleaseHarness::prepare(true)?;
    let old = version("0.1.0")?;
    let new = version("0.2.0")?;
    // Act
    let outcome = harness.run()?;
    let captured = joined(harness.worker)?;
    let output = std::process::Command::new(&harness.executable)
        .arg("--version")
        .output()?;
    // Assert
    assert_eq!(outcome, UpdateOutcome::Updated { from: old, to: new });
    assert_eq!(output.stdout, b"skill-issue 0.2.0\n");
    assert!(captured[0].head.starts_with("GET /latest HTTP/1.1"));
    assert!(
        captured[1]
            .head
            .starts_with("GET /download/v0.2.0/SHA256SUMS HTTP/1.1")
    );
    assert!(captured[2].head.starts_with(&format!(
        "GET /download/v0.2.0/{} HTTP/1.1",
        harness.expected_asset
    )));
    assert!(captured.iter().all(|request| request.body.is_empty()));
    Ok(())
}

#[test]
fn archive_checksum_mismatch_keeps_installed_bytes() -> TestResult {
    // Arrange
    let harness = ReleaseHarness::prepare(false)?;
    // Act
    let result = harness.run();
    joined(harness.worker)?;
    let installed = fs::read(harness.executable)?;
    // Assert
    assert!(
        matches!(result, Err(ApplicationError::UpdateFailed(reason)) if reason.contains("SHA-256 mismatch"))
    );
    assert_eq!(installed, b"old release");
    Ok(())
}

#[test]
fn exclusive_lifecycle_access_is_refused_while_update_holds_shared_access() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (first, exe) = updater(dir.path())?;
    let second = SelfUpdater::new(dir.path().join("cache"), version("0.1.0")?, exe)?;
    let mut exclusive = Ok(());
    // Act
    first.with_update_lock(&mut |_| {
        exclusive = second.with_exclusive_lifecycle(|| Ok(()));
        Ok(())
    })?;
    // Assert
    assert!(matches!(exclusive, Err(ApplicationError::UpdateFailed(_))));
    Ok(())
}

fn set_notice(updater: &SelfUpdater, text: &str) -> TestResult {
    let version = version(text)?;
    updater.with_update_lock(&mut |ops| {
        let mut state: UpdateState = ops.load_update_state()?;
        state.record_available(&version);
        ops.save_update_state(&state)
    })?;
    Ok(())
}

#[test]
fn replacement_rechecks_checksum_after_smoke_execution() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (updater, executable) = updater(dir.path())?;
    let current_version = updater.current_version();
    let new_version = version("0.2.0")?;
    let target = updater
        .current_target()
        .ok_or("Platform has no release target")?;
    let archive_bytes = archive()?;
    let smoke = SmokeCheckRequest {
        expected_version: new_version,
        target,
        archive_bytes: archive_bytes.clone(),
    };
    let request = UpdateInstallRequest {
        current_version,
        new_version,
        target,
        archive_bytes,
        expected_sha256: "0".repeat(64),
        smoke_checked_version: new_version,
    };
    // Act
    let result = updater.with_update_lock(&mut |ops| {
        ops.smoke_check_archive(&smoke)?;
        ops.replace_verified_binary(&request)
    });
    let installed = fs::read(executable)?;
    // Assert
    assert!(
        matches!(result, Err(ApplicationError::UpdateFailed(reason)) if reason.contains("SHA-256 mismatch"))
    );
    assert_eq!(installed, b"old release");
    Ok(())
}

#[test]
fn repeated_session_notice_claim_cannot_consume_a_later_notice() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (updater, _) = updater(dir.path())?;
    set_notice(&updater, "0.2.0")?;
    // Act
    let initial = updater.claim_pending_notice("session-start-1")?;
    set_notice(&updater, "0.3.0")?;
    let repeated = updater.claim_pending_notice("session-start-1")?;
    let fresh = updater.claim_pending_notice("session-start-2")?;
    // Assert
    assert_eq!(
        (initial, repeated, fresh),
        (
            Some(Event::Available {
                version: "0.2.0".into()
            }),
            None,
            Some(Event::Available {
                version: "0.3.0".into()
            }),
        )
    );
    Ok(())
}

#[test]
fn busy_update_lock_returns_none_without_consuming_pending_notice() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (updater, _) = updater(dir.path())?;
    set_notice(&updater, "0.4.0")?;
    let mut busy_result = None;
    // Act
    updater.with_update_lock(&mut |_| {
        busy_result = Some(updater.claim_pending_notice("session-busy")?);
        Ok(())
    })?;
    let after_unlock = updater.claim_pending_notice("session-busy")?;
    // Assert
    assert_eq!(busy_result, Some(None));
    assert_eq!(
        after_unlock,
        Some(Event::Available {
            version: "0.4.0".into()
        })
    );
    Ok(())
}
