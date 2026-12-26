//! Small helpers for sockets, shared by all parts of the server.

use std::io;
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tracing::{debug, warn};

/// How long a thread may sleep before it looks whether it should end.
pub const TICK: Duration = Duration::from_millis(100);

/// Waits until `socket` has something to read. False when the time ran out.
pub fn readable(socket: &impl AsRawFd, limit: Duration) -> bool {
    let mut wait = libc::pollfd { fd: socket.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let millis = limit.as_millis().min(i32::MAX as u128) as i32;
    // SAFETY: `wait` is one valid entry, and the descriptor is open while `socket` is borrowed.
    unsafe { libc::poll(&mut wait, 1, millis) > 0 }
}

/// Is `peer` this computer itself? `local` is the address the connection arrived at.
///
/// A tunnel or port forwarder that runs on this computer looks like this computer.
pub fn is_same_pc(peer: IpAddr, local: IpAddr) -> bool {
    let (peer, local) = (peer.to_canonical(), local.to_canonical());
    peer.is_loopback() || peer == local
}

/// Binds a UDP socket and asks for a send buffer of `send_buffer` bytes.
pub fn udp(addr: SocketAddr, send_buffer: i32) -> Result<UdpSocket> {
    let socket = UdpSocket::bind(addr).with_context(|| format!("can't use UDP {addr}"))?;
    set_send_buffer(&socket, send_buffer);
    Ok(socket)
}

pub fn set_send_buffer(socket: &UdpSocket, bytes: i32) {
    // SAFETY: the option takes one int, and the kernel only reads it.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&raw const bytes).cast(),
            size_of::<i32>() as libc::socklen_t,
        )
    };
    if result != 0 {
        debug!(error = %io::Error::last_os_error(), "send buffer size not changed");
    }
}

struct Client {
    ip: IpAddr,
    since: Instant,
    /// Same socket as the worker's, to be able to end it from outside.
    stream: TcpStream,
    worker: JoinHandle<()>,
}

/// A TCP port with one thread per connection. Dropping it closes the port and all connections
/// and waits for all threads.
pub struct TcpService {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

pub struct TcpLimits {
    pub clients: usize,
    pub clients_per_ip: usize,
    /// A connection is cut off after this time, whatever it does.
    pub lifetime: Duration,
}

impl TcpService {
    pub fn start(
        name: &'static str,
        addr: SocketAddr,
        limits: TcpLimits,
        serve: impl Fn(TcpStream, SocketAddr) + Send + Sync + 'static,
    ) -> Result<Self> {
        let listener = TcpListener::bind(addr).with_context(|| format!("can't use TCP {addr} for {name}"))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stopping, serve) = (stop.clone(), Arc::new(serve));
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let mut clients: Vec<Client> = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                let waiting = readable(&listener, TICK);
                for client in clients.iter().filter(|client| client.since.elapsed() > limits.lifetime) {
                    let _ = client.stream.shutdown(Shutdown::Both);
                }
                for done in clients.extract_if(.., |client| client.worker.is_finished()) {
                    let _ = done.worker.join();
                }
                if !waiting {
                    continue;
                }
                let (stream, peer) = match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(error) => {
                        warn!(%error, name, "can't accept a connection");
                        thread::sleep(TICK);
                        continue;
                    }
                };
                let same_ip = clients.iter().filter(|client| client.ip == peer.ip()).count();
                if clients.len() >= limits.clients || same_ip >= limits.clients_per_ip {
                    debug!(%peer, name, "too many connections, refused");
                    continue;
                }
                match start_worker(name, stream, peer, serve.clone()) {
                    Ok(client) => clients.push(client),
                    Err(error) => warn!(%error, name, "can't serve a connection"),
                }
            }
            for client in &clients {
                let _ = client.stream.shutdown(Shutdown::Both);
            }
            for client in clients {
                let _ = client.worker.join();
            }
        })?;
        Ok(Self { stop, thread: Some(thread) })
    }

    /// Asks the port to close; `drop` waits until it is.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for TcpService {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start_worker(
    name: &str,
    stream: TcpStream,
    peer: SocketAddr,
    serve: Arc<impl Fn(TcpStream, SocketAddr) + Send + Sync + 'static>,
) -> io::Result<Client> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let outside = stream.try_clone()?;
    let worker = thread::Builder::new().name(format!("{name}-client")).spawn(move || serve(stream, peer))?;
    Ok(Client { ip: peer.ip(), since: Instant::now(), stream: outside, worker })
}

/// A flag that wakes a thread which sleeps in `poll`.
pub struct Wake(OwnedFd);

impl Wake {
    pub fn new() -> io::Result<Self> {
        // SAFETY: eventfd takes no pointers; a non-negative result is a new descriptor we own.
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: see above.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub fn wake(&self) {
        let one = 1u64.to_ne_bytes();
        // SAFETY: eight readable bytes, as eventfd requires.
        unsafe { libc::write(self.0.as_raw_fd(), one.as_ptr().cast(), one.len()) };
    }

    /// Waits for `wake`, data on `socket`, or the end of `limit`.
    pub fn wait_with(&self, socket: &impl AsRawFd, limit: Duration) {
        let entry = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut both = [entry(self.0.as_raw_fd()), entry(socket.as_raw_fd())];
        let mut count = [0u8; 8];
        // SAFETY: two valid entries with open descriptors, and eight writable bytes.
        unsafe {
            libc::poll(both.as_mut_ptr(), 2, limit.as_millis().min(1000) as i32);
            libc::read(self.0.as_raw_fd(), count.as_mut_ptr().cast(), count.len());
        }
    }
}

/// Does this datagram come from the invited client? Its pings start with the word that it got
/// during the connection setup.
pub fn is_invited(invitation: &crate::session::Invitation, from: SocketAddr, data: &[u8]) -> bool {
    from.ip().to_canonical() == invitation.ip.to_canonical()
        && data.get(..16).is_some_and(|word| openssl::memcmp::eq(word, &invitation.word))
}
