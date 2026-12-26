//! The two ways to QEMU: its control socket, and its sound over a private D-Bus connection.
//! The program runs in the VM's directory, so that socket names are short.

use std::{
    io::{BufRead, BufReader, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::guard::{Guard, Watched, send_with_file};

/// QEMU talks to one program at a time here, so never keep this open.
pub struct Qmp {
    lines: BufReader<UnixStream>,
    _watched: Watched,
}

impl Qmp {
    pub fn connect(guard: &Arc<Guard>) -> Result<Self> {
        let stream = UnixStream::connect("qmp.sock").context("QEMU doesn't answer")?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut qmp = Self { _watched: guard.hold(&stream)?, lines: BufReader::new(stream) };
        qmp.lines.read_line(&mut String::new())?;
        qmp.call("qmp_capabilities", json!({}), None)?;
        Ok(qmp)
    }

    pub fn call(&mut self, name: &str, arguments: Value, file: Option<&OwnedFd>) -> Result<Value> {
        let text = json!({"execute": name, "arguments": arguments}).to_string();
        match file {
            None => self.lines.get_mut().write_all(text.as_bytes())?,
            Some(file) => send_with_file(self.lines.get_ref().as_raw_fd(), text.as_bytes(), Some(file.as_raw_fd()))?,
        }
        loop {
            let mut line = String::new();
            if self.lines.read_line(&mut line)? == 0 {
                bail!("QEMU closed the connection");
            }
            let mut reply: Value = serde_json::from_str(&line)?;
            if let Some(error) = reply.get("error") {
                bail!("QEMU: {}", error["desc"].as_str().unwrap_or("unknown error"));
            }
            if let Some(value) = reply.get_mut("return") {
                return Ok(value.take());
            }
        }
    }
}

/// Takes stereo sound with 48,000 samples a second, as QEMU delivers it.
pub trait Ear: Send + Sync + 'static {
    fn hear(&mut self, sound: &[u8]);
}

struct Listener<E> {
    ear: E,
    fits: bool,
}

#[zbus::interface(name = "org.qemu.Display1.AudioOutListener")]
impl<E: Ear> Listener<E> {
    #[allow(clippy::too_many_arguments)] // QEMU's interface
    fn init(&mut self, _id: u64, bits: u8, signed: bool, float: bool, rate: u32, channels: u8, _frame: u32, _second: u32, big_endian: bool) {
        self.fits = (bits, signed, float, rate, channels, big_endian) == (16, true, false, 48000, 2, false);
        if !self.fits {
            tracing::warn!(bits, signed, float, rate, channels, "unexpected kind of sound, so there is none");
        }
    }
    fn fini(&mut self, _id: u64) {}
    fn set_enabled(&mut self, _id: u64, _enabled: bool) {}
    fn set_volume(&mut self, _id: u64, _mute: bool, _volume: Vec<u8>) {}
    fn write(&mut self, _id: u64, data: &[u8]) {
        if self.fits {
            self.ear.hear(data);
        }
    }
    #[zbus(property)]
    fn interfaces(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The sound arrives as long as this exists.
pub struct Sound {
    /// Another handle to the socket, to see when the other side has closed it.
    socket: UnixStream,
    _display: zbus::blocking::Connection,
    _listener: zbus::blocking::Connection,
    _watched: [Watched; 2],
}

impl Sound {
    pub fn listen(guard: &Arc<Guard>, ear: impl Ear) -> Result<Self> {
        let (ours, theirs) = UnixStream::pair()?;
        let display_watched = guard.hold(&ours)?;
        {
            let mut monitor = Qmp::connect(guard)?;
            monitor.call("getfd", json!({"fdname": "selene-stream"}), Some(&theirs.into()))?;
            monitor.call("add_client", json!({"protocol": "@dbus-display", "fdname": "selene-stream"}), None)?;
        }
        let display = zbus::blocking::connection::Builder::async_io_unix_stream(ours).p2p().build()?;
        display_watched.keep()?;

        // From the next call until QEMU has our answer, the whole VM waits. So the guard comes
        // first, and our end answers from a thread of its own.
        let (ours, theirs) = UnixStream::pair()?;
        let watched = guard.hold(&ours)?;
        let socket = ours.try_clone()?;
        let ready = std::thread::spawn(move || {
            let listener = Listener { ear, fits: false };
            zbus::blocking::connection::Builder::async_io_unix_stream(ours).p2p().serve_at("/org/qemu/Display1/AudioOutListener", listener)?.build()
        });
        let asked = display.call_method(
            None::<&str>,
            "/org/qemu/Display1/Audio",
            Some("org.qemu.Display1.Audio"),
            "RegisterOutListener",
            &(zbus::zvariant::Fd::from(OwnedFd::from(theirs)),),
        );
        if let Err(error) = asked {
            let _ = socket.shutdown(std::net::Shutdown::Both); // or the thread would wait for QEMU
            let _ = ready.join();
            return Err(error.into());
        }
        let listener = ready.join().ok().context("the sound connection failed")??;
        // The answer to a harmless question shows that QEMU is done with the registration.
        display.call_method(None::<&str>, "/org/qemu/Display1/Audio", Some("org.freedesktop.DBus.Peer"), "Ping", &())?;
        watched.keep()?;
        Ok(Self { socket, _display: display, _listener: listener, _watched: [display_watched, watched] })
    }

    /// False when QEMU, or the guard, has closed the connection.
    pub fn works(&self) -> bool {
        let mut state = libc::pollfd { fd: self.socket.as_raw_fd(), events: libc::POLLRDHUP, revents: 0 };
        // SAFETY: one valid entry.
        unsafe { libc::poll(&mut state, 1, 0) == 0 }
    }
}
