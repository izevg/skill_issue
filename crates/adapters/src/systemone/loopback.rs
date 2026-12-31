use std::{
    io::{self, Read, Write},
    net::TcpStream,
    sync::Arc,
    time::Duration,
};

use ureq::{
    Agent, Error,
    config::Config,
    unversioned::{
        resolver::DefaultResolver,
        transport::{
            Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, ShutdownHandle,
            Transport,
        },
    },
};

pub(super) fn agent(config: Config) -> Agent {
    Agent::with_parts(config, LoopbackConnector, DefaultResolver::default())
}

#[derive(Debug)]
struct LoopbackConnector;

impl Connector<()> for LoopbackConnector {
    type Out = LoopbackTransport;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        _: Option<()>,
    ) -> Result<Option<Self::Out>, Error> {
        let [peer] = &details.addrs[..] else {
            return Err(Error::Tls(
                "A loopback endpoint must resolve to one literal address",
            ));
        };
        if !peer.ip().is_loopback() || !details.uri.host().is_some_and(super::literal_loopback) {
            return Err(Error::Tls(
                "The cleartext endpoint must be a literal loopback address",
            ));
        }
        let stream = match timeout_duration(details.timeout)? {
            Some(time) => TcpStream::connect_timeout(peer, time),
            None => TcpStream::connect(peer),
        }
        .map_err(|error| wire_error(error, details.timeout))?;
        if stream.peer_addr()? != *peer {
            return Err(Error::Tls(
                "The connected peer does not match the loopback endpoint",
            ));
        }
        let stream = Arc::new(stream);
        let handle: Arc<dyn ShutdownHandle> = stream.clone();
        (details.register_shutdown)(Arc::downgrade(&handle))?;
        let buffers = LazyBuffers::new(
            details.config.input_buffer_size(),
            details.config.output_buffer_size(),
        );
        Ok(Some(LoopbackTransport { stream, buffers }))
    }
}

#[derive(Debug)]
struct LoopbackTransport {
    stream: Arc<TcpStream>,
    buffers: LazyBuffers,
}

impl Transport for LoopbackTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = timeout.for_write();
        self.stream.set_write_timeout(timeout_duration(timeout)?)?;
        (&*self.stream)
            .write_all(&self.buffers.output()[..amount])
            .map_err(|error| wire_error(error, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        self.stream.set_read_timeout(timeout_duration(timeout)?)?;
        let read = (&*self.stream)
            .read(self.buffers.input_append_buf())
            .map_err(|error| wire_error(error, timeout))?;
        self.buffers.input_appended(read);
        Ok(read != 0)
    }

    fn is_open(&mut self) -> bool {
        // This agent is configured without an idle connection pool.
        false
    }
}

fn timeout_duration(timeout: NextTimeout) -> Result<Option<Duration>, Error> {
    use ureq::unversioned::transport::time::Duration as Budget;
    match timeout.after {
        Budget::Exact(value) if value.is_zero() => Err(Error::Timeout(timeout.reason)),
        Budget::Exact(value) => Ok(Some(value)),
        Budget::NotHappening => Ok(None),
    }
}

fn wire_error(error: io::Error, timeout: NextTimeout) -> Error {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Error::Timeout(timeout.reason),
        _ => Error::Io(error),
    }
}

#[cfg(test)]
#[path = "tests/loopback.rs"]
mod tests;
