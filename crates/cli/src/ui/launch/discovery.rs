use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{self, Command},
};

use serde_json::json;
use skill_issue_adapters::clock::SystemClock;
use skill_issue_application::ports::ClockPort;

use crate::output::{Failure, diagnostic, write, write_json};

use super::{Credentials, Handoff, token};

#[cfg(windows)]
use self::{
    process_id_windows as process_id, restrict_permissions_windows as restrict_permissions,
};

#[cfg(test)]
#[path = "discovery/tests.rs"]
mod tests;

pub(in crate::ui) fn lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

pub(in crate::ui) struct Discovery {
    path: PathBuf,
    _lock: Option<File>,
}

impl Discovery {
    pub fn publish(
        cache: &Path,
        url: &str,
        creds: &Credentials,
        port: u16,
        isolated: bool,
    ) -> Result<Self, Failure> {
        fs::create_dir_all(cache)?;
        let (directory, name, lock) = reserve_path(cache, isolated)?;
        let path = directory.join(name);
        let document = json!({
            "url":url, "pid":process::id(), "port":port, "token":creds.ipc, "started_at_ms":SystemClock.now_ms(),
        });
        let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
        restrict_permissions(temp.as_file(), temp.path())?;
        temp.write_all(document.to_string().as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(&path)
            .map_err(|error| Failure::from(error.error))?;
        Ok(Self { path, _lock: lock })
    }

    pub fn announce(
        &self,
        output: impl Write,
        url: &str,
        handoff: Option<&Handoff>,
    ) -> Result<(), Failure> {
        if let Some(handoff) = handoff {
            write(
                output,
                &format!(
                    "{url}\nBrowser handoff URL: {}\nBootstrap capability: {}\n",
                    handoff.url, handoff.capability,
                ),
            )?;
        } else {
            write_json(
                output,
                &json!({
                    "schema_version":"1","url":url,"pid":process::id(),"token_file":self.path,
                }),
            )?;
        }
        Ok(())
    }

    pub fn close(self) -> Result<(), Failure> {
        remove(&self.path).map_err(Failure::from)
    }
}

fn reserve_path(cache: &Path, isolated: bool) -> Result<(PathBuf, String, Option<File>), Failure> {
    if isolated {
        let directory = cache.join("ui-sessions");
        fs::create_dir_all(&directory)?;
        prune_stale(&directory)?;
        let name = format!("ui-session-{}-{}.json", process::id(), token()?);
        return Ok((directory, name, None));
    }
    let lock = lock_file(&cache.join("ui-session.lock"))?;
    lock.try_lock()
        .map_err(|_| Failure::unavailable("A dashboard is already using this cache"))?;
    Ok((cache.to_owned(), "ui-session.json".into(), Some(lock)))
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if remove(&self.path).is_err() {
            diagnostic("skill-issue: could not remove dashboard discovery file");
        }
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn prune_stale(directory: &Path) -> io::Result<()> {
    let candidates = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    if candidates.is_empty() {
        return Ok(());
    }
    // Take the process snapshot after listing files so new launches cannot be mistaken for stale.
    let live = live_pids()?;
    for path in candidates {
        if let Some(pid) = session_pid(&path)
            && let Ok(pid) = pid.parse::<u32>()
            && !live.contains(&pid)
        {
            remove(&path)?;
        }
    }
    Ok(())
}

fn session_pid(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let (pid, nonce) = name
        .strip_prefix("ui-session-")?
        .strip_suffix(".json")?
        .split_once('-')?;
    (nonce.len() == 43
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then_some(pid)
}

fn live_pids() -> io::Result<BTreeSet<u32>> {
    #[cfg(unix)]
    let output = Command::new("ps").args(["-ax", "-o", "pid="]).output()?;
    #[cfg(windows)]
    let output = Command::new("tasklist.exe")
        .args(["/fo", "csv", "/nh"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("Could not enumerate live processes"));
    }
    let pids: BTreeSet<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(process_id)
        .collect::<io::Result<_>>()?;
    if !pids.contains(&process::id()) {
        return Err(io::Error::other("Live process list omitted this dashboard"));
    }
    Ok(pids)
}

#[cfg(unix)]
fn process_id(line: &str) -> io::Result<u32> {
    line.trim().parse().map_err(io::Error::other)
}

#[cfg(windows)]
fn process_id_windows(line: &str) -> io::Result<u32> {
    line.split("\",\"")
        .nth(1)
        .ok_or_else(|| io::Error::other("Missing process ID"))?
        .trim_matches('"')
        .parse()
        .map_err(io::Error::other)
}

#[cfg(unix)]
fn restrict_permissions(file: &File, _: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(windows)]
fn restrict_permissions_windows(_: &File, path: &Path) -> io::Result<()> {
    use std::process::Stdio;

    let identity = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()?;
    let csv = std::str::from_utf8(&identity.stdout).map_err(io::Error::other)?;
    let sid = csv
        .trim()
        .rsplit(',')
        .next()
        .map(|value| value.trim_matches('"'))
        .filter(|value| {
            value.starts_with("S-1-") && value[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
        })
        .ok_or_else(|| io::Error::other("Could not identify dashboard operator"))?;
    let acl = Command::new("icacls.exe")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("*{sid}:F")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !identity.status.success() || !acl.success() {
        return Err(io::Error::other(
            "Could not make dashboard discovery file private",
        ));
    }
    Ok(())
}
