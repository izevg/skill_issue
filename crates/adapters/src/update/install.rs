use std::{
    fs::{self, File, Permissions},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use flate2::read::GzDecoder;
use skill_issue_application::ApplicationError;
use skill_issue_domain::update::{ArchiveKind, Target, Version};

use super::failed;
use crate::files::sync_directory;

#[cfg(test)]
#[path = "tests/install.rs"]
mod tests;

const MAX_BINARY_BYTES: u64 = 96 * 1024 * 1024;
const MAX_EXPANDED_TAR: u64 = 192 * 1024 * 1024;

pub(super) fn extract(bytes: &[u8], target: Target) -> Result<Vec<u8>, ApplicationError> {
    let name = target.binary_name();
    let executable = match target.archive_kind() {
        ArchiveKind::TarGz => from_tar(bytes, name)?,
        ArchiveKind::Zip => from_zip(bytes, name)?,
    };
    executable.ok_or_else(|| failed(format!("Archive does not contain {name}")))
}

fn from_tar(bytes: &[u8], name: &str) -> Result<Option<Vec<u8>>, ApplicationError> {
    let mut tar = tar::Archive::new(GzDecoder::new(bytes).take(MAX_EXPANDED_TAR));
    let mut executable = None;
    for item in tar.entries().map_err(failed)? {
        let entry = item.map_err(failed)?;
        if entry.header().entry_type().is_file()
            && entry.path().map_err(failed)?.file_name() == Some(name.as_ref())
        {
            single_binary(&mut executable, entry, MAX_BINARY_BYTES)?;
        }
    }
    Ok(executable)
}

fn from_zip(bytes: &[u8], name: &str) -> Result<Option<Vec<u8>>, ApplicationError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(failed)?;
    let mut executable = None;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(failed)?;
        if entry.is_file()
            && Path::new(entry.name().map_err(failed)?.as_ref()).file_name() == Some(name.as_ref())
        {
            single_binary(&mut executable, entry, MAX_BINARY_BYTES)?;
        }
    }
    Ok(executable)
}

fn single_binary(
    executable: &mut Option<Vec<u8>>,
    reader: impl Read,
    limit: u64,
) -> Result<(), ApplicationError> {
    if executable.is_some() {
        return Err(failed("Archive has multiple executable entries"));
    }
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(failed("Archive executable has an invalid size"));
    }
    *executable = Some(bytes);
    Ok(())
}

pub(super) fn smoke(
    dir: &Path,
    bytes: &[u8],
    target: Target,
    version: Version,
) -> Result<(), ApplicationError> {
    let scratch = tempfile::tempdir_in(dir).map_err(failed)?;
    let binary = scratch.path().join(target.binary_name());
    write_executable(&binary, bytes)?;
    let mut stdout = tempfile::tempfile().map_err(failed)?;
    let mut child = version_command(&binary, &stdout)?;
    let status = wait_for_version(&mut child, &stdout)?;
    check_version(status, &mut stdout, version)
}

fn write_executable(binary: &Path, bytes: &[u8]) -> Result<(), ApplicationError> {
    let mut file = File::create_new(binary).map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    set_executable(&file).map_err(failed)?;
    file.sync_all().map_err(failed)
}

fn version_command(binary: &Path, stdout: &File) -> Result<Child, ApplicationError> {
    let output = stdout.try_clone().map_err(failed)?;
    Command::new(binary)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::from(output))
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)
}

fn wait_for_version(child: &mut Child, stdout: &File) -> Result<ExitStatus, ApplicationError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            return Ok(status);
        }
        if version_budget_exhausted(
            Instant::now(),
            deadline,
            stdout.metadata().map_err(failed)?.len(),
        ) {
            child.kill().map_err(failed)?;
            child.wait().map_err(failed)?;
            return Err(failed(
                "Version smoke check exceeded its time or output limit",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn version_budget_exhausted(now: Instant, deadline: Instant, output_bytes: u64) -> bool {
    now >= deadline || output_bytes > 256
}

fn check_version(
    status: ExitStatus,
    stdout: &mut File,
    version: Version,
) -> Result<(), ApplicationError> {
    stdout.seek(SeekFrom::Start(0)).map_err(failed)?;
    let mut text = String::new();
    stdout.take(257).read_to_string(&mut text).map_err(failed)?;
    if !status.success() || text.trim_end_matches(['\r', '\n']) != format!("skill-issue {version}")
    {
        return Err(failed("Executable version smoke check failed"));
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
use check_executable_metadata as set_executable;

#[cfg(not(unix))]
fn check_executable_metadata(file: &File) -> io::Result<()> {
    file.metadata().map(|_| ())
}

pub(super) fn replace(path: &Path, bytes: &[u8]) -> Result<(), ApplicationError> {
    let parent = path
        .parent()
        .ok_or_else(|| failed("Executable parent directory is missing"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(failed)?;
    staged.write_all(bytes).map_err(failed)?;
    let permissions: Permissions = fs::metadata(path).map_err(failed)?.permissions();
    staged
        .as_file()
        .set_permissions(permissions)
        .map_err(failed)?;
    staged.as_file().sync_all().map_err(failed)?;
    let staged = staged.into_temp_path();
    swap(path, &staged)?;
    sync_directory(parent).map_err(failed)
}

#[cfg(not(windows))]
fn swap(path: &Path, staged: &Path) -> Result<(), ApplicationError> {
    fs::rename(staged, path).map_err(failed)
}

#[cfg(windows)]
use swap_windows_executable as swap;

#[cfg(windows)]
fn swap_windows_executable(path: &Path, staged: &Path) -> Result<(), ApplicationError> {
    let old = path.with_extension("exe.old");
    match fs::remove_file(&old) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    fs::rename(path, &old).map_err(failed)?;
    if let Err(error) = fs::rename(staged, path) {
        fs::rename(&old, path)
            .map_err(|restore| failed(format!("{error}; rollback failed: {restore}")))?;
        return Err(failed(error));
    }
    Ok(())
}
