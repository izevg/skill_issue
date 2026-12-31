mod controls;
mod feed;
mod probe;
mod reads;
#[cfg(test)]
mod tests;

use std::{io, net::TcpStream};

use crate::output::Failure;

use super::{
    Server,
    http::{Request, Response},
};

pub(super) use controls::{Operations, work};

pub(super) fn handle(server: &Server, request: Request, mut stream: TcpStream) -> io::Result<()> {
    if request.method == "GET" && request.path == "/api/v1/events/stream" {
        return feed::stream(server, &request, &mut stream);
    }
    let result = match request.method.as_str() {
        "GET" => reads::read(server, &request),
        "POST" => {
            probe::handle(server, &request).unwrap_or_else(|| controls::submit(server, &request))
        }
        _ => Ok(Response::problem(
            405,
            "METHOD_NOT_ALLOWED",
            "Unsupported request method",
        )),
    };
    result.unwrap_or_else(failure_response).send(stream)
}

fn failure_status(failure: &Failure) -> u16 {
    match failure.exit {
        2 => 400,
        4 => 404,
        5 => 403,
        6 => 422,
        9 => 409,
        3 | 7 | 8 => 503,
        _ => 500,
    }
}

fn failure_response(failure: Failure) -> Response {
    Response::error(failure_status(&failure), failure)
}

fn missing() -> Response {
    Response::problem(404, "NOT_FOUND", "Dashboard resource was not found")
}

pub(super) const PRINCIPAL: &str = "local-operator";
