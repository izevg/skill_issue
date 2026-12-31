mod discovery;
#[cfg(test)]
#[path = "launch/tests.rs"]
mod tests;

use std::{
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use subtle::ConstantTimeEq;

use crate::output::Failure;

pub(super) use discovery::Discovery;
pub(super) use discovery::lock_file;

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

pub(in crate::ui) struct Handoff {
    pub url: String,
    pub capability: String,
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
    pub fn new(open: bool, json_ready: bool) -> Result<Self, Failure> {
        let ttl = match (open, json_ready) {
            (true, _) => Some(Duration::from_secs(30)),
            (false, false) => Some(Duration::from_secs(120)),
            (false, true) => None,
        };
        #[cfg(debug_assertions)]
        let ttl = ttl.map(bootstrap_test_ttl);
        let bootstrap = ttl
            .map(|ttl| {
                Ok::<_, Failure>(Bootstrap {
                    value: token()?,
                    expires: Instant::now() + ttl,
                })
            })
            .transpose()?;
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

    pub fn authorizes_ipc(&self, authorization: Option<&str>) -> bool {
        let Some(value) = authorization.and_then(|header| header.strip_prefix("Bearer ")) else {
            return false;
        };
        value.as_bytes().ct_eq(self.ipc.as_bytes()).into()
    }

    pub fn mint_handoff(&self, origin: &str) -> Result<Handoff, Failure> {
        let capability = token()?;
        let mut state = self
            .bootstrap
            .lock()
            .map_err(|_| Failure::unavailable("Bootstrap unavailable"))?;
        *state = Some(Bootstrap {
            value: capability.clone(),
            expires: Instant::now() + Duration::from_secs(60),
        });
        Ok(Handoff {
            url: format!("{origin}/#bootstrap={capability}"),
            capability,
        })
    }

    pub fn exchange(&self, request: &Request) -> Response {
        self.exchange_at(request, Instant::now)
    }

    fn exchange_at(&self, request: &Request, now: impl FnOnce() -> Instant) -> Response {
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
            valid && now() < capability.expires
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

    pub fn handoff(&self, origin: &str) -> Result<Option<Handoff>, Failure> {
        let state = self
            .bootstrap
            .lock()
            .map_err(|_| Failure::unavailable("Bootstrap unavailable"))?;
        Ok(state.as_ref().map(|bootstrap| Handoff {
            url: format!("{origin}/#bootstrap={}", bootstrap.value),
            capability: bootstrap.value.clone(),
        }))
    }
}

#[cfg(debug_assertions)]
fn bootstrap_test_ttl(ttl: Duration) -> Duration {
    if let Ok(value) = std::env::var("SKILL_ISSUE_UI_TEST_BOOTSTRAP_TTL_MS")
        && let Ok(ms) = value.parse()
    {
        return ttl.min(Duration::from_millis(ms));
    }
    ttl
}

pub(super) fn open_browser(url: &str) -> Result<(), Failure> {
    browser_command(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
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
