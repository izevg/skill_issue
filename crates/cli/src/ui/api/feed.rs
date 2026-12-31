use std::{
    io::{self, Write},
    net::TcpStream,
    sync::atomic::Ordering,
    thread,
    time::Duration,
};

use serde_json::json;
use skill_issue_adapters::sqlite_store::{FeedReplay, StateEvent};

use super::super::{
    Server,
    http::{Request, sse_headers},
};
use super::failure_response;

#[cfg(test)]
#[path = "tests/feed.rs"]
mod tests;

pub(super) fn stream(server: &Server, request: &Request, socket: &mut TcpStream) -> io::Result<()> {
    // An unusable cursor requests resynchronization.
    let mut cursor = request
        .header("last-event-id")
        .map(str::parse)
        .transpose()
        .unwrap_or_default();
    let filter = request.query.get("session_pk").map(String::as_str);
    let mut batch = match server.runtime.store.replay_state_events(cursor) {
        Ok(batch) => batch,
        Err(error) => return failure_response(error.into()).send(socket),
    };
    sse_headers(&mut *socket)?;
    while !server.shutdown.load(Ordering::Relaxed) {
        match batch {
            FeedReplay::Resync => {
                socket
                    .write_all(b"event: resync_required\ndata: {\"schema_version\":\"1\"}\n\n")?;
                return socket.flush();
            }
            FeedReplay::Events(events) => {
                if let Some(last) = events.last() {
                    cursor = Some(last.event_seq);
                }
                send_batch(socket, events, filter)?;
            }
        }
        thread::sleep(Duration::from_millis(300));
        batch = server
            .runtime
            .store
            .replay_state_events(cursor)
            .map_err(io::Error::other)?;
    }
    Ok(())
}

fn send_batch(
    socket: &mut impl Write,
    events: Vec<StateEvent>,
    filter: Option<&str>,
) -> io::Result<()> {
    for event in events.into_iter().filter(|event| visible(event, filter)) {
        let mut data = event.payload;
        data["schema_version"] = json!("1");
        data["event_seq"] = json!(event.event_seq);
        data["event_type"] = json!(event.event_type);
        data["session_pk"] = json!(event.session_pk);
        write!(
            socket,
            "id: {}\nevent: {}\ndata: {}\n\n",
            event.event_seq, event.event_type, data
        )?;
    }
    socket.write_all(b": heartbeat\n\n")?;
    socket.flush()
}

fn visible(event: &StateEvent, filter: Option<&str>) -> bool {
    filter.is_none_or(|key| {
        event
            .session_pk
            .as_deref()
            .is_none_or(|session| session == key)
    })
}
