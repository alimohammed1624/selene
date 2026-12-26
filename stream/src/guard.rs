//! A second, tiny process that cuts this one's connections to QEMU when it stops working.
//!
//! QEMU waits for our answer while it handles a new listener for its sound, and the whole VM
//! waits with it. If this program is stopped at that moment, for example with SIGSTOP, Windows
//! would stay frozen. Stopped later, QEMU would keep all sound for it in memory. Only another
//! process can help then. It holds the same sockets, and shuts them down when one isn't done in
//! time, or when it hears nothing from this program any more. QEMU then goes on without us.

use std::{
    io,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

/// How long QEMU may wait for us once.
const LIMIT: Duration = Duration::from_secs(3);
/// How long this program may be silent.
const SILENCE: Duration = Duration::from_secs(2);

const BEAT: u8 = 0;
const HOLD: u8 = 1;
const KEEP: u8 = 2;
const RELEASE: u8 = 3;

pub struct Guard {
    line: OwnedFd,
    next: AtomicU32,
}

/// A connection that the guard watches. Dropping this ends the watch.
pub struct Watched {
    guard: Arc<Guard>,
    number: u32,
}

impl Guard {
    /// Starts the second process. Call it before this one has any other thread.
    pub fn start() -> io::Result<Arc<Self>> {
        let mut pair = [0; 2];
        // SAFETY: room for two descriptors.
        check(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, pair.as_mut_ptr()) })?;
        // SAFETY: both are new and ours.
        let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        // SAFETY: there is only this thread, so the new process may do everything.
        if check(unsafe { libc::fork() })? == 0 {
            // SAFETY: plain system calls. Afterwards only the line is open, as number 0, so
            // that nobody waits for this process when the other one ends.
            unsafe {
                libc::setsid();
                libc::prctl(libc::PR_SET_NAME, c"selene-guard".as_ptr());
                libc::dup2(theirs.as_raw_fd(), 0);
                libc::close_range(1, u32::MAX, 0);
                watch(BorrowedFd::borrow_raw(0));
                libc::_exit(0);
            }
        }
        let guard = Arc::new(Self { line: ours, next: AtomicU32::new(1) });
        let beating = guard.clone();
        std::thread::Builder::new().name("beat".into()).spawn(move || {
            while beating.send(BEAT, 0, None).is_ok() {
                std::thread::sleep(Duration::from_millis(300));
            }
        })?;
        Ok(guard)
    }

    /// Watches a connection. It is cut after [`LIMIT`], unless `Watched::keep` was called.
    pub fn hold(self: &Arc<Self>, socket: &impl AsRawFd) -> io::Result<Watched> {
        let number = self.next.fetch_add(1, Relaxed);
        self.send(HOLD, number, Some(socket.as_raw_fd()))?;
        Ok(Watched { guard: self.clone(), number })
    }

    fn send(&self, kind: u8, number: u32, file: Option<RawFd>) -> io::Result<()> {
        let mut data = [kind; 5];
        data[1..].copy_from_slice(&number.to_ne_bytes());
        send_with_file(self.line.as_raw_fd(), &data, file)
    }
}

impl Watched {
    /// QEMU has its answer. From now on the connection lasts as long as this program works.
    pub fn keep(&self) -> io::Result<()> {
        self.guard.send(KEEP, self.number, None)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        let _ = self.guard.send(RELEASE, self.number, None);
    }
}

fn check(result: i32) -> io::Result<i32> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

struct Held {
    number: u32,
    socket: OwnedFd,
    until: Option<Instant>,
}

/// The second process. Ends when the first one has.
fn watch(line: BorrowedFd) {
    let (mut held, mut heard): (Vec<Held>, _) = (Vec::new(), Instant::now());
    loop {
        let mut wait = libc::pollfd { fd: line.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid entry.
        if unsafe { libc::poll(&mut wait, 1, 100) } > 0 {
            let Ok((data, file)) = receive(line) else { return };
            heard = Instant::now();
            let number = u32::from_ne_bytes([data[1], data[2], data[3], data[4]]);
            match (data[0], file) {
                (HOLD, Some(socket)) => held.push(Held { number, socket, until: Some(Instant::now() + LIMIT) }),
                (KEEP, _) => held.iter_mut().filter(|one| one.number == number).for_each(|one| one.until = None),
                (RELEASE, _) => held.retain(|one| one.number != number),
                _ => (),
            }
        }
        let silent = heard.elapsed() > SILENCE;
        held.retain(|one| {
            let over = silent || one.until.is_some_and(|until| Instant::now() > until);
            if over {
                // SAFETY: the descriptor is open. This ends the connection for every process that has it.
                unsafe { libc::shutdown(one.socket.as_raw_fd(), libc::SHUT_RDWR) };
            }
            !over
        });
    }
}

/// Sends data and, with it, a descriptor to the other end of a Unix socket.
pub fn send_with_file(socket: RawFd, data: &[u8], file: Option<RawFd>) -> io::Result<()> {
    // SAFETY: every pointer refers to a live local for the duration of the call, and `space`
    // is large and aligned enough for one descriptor.
    let sent = unsafe {
        let mut part = libc::iovec { iov_base: data.as_ptr().cast_mut().cast(), iov_len: data.len() };
        let mut space = [0u64; 4];
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        if let Some(file) = file {
            message.msg_control = space.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(4) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(4) as _;
            libc::CMSG_DATA(header).cast::<RawFd>().write_unaligned(file);
        }
        libc::sendmsg(socket, &message, libc::MSG_NOSIGNAL)
    };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    if sent as usize == data.len() { Ok(()) } else { Err(io::ErrorKind::WriteZero.into()) }
}

fn receive(line: BorrowedFd) -> io::Result<([u8; 5], Option<OwnedFd>)> {
    let mut data = [0u8; 5];
    // SAFETY: as in send_with_file. A received descriptor is new and ours.
    unsafe {
        let mut part = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
        let mut space = [0u64; 4];
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = space.as_mut_ptr().cast();
        message.msg_controllen = size_of_val(&space) as _;
        if libc::recvmsg(line.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) != data.len() as isize {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let header = libc::CMSG_FIRSTHDR(&message);
        let file = (!header.is_null() && (*header).cmsg_type == libc::SCM_RIGHTS)
            .then(|| OwnedFd::from_raw_fd(libc::CMSG_DATA(header).cast::<RawFd>().read_unaligned()));
        Ok((data, file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, os::unix::net::UnixStream};

    /// The same as `Guard::start`, but in a thread: a test program can't fork safely.
    fn guard(beats: bool) -> Arc<Guard> {
        let (ours, theirs) = {
            let mut pair = [0; 2];
            // SAFETY: as above.
            unsafe {
                assert_eq!(libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, pair.as_mut_ptr()), 0);
                (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1]))
            }
        };
        std::thread::spawn(move || watch(std::os::fd::AsFd::as_fd(&theirs)));
        let guard = Arc::new(Guard { line: ours, next: AtomicU32::new(1) });
        let beating = Arc::downgrade(&guard);
        std::thread::spawn(move || {
            while let (true, Some(guard)) = (beats, beating.upgrade()) {
                let _ = guard.send(BEAT, 0, None);
                drop(guard);
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        guard
    }

    /// Seconds until the other side, which stands for QEMU, is let go. Nothing if it isn't in 5 seconds.
    fn waits(mut qemu: UnixStream) -> Option<f32> {
        let begin = Instant::now();
        qemu.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        matches!(qemu.read(&mut [0]), Ok(0)).then(|| begin.elapsed().as_secs_f32())
    }

    #[test]
    fn cuts_an_answer_that_never_comes() {
        let guard = guard(true);
        let (ours, qemu) = UnixStream::pair().unwrap();
        let _watched = guard.hold(&ours).unwrap();
        assert!((2.5..4.0).contains(&waits(qemu).unwrap()));
    }

    #[test]
    fn cuts_everything_when_the_program_is_silent() {
        let guard = guard(false);
        let (ours, qemu) = UnixStream::pair().unwrap();
        let watched = guard.hold(&ours).unwrap();
        watched.keep().unwrap();
        assert!((1.5..3.0).contains(&waits(qemu).unwrap()));
    }

    #[test]
    fn leaves_a_working_connection_alone() {
        let guard = guard(true);
        let (ours, qemu) = UnixStream::pair().unwrap();
        let watched = guard.hold(&ours).unwrap();
        watched.keep().unwrap();
        assert_eq!(waits(qemu), None);
        // Released, the guard has no hold on it any more.
        let (ours, qemu) = UnixStream::pair().unwrap();
        drop(guard.hold(&ours).unwrap());
        assert_eq!(waits(qemu), None);
    }
}
