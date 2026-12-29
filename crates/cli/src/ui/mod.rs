mod api;
mod http;
mod launch;

use std::{
    io,
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use crate::{
    args::Ui,
    commands::ui_installer,
    output::{Carrier, Failure, diagnostic},
    runtime::{Local, Runtime},
};

use self::{
    http::{Request, Response},
    launch::{Credentials, Discovery},
};

struct Server {
    runtime: Runtime,
    credentials: Credentials,
    authority: String,
    origin: String,
    shutdown: Arc<AtomicBool>,
}

pub(crate) fn run(args: Ui) -> Result<(), Failure> {
    if let Some(result) = ui_installer(&args)? {
        return Carrier::Human.emit(result);
    }
    let (server, listener, discovery) = bind(&args)?;
    server.credentials.open_browser(&server.origin)?;
    discovery.announce(&server.origin, args.json_ready)?;
    serve(&Arc::new(server), listener).and(discovery.close())
}

fn bind(args: &Ui) -> Result<(Server, TcpListener, Discovery), Failure> {
    let runtime = Runtime::open(Local::discover()?)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let authority = address.to_string();
    let origin = format!("http://{authority}");
    let credentials = Credentials::new(args.open)?;
    let shutdown = shutdown_signal()?;
    let discovery = Discovery::publish(
        &runtime.local.paths.cache_dir,
        &origin,
        &credentials,
        address.port(),
    )?;
    runtime.store.recover_ui_operations(api::PRINCIPAL)?;
    let server = Server {
        runtime,
        credentials,
        authority,
        origin,
        shutdown,
    };
    Ok((server, listener, discovery))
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
    result.and(finished)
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
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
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

fn static_content(request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let (mime, bytes): (&str, &[u8]) = match request.path.as_str() {
        "/" => (
            "text/html; charset=utf-8",
            include_bytes!("assets/index.html"),
        ),
        "/app.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("assets/app.js"),
        ),
        "/app.css" => ("text/css; charset=utf-8", include_bytes!("assets/app.css")),
        "/favicon.svg" => (
            "image/svg+xml",
            include_bytes!("../../../../docs/assets/icon.svg"),
        ),
        _ => return None,
    };
    Some(Response {
        status: 200,
        mime,
        body: bytes.to_vec(),
    })
}
