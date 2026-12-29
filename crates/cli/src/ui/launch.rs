use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use skill_issue_adapters::clock::SystemClock;
use skill_issue_application::ports::ClockPort;
use subtle::ConstantTimeEq;

use crate::output::{Failure, diagnostic, write, write_json};

use super::http::{Request, Response};

pub(super) fn token() -> Result<String, Failure> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| Failure::unavailable("Operating system entropy unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

struct Bootstrap {
    value: String,
    expires: Instant,
}

pub(super) struct Credentials {
    ipc: String,
    browser: String,
    bootstrap: Mutex<Option<Bootstrap>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    capability: String,
}

impl Credentials {
    pub fn new(open: bool) -> Result<Self, Failure> {
        let bootstrap = if open {
            Some(Bootstrap {
                value: token()?,
                expires: Instant::now() + Duration::from_secs(30),
            })
        } else {
            None
        };
        Ok(Self {
            ipc: token()?,
            browser: token()?,
            bootstrap: Mutex::new(bootstrap),
        })
    }

    pub fn authorizes(&self, authorization: Option<&str>) -> bool {
        let Some(value) = authorization.and_then(|header| header.strip_prefix("Bearer ")) else {
            return false;
        };
        (value.as_bytes().ct_eq(self.ipc.as_bytes())
            | value.as_bytes().ct_eq(self.browser.as_bytes()))
        .into()
    }

    pub fn exchange(&self, request: &Request) -> Response {
        if request.method != "POST" {
            return Response::problem(405, "METHOD_NOT_ALLOWED", "Bootstrap requires POST");
        }
        let input: Exchange = match request.json() {
            Ok(value) => value,
            Err(error) => return Response::error(400, error),
        };
        let Ok(mut state) = self.bootstrap.lock() else {
            return Response::problem(500, "INTERNAL_ERROR", "Bootstrap unavailable");
        };
        if !state.as_ref().is_some_and(|capability| {
            let valid: bool = capability
                .value
                .as_bytes()
                .ct_eq(input.capability.as_bytes())
                .into();
            valid && Instant::now() < capability.expires
        }) {
            return Response::problem(
                401,
                "UNAUTHORIZED",
                "Bootstrap capability is invalid or expired",
            );
        }
        state.take();
        Response::json(200, json!({"token": self.browser}))
    }

    pub fn open_browser(&self, origin: &str) -> Result<(), Failure> {
        let state = self
            .bootstrap
            .lock()
            .map_err(|_| Failure::unavailable("Bootstrap unavailable"))?;
        let Some(bootstrap) = state.as_ref() else {
            return Ok(());
        };
        browser_command(&format!("{origin}/#bootstrap={}", bootstrap.value))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
}

fn browser_command(url: &str) -> Command {
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut cmd = Command::new("rundll32.exe");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut cmd = Command::new("xdg-open");
    cmd.arg(url);
    cmd
}

pub(super) struct Discovery {
    path: PathBuf,
    _lock: File,
}

impl Discovery {
    pub fn publish(
        cache: &Path,
        url: &str,
        creds: &Credentials,
        port: u16,
    ) -> Result<Self, Failure> {
        fs::create_dir_all(cache)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(cache.join("ui-session.lock"))?;
        lock.try_lock()
            .map_err(|_| Failure::unavailable("A dashboard is already using this cache"))?;
        let path = cache.join("ui-session.json");
        let document = json!({
            "url":url, "pid":process::id(), "port":port, "token":creds.ipc, "started_at_ms":SystemClock.now_ms(),
        });
        let mut temp = tempfile::NamedTempFile::new_in(cache)?;
        restrict_permissions(temp.as_file(), temp.path())?;
        temp.write_all(document.to_string().as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(&path)
            .map_err(|error| Failure::from(error.error))?;
        Ok(Self { path, _lock: lock })
    }

    pub fn announce(&self, url: &str, json_ready: bool) -> Result<(), Failure> {
        let output = io::stdout().lock();
        if json_ready {
            write_json(
                output,
                &json!({
                    "schema_version":"1","url":url,"pid":process::id(),"token_file":self.path,
                }),
            )?;
        } else {
            write(output, &format!("{url}\n"))?;
        }
        Ok(())
    }

    pub fn close(self) -> Result<(), Failure> {
        self.remove().map_err(Failure::from)
    }

    fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if self.remove().is_err() {
            diagnostic("skill-issue: could not remove dashboard discovery file");
        }
    }
}

#[cfg(unix)]
fn restrict_permissions(file: &File, _: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(windows)]
fn restrict_permissions(_: &File, path: &Path) -> io::Result<()> {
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
