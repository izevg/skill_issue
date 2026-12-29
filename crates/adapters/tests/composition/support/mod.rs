use std::{
    error::Error,
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc,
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

pub struct LoopbackServer {
    pub endpoint: SystemOneEndpointConfig,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LoopbackServer {
    pub fn start(expected: usize, handler: HandlerFn) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let cnt_bg = Arc::clone(&count);
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut workers = Vec::new();
            let mut seq = 0_usize;
            while seq < expected && !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let handler = Arc::clone(&handler);
                        let cnt = Arc::clone(&cnt_bg);
                        workers.push(thread::spawn(move || {
                            serve_one(stream, seq, &handler, &cnt)
                        }));
                        seq += 1;
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                if w.join().is_err() {
                    break;
                }
            }
        });
        let url = format!("http://{addr}");
        let endpoint = SystemOneEndpointConfig::validate_new(&url, "systemone-2026-10", None)?;
        Ok(Self {
            endpoint,
            count,
            stop,
            handle: Some(handle),
        })
    }

    pub fn finish(mut self) -> TestResult<usize> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.join().map_err(|_| "Loopback server panicked")?;
        }
        Ok(self.count.load(Ordering::SeqCst))
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

fn parse_content_length(head: &str) -> usize {
    for line in head.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
            && let Ok(len) = v.trim().parse::<usize>()
        {
            return len;
        }
    }
    0
}

fn read_http_body(stream: &mut TcpStream) -> Option<String> {
    if stream.set_nonblocking(false).is_err()
        || stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .is_err()
    {
        return None;
    }
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let mut header_end = None;
    let mut content_len = 0_usize;
    loop {
        let Ok(n) = stream.read(&mut chunk) else {
            return None;
        };
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            content_len = parse_content_length(&String::from_utf8_lossy(&buf[..pos]));
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_len
        {
            return Some(String::from_utf8_lossy(&buf[end..end + content_len]).into_owned());
        }
    }
}

fn serve_one(mut stream: TcpStream, seq: usize, handler: &HandlerFn, cnt: &Arc<AtomicUsize>) {
    let Some(body) = read_http_body(&mut stream) else {
        return;
    };
    cnt.fetch_add(1, Ordering::SeqCst);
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
    if stream.write_all(raw.as_bytes()).is_ok() {
        drop(stream.flush());
    }
}
