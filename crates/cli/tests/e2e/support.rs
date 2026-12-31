#[cfg(unix)]
use std::process::{Child, ExitStatus};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;
use tempfile::TempDir;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) struct Sandbox {
    root: TempDir,
    project: PathBuf,
}

impl Sandbox {
    pub fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("worktree");
        fs::create_dir(&project)?;
        Ok(Self { root, project })
    }

    pub fn path(&self) -> &Path {
        self.root.path()
    }
    pub fn project(&self) -> &Path {
        &self.project
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_skill-issue"));
        cmd.env_clear()
            .current_dir(&self.project)
            .env("HOME", self.path())
            .env("USERPROFILE", self.path())
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env("APPDATA", self.path().join("config"))
            .env("LOCALAPPDATA", self.path().join("data"))
            .env("SKILL_ISSUE_DB", self.path().join("data/state.db"))
            .env("SKILL_ISSUE_DATA_DIR", self.path().join("data"))
            .env(
                "SKILL_ISSUE_CACHE_DIR",
                self.path().join("cache/skill-issue"),
            )
            .env("SKILL_ISSUE_NO_UPDATE", "1")
            .env("SYSTEMONE_MODEL_URL", "http://127.0.0.1:1")
            .env("SYSTEMONE_MODEL_PIN", "fixture@1.0.0");
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    }

    pub fn run(&self, args: &[&str]) -> TestResult<Output> {
        Ok(self.command().args(args).output()?)
    }

    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>) -> TestResult<PathBuf> {
        let file = self.path().join(path);
        fs::create_dir_all(file.parent().ok_or("fixture parent")?)?;
        fs::write(&file, bytes)?;
        Ok(file)
    }

    pub fn skill(&self) -> TestResult {
        self.write(".agents/skills/pdf-extract/SKILL.md",
            "---\nname: pdf-extract\ndescription: Extract PDF tables into CSV.\nkeywords: [pdf, tables]\n---\n\n# Extract PDF tables\n")?;
        self.write(
            ".agents/skills/pdf-extract/references/format.md",
            "# CSV\nUse commas.\n",
        )?;
        Ok(())
    }
}

pub(crate) fn json_response(output: &Output) -> TestResult<Value> {
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub(crate) fn run_input(mut command: Command, input: &[u8]) -> TestResult<Output> {
    let mut process = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = process.stdin.take().ok_or("attach to child stdin")?;
    stdin.write_all(input)?;
    drop(stdin);
    Ok(process.wait_with_output()?)
}

pub(crate) fn loopback_probe() -> TestResult<(String, thread::JoinHandle<io::Result<String>>)> {
    loopback_response(
        "200 OK",
        br#"{"answers":{"s0":{"type":"noul","noul":0.8}}}"#,
    )
}

pub(crate) fn loopback_response(
    status: &'static str,
    body: &'static [u8],
) -> TestResult<(String, thread::JoinHandle<io::Result<String>>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let url = format!("http://{}/api/v1/decisions", listener.local_addr()?);
    let server = thread::spawn(move || {
        let socket = accept_probe(&listener)?;
        answer_probe(socket, status, body)
    });
    Ok((url, server))
}

fn accept_probe(listener: &TcpListener) -> io::Result<TcpStream> {
    let deadline = Instant::now() + Duration::from_secs(4);
    listener.set_nonblocking(true)?;
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false)?;
                socket.set_read_timeout(Some(Duration::from_secs(4)))?;
                socket.set_write_timeout(Some(Duration::from_secs(4)))?;
                return Ok(socket);
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "missing loopback request",
    ))
}

pub(crate) type ScoringKey = (String, Vec<String>);

fn scoring_key(body: &[u8]) -> io::Result<ScoringKey> {
    let wire: Value = serde_json::from_slice(body)?;
    let prompt = wire["state"]
        .as_str()
        .and_then(|s| s.strip_prefix("CURRENT REQUEST:\n"))
        .ok_or_else(|| io::Error::other("missing prompt"))?;
    let questions = wire["questions"]
        .as_object()
        .ok_or_else(|| io::Error::other("missing questions"))?;
    let names = questions
        .values()
        .map(|q| {
            q["instructions"]
                .as_str()
                .and_then(|s| s.split('`').nth(1))
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("missing candidate"))
        })
        .collect::<io::Result<_>>()?;
    Ok((prompt.to_owned(), names))
}

pub(crate) fn loopback_scores(
    mut replies: std::collections::BTreeMap<ScoringKey, Vec<u8>>,
) -> TestResult<(String, thread::JoinHandle<io::Result<Vec<ScoringKey>>>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let url = format!("http://{}/api/v1/decisions", listener.local_addr()?);
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        while !replies.is_empty() {
            let mut socket = accept_probe(&listener)?;
            let (_, body) = read_probe(&mut socket)?;
            let key = scoring_key(&body)?;
            let reply = replies
                .remove(&key)
                .ok_or_else(|| io::Error::other(format!("unexpected request {key:?}")))?;
            write_probe(&mut socket, "200 OK", &reply)?;
            requests.push(key);
        }
        Ok(requests)
    });
    Ok((url, server))
}

pub(crate) fn answer_probe(
    mut socket: TcpStream,
    status: &str,
    reply: &[u8],
) -> io::Result<String> {
    let (request, _) = read_probe(&mut socket)?;
    write_probe(&mut socket, status, reply)?;
    Ok(request)
}

fn read_probe(socket: &mut TcpStream) -> io::Result<(String, Vec<u8>)> {
    let mut reader = BufReader::new(socket);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let headers = reader
        .by_ref()
        .lines()
        .take_while(|line| line.as_ref().is_ok_and(|line| !line.is_empty()))
        .collect::<io::Result<Vec<_>>>()?;
    let length = headers
        .iter()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .ok_or_else(|| io::Error::other("Missing content length"))?;
    let size = length.1.trim().parse().map_err(io::Error::other)?;
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok((request, body))
}

fn write_probe(socket: &mut TcpStream, status: &str, reply: &[u8]) -> io::Result<()> {
    write!(
        socket,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.len()
    )?;
    socket.write_all(reply)
}

#[cfg(unix)]
pub(crate) struct Running(pub Child);

#[cfg(unix)]
impl Running {
    pub fn stop(&mut self) -> TestResult<ExitStatus> {
        let status = Command::new("kill")
            .args(["-TERM", &self.0.id().to_string()])
            .status()?;
        if !status.success() {
            return Err("Could not signal dashboard".into());
        }
        Ok(self.0.wait()?)
    }
}

#[cfg(unix)]
impl Drop for Running {
    fn drop(&mut self) {
        match self.0.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) => {
                if let Err(error) = self.0.kill().and_then(|()| self.0.wait().map(|_| ())) {
                    eprintln!("Dashboard cleanup failed: {error}");
                }
            }
            Err(error) => eprintln!("Dashboard process state unavailable: {error}"),
        }
    }
}
