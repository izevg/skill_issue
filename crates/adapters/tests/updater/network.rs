use std::path::Path;

use skill_issue_adapters::update::SelfUpdater;
use skill_issue_application::{ApplicationError, ports::UpdatePort};
use skill_issue_domain::update::Version;

use super::{RELEASE, TestResult, joined, serve, server, updater, version};

#[test]
fn test_update_origin_rejects_https_names_and_query_parameters() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let current = version("0.1.0")?;
    let (_, file) = updater(dir.path())?;
    let invalid = [
        "https://127.0.0.1:88",
        "http://localhost:88",
        "http://127.0.0.1:88?other=true",
    ];
    // Act
    let results = invalid.map(|base| {
        SelfUpdater::new(dir.path(), current, &file)
            .and_then(|updater| updater.with_test_base(base))
    });
    // Assert
    let expected = ApplicationError::UpdateFailed(
        "Update test endpoint must be a literal HTTP loopback origin".into(),
    );
    assert!(
        results
            .into_iter()
            .all(|result| result.err() == Some(expected.clone()))
    );
    Ok(())
}

fn checked_release(
    dir: &Path,
    body: Vec<u8>,
) -> TestResult<Result<Option<Version>, ApplicationError>> {
    let (updater, _) = updater(dir)?;
    let (addr, worker) = server(move |listener| serve(&listener, &body))?;
    let updater = updater.with_test_base(&format!("http://{addr}"))?;
    let mut version = None;
    let result = updater.with_update_lock(&mut |ops| {
        version = Some(ops.fetch_latest_release()?);
        Ok(())
    });
    joined(worker).map_err(|error| format!("Latest release fixture failed: {error}"))?;
    Ok(result.map(|()| version))
}

#[test]
fn latest_release_excludes_drafts_and_prereleases_independently() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let draft = br#"{"tag_name":"v0.2.0","draft":true,"prerelease":false}"#.to_vec();
    let prerelease = br#"{"tag_name":"v0.2.0","draft":false,"prerelease":true}"#.to_vec();
    // Act
    let results = [
        checked_release(dir.path(), draft)?,
        checked_release(dir.path(), prerelease)?,
    ];
    // Assert
    let expected = Err(ApplicationError::UpdateFailed(
        "Latest release is a draft or prerelease".into(),
    ));
    assert_eq!(results, [expected.clone(), expected]);
    Ok(())
}

#[test]
fn release_manifest_allows_responses_larger_than_two_kibibytes() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let mut manifest = RELEASE.to_vec();
    manifest.resize(64 * 1024, b' ');
    let expected = version("0.2.0")?;
    // Act
    let result = checked_release(dir.path(), manifest)?;
    // Assert
    assert_eq!(result?, Some(expected));
    Ok(())
}

#[test]
fn fixed_archive_download_allows_an_asset_over_one_mibibyte() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (updater, _) = updater(dir.path())?;
    let target = updater
        .current_target()
        .ok_or("Platform has no release target")?;
    let release = version("0.2.0")?;
    let bytes = vec![42; 2 * 1024 * 1024];
    let served = bytes.clone();
    let (addr, worker) = server(move |listener| serve(&listener, &served))?;
    let updater = updater.with_test_base(&format!("http://{addr}"))?;
    let mut download = Vec::new();
    // Act
    updater.with_update_lock(&mut |ops| {
        download = ops.fetch_archive(&release, target)?;
        Ok(())
    })?;
    joined(worker)?;
    // Assert
    assert_eq!(download, bytes);
    Ok(())
}
