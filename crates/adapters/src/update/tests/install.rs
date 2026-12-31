use zip::write::SimpleFileOptions;

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn append_tar_file(tar: &mut tar::Builder<impl Write>, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o755);
    tar.append_data(&mut header, name, bytes)
}

#[test]
fn tar_only_extracts_the_named_regular_file_after_other_entries() -> TestResult {
    // Arrange
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(encoder);
    let mut directory = tar::Header::new_gnu();
    directory.set_entry_type(tar::EntryType::Directory);
    directory.set_size(0);
    tar.append_data(&mut directory, "empty/skill-issue", io::empty())?;
    append_tar_file(&mut tar, "other", &vec![0; 1_310_720])?;
    let payload = vec![b'a'; 1_310_720];
    append_tar_file(&mut tar, "release/skill-issue", &payload)?;
    let archive = tar.into_inner()?.finish()?;
    // Act
    let image = extract(&archive, Target::LinuxX64)?;
    // Assert
    assert_eq!(image, payload);
    Ok(())
}

#[test]
fn zip_only_extracts_the_named_regular_file() -> TestResult {
    // Arrange
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    zip.add_directory("dir/skill-issue.exe/", options)?;
    zip.add_symlink("link/skill-issue.exe", "not-the-release.exe", options)?;
    zip.start_file("bin/another.exe", options)?;
    zip.write_all(b"unrelated")?;
    zip.start_file("bin/skill-issue.exe", options)?;
    zip.write_all(b"checked executable")?;
    let archive = zip.finish()?.into_inner();
    // Act
    let image = extract(&archive, Target::WindowsX64)?;
    // Assert
    assert_eq!(image, b"checked executable");
    Ok(())
}

#[test]
fn executable_read_includes_the_last_allowed_byte_and_rejects_extra_bytes() -> TestResult {
    // Arrange
    let limit = 4;
    let samples = [b"".as_slice(), b"abcd", b"abcde"];
    // Act
    let outcomes = samples.map(|input| {
        let mut destination = None;
        single_binary(&mut destination, input, limit).map(|()| destination)
    });
    // Assert
    let [empty, boundary, oversized] = outcomes;
    assert!(matches!(empty, Err(ApplicationError::UpdateFailed(_))));
    assert_eq!(boundary?.as_deref(), Some(b"abcd".as_slice()));
    assert!(matches!(oversized, Err(ApplicationError::UpdateFailed(_))));
    Ok(())
}

#[test]
fn version_polling_enforces_both_time_and_output_budgets() {
    // Arrange
    let start = Instant::now();
    let deadline = start + Duration::from_secs(1);
    let cases = [(start, 256), (start, 257), (deadline, 0), (start, 255)];
    // Act
    let exhausted = cases.map(|(now, output)| version_budget_exhausted(now, deadline, output));
    // Assert
    assert_eq!(exhausted, [false, true, true, false]);
}

#[cfg(unix)]
#[test]
fn smoke_rejects_wrong_versions_and_unsuccessful_processes() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let version = super::super::tests::version("1.2.3")?;
    let wrong = b"#!/bin/sh\nprintf 'skill-issue 1.2.4\\n'\n";
    let failed = b"#!/bin/sh\nprintf 'skill-issue 1.2.3\\n'\nexit 1\n";
    // Act
    let results = [wrong.as_slice(), failed]
        .map(|script| smoke(dir.path(), script, Target::LinuxX64, version));
    // Assert
    assert!(results.into_iter().all(|result| matches!(result,
        Err(ApplicationError::UpdateFailed(reason)) if reason == "Executable version smoke check failed")));
    Ok(())
}

#[cfg(unix)]
#[test]
fn staged_release_is_owner_executable_only() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("skill-issue");
    // Act
    write_executable(&path, b"release")?;
    let mode = fs::metadata(path)?.permissions().mode();
    // Assert
    assert_eq!(mode & 0o777, 0o700);
    Ok(())
}
