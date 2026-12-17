//! Name resolution, connecting and socket I/O that stop on a cancel or at the deadline.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs as _};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cm_core::CancelToken;

/// How long one blocking step may take before the cancel token is looked at again.
const POLL: Duration = Duration::from_millis(200);
/// Most time spent on one address when a name has several.
const CONNECT_EACH: Duration = Duration::from_secs(10);

/// Looks up the addresses of a name.
pub trait Resolve: Send + Sync {
    fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
}

/// The resolver of the operating system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok((host, port).to_socket_addrs()?.collect())
    }
}

/// Why a fetch ended early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    Cancelled,
    Late,
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub cancel: CancelToken,
    pub deadline: Instant,
}

impl Limits {
    pub fn check(&self) -> Result<(), Halt> {
        if self.cancel.is_cancelled() {
            Err(Halt::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(Halt::Late)
        } else {
            Ok(())
        }
    }

    /// The same cancel token with a deadline at most `limit` from now.
    pub fn within(&self, limit: Duration) -> Self {
        Self {
            cancel: self.cancel.clone(),
            deadline: self.deadline.min(Instant::now() + limit),
        }
    }

    /// Runs a call that cannot be interrupted on its own thread, and stops waiting for it on a halt.
    fn wait_for<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("fetch".to_owned())
            .spawn(move || tx.send(work()))?;
        loop {
            self.check().map_err(stopped)?;
            match rx.recv_timeout(POLL) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("a network call ended without a result"));
                }
            }
        }
    }

    pub fn resolve(&self, resolver: &Arc<dyn Resolve>, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        let (resolver, host) = (Arc::clone(resolver), host.to_owned());
        self.wait_for(move || resolver.resolve(&host, port))
    }

    /// Connects to the first address that answers. Only the given addresses are tried.
    pub fn connect(&self, addresses: Vec<SocketAddr>) -> io::Result<Socket> {
        let limits = self.clone();
        let stream = self.wait_for(move || {
            let mut last = io::Error::from(io::ErrorKind::NotFound);
            for address in addresses {
                limits.check().map_err(stopped)?;
                let left = limits.deadline.saturating_duration_since(Instant::now());
                match TcpStream::connect_timeout(&address, left.min(CONNECT_EACH).max(POLL)) {
                    Ok(stream) => return Ok(stream),
                    Err(e) => last = e,
                }
            }
            Err(last)
        })?;
        stream.set_read_timeout(Some(POLL))?;
        stream.set_write_timeout(Some(POLL))?;
        stream.set_nodelay(true)?;
        Ok(Socket {
            stream,
            limits: self.clone(),
        })
    }
}

fn stopped(halt: Halt) -> io::Error {
    // The caller asks `Limits::check` for the reason, so the text is never shown.
    io::Error::other(format!("{halt:?}"))
}

pub struct Socket {
    stream: TcpStream,
    limits: Limits,
}

impl Socket {
    fn retry<T>(&mut self, mut step: impl FnMut(&mut TcpStream) -> io::Result<T>) -> io::Result<T> {
        loop {
            self.limits.check().map_err(stopped)?;
            match step(&mut self.stream) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.retry(|s| s.read(buf))
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.retry(|s| s.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}
