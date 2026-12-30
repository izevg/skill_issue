mod api;
mod http;
mod launch;

use std::{
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    args::Ui,
    commands::ui_installer,
    output::{Carrier, Failure, diagnostic},
    runtime::{Local, Runtime},
};

use self::{
    http::{Request, Response},
    launch::{Credentials, Discovery, open_browser},
};

struct Server {
    runtime: Runtime,
    credentials: Credentials,
    authority: String,
    origin: String,
    shutdown: Arc<AtomicBool>,
    operations: api::Operations,
}

pub(crate) fn run(args: Ui) -> Result<(), Failure> {
    if let Some(result) = ui_installer(&args)? {
        return Carrier::Human.emit(result);
    }
    let (server, listener, discovery) = bind(&args)?;
    let handoff = server.credentials.handoff(&server.origin)?;
    discovery.announce(
        &server.origin,
        handoff.as_ref().filter(|_| !args.json_ready),
    )?;
    if let Some(handoff) = &handoff
        && args.open
        && open_browser(&handoff.url).is_err()
    {
        let message = if args.json_ready {
            "skill-issue: could not open browser"
        } else {
            "skill-issue: could not open browser; use the printed handoff URL"
        };
        diagnostic(message);
    }
    serve(&Arc::new(server), listener).and(discovery.close())
}

fn bind(args: &Ui) -> Result<(Server, TcpListener, Discovery), Failure> {
    let runtime = open_runtime()?;
    let (listener, address) = listen(args.port)?;
    let authority = address.to_string();
    let origin = format!("http://{authority}");
    let credentials = Credentials::new(args.open, args.json_ready)?;
    let shutdown = shutdown_signal()?;
    let isolated = args.port == 0 && args.json_ready;
    let discovery = Discovery::publish(
        &runtime.local.paths.cache_dir,
        &origin,
        &credentials,
        address.port(),
        isolated,
    )?;
    let operations = api::Operations::new(&runtime, isolated)?;
    let server = Server {
        runtime,
        credentials,
        authority,
        origin,
        shutdown,
        operations,
    };
    Ok((server, listener, discovery))
}

fn listen(port: u16) -> io::Result<(TcpListener, SocketAddr)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    Ok((listener, address))
}

fn open_runtime() -> Result<Runtime, Failure> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Runtime::open(Local::gated()?) {
            // Concurrent first launches can contend while SQLite switches to WAL.
            Err(error)
                if error.envelope["error"]["code"] == "STORE_BUSY" && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(30))
            }
            result => return result,
        }
    }
}

fn shutdown_signal() -> Result<Arc<AtomicBool>, Failure> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&shutdown);
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
        .map_err(|_| Failure::unavailable("Could not install dashboard shutdown handler"))?;
    Ok(shutdown)
}

fn serve(server: &Arc<Server>, listener: TcpListener) -> Result<(), Failure> {
    let active = Arc::new(AtomicUsize::new(0));
    let worker = Arc::clone(server);
    let operations = thread::Builder::new()
        .name("ui-operations".into())
        .spawn(move || api::work(&worker))?;
    let result = accept(server, listener, &active);
    server.shutdown.store(true, Ordering::Relaxed);
    let finished = operations
        .join()
        .map_err(|_| Failure::unavailable("Dashboard worker stopped unexpectedly"));
    result.and(finished.and_then(|work| work))
}

fn accept(
    server: &Arc<Server>,
    listener: TcpListener,
    active: &Arc<AtomicUsize>,
) -> Result<(), Failure> {
    while !server.shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((socket, _)) => spawn_client(server, socket, active)?,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(30))
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

struct ConnectionSlot(Arc<AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn spawn_client(
    server: &Arc<Server>,
    socket: TcpStream,
    active: &Arc<AtomicUsize>,
) -> Result<(), Failure> {
    if active.load(Ordering::Relaxed) >= 32 {
        return Ok(());
    }
    active.fetch_add(1, Ordering::Relaxed);
    let slot = ConnectionSlot(Arc::clone(active));
    let server = Arc::clone(server);
    thread::Builder::new()
        .name("ui-http".into())
        .spawn(move || {
            let _slot = slot;
            if let Err(error) = handle(&server, socket)
                && !http::client_disconnected(&error)
            {
                diagnostic("skill-issue: dashboard connection failed");
            }
        })?;
    Ok(())
}

fn handle(server: &Server, mut stream: TcpStream) -> io::Result<()> {
    let read_timeout = Some(Duration::from_secs(3));
    let write_timeout = Some(Duration::from_secs(8));
    // A browser can establish a connection before sending its first request.
    // On BSD sockets the connection can inherit the listener's nonblocking mode.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(read_timeout)?;
    stream.set_write_timeout(write_timeout)?;
    let request = match Request::read(&mut stream) {
        Ok(value) => value,
        Err(failure) => return Response::error(400, failure).send(&mut stream),
    };
    if let Err(response) = request.validate_origin(&server.authority, &server.origin) {
        return response.send(&mut stream);
    }
    if let Some(response) = static_content(&request) {
        return response.send(&mut stream);
    }
    if request.path == "/bootstrap" {
        return server.credentials.exchange(&request).send(&mut stream);
    }
    if !server
        .credentials
        .authorizes(request.header("authorization"))
    {
        return Response::problem(401, "UNAUTHORIZED", "Bearer authorization is required")
            .send(&mut stream);
    }
    api::handle(server, request, stream)
}

const HTML_MIME: &str = "text/html; charset=utf-8";
const JS_MIME: &str = "text/javascript; charset=utf-8";
const CSS_MIME: &str = "text/css; charset=utf-8";
const SVG_MIME: &str = "image/svg+xml";

const STATIC_ASSETS: &[(&str, &str, &[u8])] = &[
    ("/", HTML_MIME, include_bytes!("assets/index.html")),
    ("/app.js", JS_MIME, include_bytes!("assets/app.js")),
    (
        "/dashboard.js",
        JS_MIME,
        include_bytes!("assets/dashboard.js"),
    ),
    ("/app.css", CSS_MIME, include_bytes!("assets/app.css")),
    (
        "/views/chrome.js",
        JS_MIME,
        include_bytes!("assets/views/chrome.js"),
    ),
    (
        "/views/library.js",
        JS_MIME,
        include_bytes!("assets/views/library.js"),
    ),
    (
        "/views/governance/audit.js",
        JS_MIME,
        include_bytes!("assets/views/governance/audit.js"),
    ),
    (
        "/views/governance/facets.js",
        JS_MIME,
        include_bytes!("assets/views/governance/facets.js"),
    ),
    (
        "/views/repair/keywords.js",
        JS_MIME,
        include_bytes!("assets/views/repair/keywords.js"),
    ),
    (
        "/views/operations.js",
        JS_MIME,
        include_bytes!("assets/views/operations.js"),
    ),
    (
        "/views/metrics/format.js",
        JS_MIME,
        include_bytes!("assets/views/metrics/format.js"),
    ),
    (
        "/views/metrics/ring.js",
        JS_MIME,
        include_bytes!("assets/views/metrics/ring.js"),
    ),
    (
        "/views/metrics/visuals.css",
        CSS_MIME,
        include_bytes!("assets/views/metrics/visuals.css"),
    ),
    (
        "/views/panels.css",
        CSS_MIME,
        include_bytes!("assets/views/panels.css"),
    ),
    (
        "/favicon.svg",
        SVG_MIME,
        include_bytes!("../../../../docs/assets/icon.svg"),
    ),
    (
        "/banner.svg",
        SVG_MIME,
        include_bytes!("../../../../docs/assets/banner.svg"),
    ),
];

fn static_content(request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let &(_, mime, bytes) = STATIC_ASSETS
        .iter()
        .find(|(path, _, _)| *path == request.path)?;
    Some(Response {
        status: 200,
        mime,
        body: bytes.to_vec(),
    })
}
