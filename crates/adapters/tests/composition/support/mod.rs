pub mod sync;

use std::{
    error::Error,
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use skill_issue_adapters::config::CentralConfig;
use skill_issue_application::{
    ApplicationError,
    ports::{ClockPort, ConfigPort, EndpointPrivacyPolicy, GlobalConfig, SystemOneEndpointConfig},
};
use skill_issue_domain::governor::ProjectInvocationOverride;

pub use sync::BoundedBarrier;

pub type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

pub struct SharedClock(AtomicU64);

impl SharedClock {
    pub fn new(ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(ms)))
    }
    pub fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl ClockPort for SharedClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub struct TestConfig {
    pub central: CentralConfig,
    pub endpoint: Result<SystemOneEndpointConfig, ApplicationError>,
    pub scorer_enabled: bool,
    pub cache_ttl_ms: u64,
    pub debounce_ms: u64,
}

impl TestConfig {
    pub fn new(dir: &Path, endpoint: SystemOneEndpointConfig) -> Self {
        Self {
            central: CentralConfig::new(dir.join("config.toml")),
            endpoint: Ok(endpoint),
            scorer_enabled: true,
            cache_ttl_ms: 300_000,
            debounce_ms: 1_500,
        }
    }
}

impl ConfigPort for TestConfig {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        let mut cfg = self.central.load_global_config()?;
        cfg.scorer_enabled = self.scorer_enabled;
        cfg.invocation.cache_ttl_ms = self.cache_ttl_ms;
        cfg.invocation.debounce_ms = self.debounce_ms;
        Ok(cfg)
    }

    fn load_project_override(
        &self,
        project: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        self.central.load_project_override(project)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        self.endpoint.clone()
    }

    fn load_endpoint_privacy(
        &self,
        endpoint: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        self.central.load_endpoint_privacy(endpoint)
    }
}

pub struct HttpReply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl HttpReply {
    pub fn ok_json(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }
}

type HandlerFn = Arc<dyn Fn(usize, &str) -> HttpReply + Send + Sync>;

struct ServerShared {
    count: AtomicUsize,
    active_workers: AtomicUsize,
    stop: AtomicBool,
    errors: Mutex<Vec<String>>,
}

impl ServerShared {
    fn record_error(&self, message: String) {
        let mut guard = self.errors.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(message);
    }
}

pub struct LoopbackServer {
    pub endpoint: SystemOneEndpointConfig,
    shared: Arc<ServerShared>,
    handle: Option<JoinHandle<()>>,
}

impl LoopbackServer {
    /// Starts an unbounded loopback HTTP server that keeps accepting requests until `finish()`
    /// or `Drop`, capturing every extra request and propagating transport/worker errors (`R17`/`R18`).
    pub fn start(handler: HandlerFn) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(ServerShared {
            count: AtomicUsize::new(0),
            active_workers: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            errors: Mutex::new(Vec::new()),
        });
        let bg = Arc::clone(&shared);
        let handle = thread::spawn(move || accept_loop(listener, handler, bg));
        let url = format!("http://{addr}");
        let endpoint = SystemOneEndpointConfig::validate_new(&url, "systemone-2026-10", None)?;
        Ok(Self {
            endpoint,
            shared,
            handle: Some(handle),
        })
    }

    pub fn finish(mut self) -> TestResult<usize> {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.join().map_err(|_| "Loopback server panicked")?;
        }
        let remaining = self.shared.active_workers.load(Ordering::SeqCst);
        if remaining != 0 {
            return Err(format!("Loopback server leaked {remaining} worker thread(s)").into());
        }
        let errors = self
            .shared
            .errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !errors.is_empty() {
            return Err(format!("Loopback server errors: {}", errors.join("; ")).into());
        }
        Ok(self.shared.count.load(Ordering::SeqCst))
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

fn accept_loop(listener: TcpListener, handler: HandlerFn, shared: Arc<ServerShared>) {
    let mut workers = Vec::new();
    let mut seq = 0_usize;
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let h = Arc::clone(&handler);
                let s = Arc::clone(&shared);
                s.active_workers.fetch_add(1, Ordering::SeqCst);
                workers.push(thread::spawn(move || serve_one(stream, seq, &h, &s)));
                seq += 1;
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(err) => {
                shared.record_error(format!("accept failed: {err}"));
                break;
            }
        }
    }
    for worker in workers {
        if worker.join().is_err() {
            shared.record_error("loopback worker panicked".into());
        }
    }
}

fn parse_content_length(head: &str) -> Result<usize, String> {
    for line in head.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            return v
                .trim()
                .parse::<usize>()
                .map_err(|err| format!("invalid Content-Length: {err}"));
        }
    }
    Ok(0)
}

fn read_http_body(stream: &mut TcpStream) -> Result<String, String> {
    stream
        .set_nonblocking(false)
        .map_err(|e| format!("set_nonblocking: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("set_read_timeout: {e}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("set_write_timeout: {e}"))?;
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let mut header_end = None;
    let mut content_len = 0_usize;
    loop {
        let n = stream.read(&mut chunk).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            return Err("unexpected EOF reading HTTP request".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            content_len = parse_content_length(&String::from_utf8_lossy(&buf[..pos]))?;
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_len
        {
            return Ok(String::from_utf8_lossy(&buf[end..end + content_len]).into_owned());
        }
    }
}

struct WorkerSlot<'a>(&'a AtomicUsize);

impl Drop for WorkerSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve_one(mut stream: TcpStream, seq: usize, handler: &HandlerFn, shared: &ServerShared) {
    let _slot = WorkerSlot(&shared.active_workers);
    let body = match read_http_body(&mut stream) {
        Ok(body) => body,
        Err(err) => {
            shared.record_error(format!("worker {seq} read failed: {err}"));
            return;
        }
    };
    shared.count.fetch_add(1, Ordering::SeqCst);
    let reply = handler(seq, &body);
    let mut raw = format!(
        "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (k, v) in reply.headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    raw.push_str("\r\n");
    raw.push_str(&reply.body);
    if let Err(err) = stream
        .write_all(raw.as_bytes())
        .and_then(|()| stream.flush())
    {
        shared.record_error(format!("worker {seq} write failed: {err}"));
    }
}
