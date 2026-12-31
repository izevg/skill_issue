use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use skill_issue_adapters::clock::SystemClock;
use skill_issue_application::ports::ClockPort;

use crate::output::Failure;

#[cfg(test)]
#[path = "tests/http.rs"]
mod tests;

const MAX_HEADERS: u64 = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const SECURITY_HEADERS: &str = concat!(
    "Cache-Control: no-store\r\n",
    "Referrer-Policy: no-referrer\r\n",
    "X-Content-Type-Options: nosniff\r\n",
    "Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n",
    "Connection: close\r\n",
);

pub(super) struct Request {
    pub method: String,
    pub path: String,
    pub query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn invalid() -> Failure {
    Failure::usage("Malformed HTTP request")
}

impl Request {
    pub fn read(stream: impl Read) -> Result<Self, Failure> {
        let mut reader = BufReader::new(stream);
        let (method, target, headers) = parse_headers(&mut reader)?;
        let (path, query) = parse_target(&target)?;
        let body = parse_body(&mut reader, &headers, &method)?;
        Ok(Self {
            method,
            path,
            query,
            headers,
            body,
        })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    pub fn validate_origin(&self, authority: &str, origin: &str) -> Result<(), Response> {
        if self.header("host") != Some(authority) {
            return Err(Response::problem(
                400,
                "INVALID_HOST",
                "Host must match the dashboard address",
            ));
        }
        if self.header("origin").is_some_and(|value| value != origin) {
            return Err(Response::problem(
                403,
                "INVALID_ORIGIN",
                "Origin must match the dashboard address",
            ));
        }
        if self.path == "/bootstrap" && self.header("origin") != Some(origin) {
            return Err(Response::problem(
                403,
                "INVALID_ORIGIN",
                "Bootstrap requires the dashboard origin",
            ));
        }
        Ok(())
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        let json = self
            .header("content-type")
            .and_then(|value| value.split(';').next())
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"));
        if !json {
            return Err(Failure::usage("Request requires application/json"));
        }
        serde_json::from_slice(&self.body).map_err(|_| Failure::usage("Invalid request body"))
    }
}

type HeaderFields = (String, String, BTreeMap<String, String>);

fn parse_headers(reader: &mut impl BufRead) -> Result<HeaderFields, Failure> {
    let mut limited = reader.take(MAX_HEADERS);
    let line = header_line(&mut limited)?;
    let fields: Vec<_> = line.split(' ').collect();
    let [method @ ("GET" | "POST"), target, "HTTP/1.1"] = fields.as_slice() else {
        return Err(invalid());
    };
    let mut headers = BTreeMap::new();
    loop {
        let line = header_line(&mut limited)?;
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or_else(invalid)?;
        let key = key.to_ascii_lowercase();
        if !header_token(&key)
            || headers
                .insert(key, value.trim_matches([' ', '\t']).into())
                .is_some()
        {
            return Err(invalid());
        }
    }
    Ok(((*method).into(), (*target).into(), headers))
}

fn header_line(reader: &mut impl BufRead) -> Result<String, Failure> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let text = line.strip_suffix("\r\n").ok_or_else(invalid)?;
    if text
        .bytes()
        .any(|byte| byte.is_ascii_control() && byte != b'\t')
    {
        return Err(invalid());
    }
    Ok(text.into())
}

fn header_token(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn parse_body(
    reader: &mut impl Read,
    headers: &BTreeMap<String, String>,
    method: &str,
) -> Result<Vec<u8>, Failure> {
    if headers.contains_key("transfer-encoding") {
        return Err(invalid());
    }
    let size = headers
        .get("content-length")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| invalid())?
        .unwrap_or_default();
    if size > MAX_BODY || (method == "GET" && size != 0) {
        return Err(invalid());
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn parse_target(target: &str) -> Result<(String, BTreeMap<String, String>), Failure> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if !path.starts_with('/') || path.contains(['#', '\\']) || path.starts_with("//") {
        return Err(invalid());
    }
    let path = path
        .split('/')
        .map(path_segment)
        .collect::<Result<Vec<_>, _>>()?
        .join("/");
    Ok((path, parse_query(query)?))
}

fn parse_query(query: &str) -> Result<BTreeMap<String, String>, Failure> {
    let pairs = query.split('&').filter(|part| !part.is_empty());
    let mut decoded = BTreeMap::new();
    for pair in pairs {
        let (key, value) = pair.split_once('=').ok_or_else(invalid)?;
        let key = percent_decode(key)?;
        if !matches!(
            key.as_str(),
            "session_pk"
                | "project_key"
                | "project_root"
                | "limit"
                | "q"
                | "issues_only"
                | "window_hours"
                | "offset_bytes"
                | "max_bytes"
                | "expected_fingerprint"
        ) {
            return Err(invalid());
        }
        if decoded
            .insert(key, percent_decode(&value.replace('+', " "))?)
            .is_some()
        {
            return Err(invalid());
        }
    }
    Ok(decoded)
}

fn path_segment(segment: &str) -> Result<String, Failure> {
    let text = percent_decode(segment)?;
    if matches!(text.as_str(), "." | "..") || text.contains(['/', '\\', '#', '?']) {
        return Err(invalid());
    }
    Ok(text)
}

fn percent_decode(text: &str) -> Result<String, Failure> {
    let mut bytes = text.bytes();
    let mut output = Vec::new();
    while let Some(byte) = bytes.next() {
        let decoded = if byte == b'%' {
            let high = bytes
                .next()
                .and_then(|value| char::from(value).to_digit(16))
                .ok_or_else(invalid)?;
            let low = bytes
                .next()
                .and_then(|value| char::from(value).to_digit(16))
                .ok_or_else(invalid)?;
            u8::try_from(high * 16 + low).map_err(|_| invalid())?
        } else {
            byte
        };
        if decoded.is_ascii_control() {
            return Err(invalid());
        }
        output.push(decoded);
    }
    String::from_utf8(output).map_err(|_| invalid())
}

pub(super) struct Response {
    pub status: u16,
    pub mime: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(status: u16, mut value: Value) -> Self {
        value["schema_version"] = json!("1");
        if value.get("generated_at_ms").is_none() {
            value["generated_at_ms"] = json!(SystemClock.now_ms());
        }
        Self {
            status,
            mime: "application/json",
            body: value.to_string().into_bytes(),
        }
    }

    pub fn problem(status: u16, code: &str, message: &str) -> Self {
        Self::json(
            status,
            json!({"error":{"code":code,"message":message,"retryable":false,"details":{}}}),
        )
    }

    pub fn error(status: u16, error: Failure) -> Self {
        Self::json(status, error.envelope)
    }

    pub fn send(self, mut stream: impl Write) -> io::Result<()> {
        write!(
            stream,
            "HTTP/1.1 {} Response\r\nContent-Type: {}\r\nContent-Length: {}\r\n{SECURITY_HEADERS}\r\n",
            self.status,
            self.mime,
            self.body.len()
        )?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

pub(super) fn sse_headers(mut stream: impl Write) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n{SECURITY_HEADERS}\r\n"
    )?;
    stream.flush()
}

pub(super) fn client_disconnected(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
    )
}
