//! Gamepads. `gamepad.py --hold` is a virtual Xbox 360 controller in a process of its own,
//! the same one that `selene play` uses. It stays plugged in until the VM stops: unplugged while
//! it vibrates, it can freeze Windows. This only connects to it, and never ends it.

use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::{ffi::OsStrExt, net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use crossbeam_channel::Receiver;
use selene_moonlight::{GamepadState, HapticFeedback, MoonlightServer};
use serde_json::json;

use crate::{guard::Guard, qemu::Qmp};

/// As many as programs in Windows can see through XInput.
const MOST: usize = 4;
/// After a failure, a gamepad is left alone for this long: every try takes up to 2 seconds.
const PAUSE: Duration = Duration::from_secs(10);

pub struct Pads {
    /// Python and gamepad.py.
    holder: [PathBuf; 2],
    guard: Arc<Guard>,
    server: Arc<MoonlightServer>,
    pads: [Option<UnixStream>; MOST],
    failed: [Option<Instant>; MOST],
}

/// The first one has the name of the port that every Selene VM has.
fn name(index: usize) -> String {
    if index == 0 { "gamepad".into() } else { format!("gamepad{}", index + 1) }
}

/// Connects to the process that is this controller, if there is one.
fn reach(name: &str) -> io::Result<UnixStream> {
    let path = format!("{name}.hold");
    // SAFETY: a new descriptor that is ours, and an address that is a live local of the stated size.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0);
        if socket < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = UnixStream::from(OwnedFd::from_raw_fd(socket));
        let mut address: libc::sockaddr_un = std::mem::zeroed();
        address.sun_family = libc::AF_UNIX as _;
        for (to, from) in address.sun_path.iter_mut().zip(OsStr::new(&path).as_bytes()) {
            *to = *from as _;
        }
        if libc::connect(socket, (&raw const address).cast(), size_of_val(&address) as _) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stream)
    }
}

/// The report of an Xbox 360 controller. Moonlight uses the same order of bits.
fn report(state: &GamepadState) -> [u8; 20] {
    let mut report = [0; 20];
    report[1] = 20;
    report[2..4].copy_from_slice(&(state.buttons as u16).to_le_bytes());
    report[4] = state.left_trigger;
    report[5] = state.right_trigger;
    for (place, value) in [state.left_x, state.left_y, state.right_x, state.right_y].into_iter().enumerate() {
        report[6 + 2 * place..][..2].copy_from_slice(&value.to_le_bytes());
    }
    report
}

impl Pads {
    pub fn new(python: PathBuf, program: PathBuf, guard: Arc<Guard>, server: Arc<MoonlightServer>) -> Self {
        Self { holder: [python, program], guard, server, pads: [const { None }; MOST], failed: [None; MOST] }
    }

    /// Passes on what gamepads do, and lets go of all of them at each None. Plugging one in can take
    /// a while, so this needs a thread of its own, or mouse and keyboard would wait.
    pub fn work(mut self, states: &Receiver<Option<GamepadState>>) {
        for state in states {
            match state {
                Some(state) => self.set(&state),
                None => self.release(),
            }
        }
    }

    fn plug(&self, index: usize) -> Result<UnixStream> {
        let name = name(index);
        let stream = match reach(&name) {
            Ok(stream) => stream,
            Err(_) => {
                if index > 0 {
                    self.add_port(&name)?;
                }
                self.hold(&name, index)?
            }
        };
        stream.set_write_timeout(Some(Duration::from_millis(200)))?;
        let (mut motors, server) = (stream.try_clone()?, self.server.clone());
        std::thread::Builder::new().name("vibration".into()).spawn(move || {
            let mut strength = [0; 64];
            while let Ok(2) = motors.read(&mut strength) {
                server.send_haptic_feedback(HapticFeedback::Rumble {
                    gamepad: index as u8,
                    low_frequency: u16::from(strength[0]) * 257,
                    high_frequency: u16::from(strength[1]) * 257,
                });
            }
        })?;
        tracing::info!(number = index + 1, "gamepad connected");
        Ok(stream)
    }

    /// Gives the running VM a USB port for one more controller, unless an earlier stream has.
    fn add_port(&self, name: &str) -> Result<()> {
        let address = json!({"type": "unix", "data": {"path": format!("{name}.sock")}});
        let mut qmp = Qmp::connect(&self.guard)?;
        let made = qmp.call(
            "chardev-add",
            json!({"id": name, "backend": {"type": "socket", "data": {"addr": address, "server": true, "wait": false}}}),
            None,
        );
        if made.is_ok() {
            qmp.call("device_add", json!({"driver": "usb-redir", "id": format!("{name}-usb"), "chardev": name, "bus": "usb.0"}), None)?;
        }
        Ok(())
    }

    fn hold(&self, name: &str, index: usize) -> Result<UnixStream> {
        let mut command = Command::new(&self.holder[0]);
        // Each needs its own serial number: with two alike, Windows ignores one.
        command.arg("-I").arg(&self.holder[1]).args(["--hold", &format!("{name}.sock"), &(index + 1).to_string()]);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: setsid may be called between fork and exec. It keeps the end of this
        // program or of a terminal from unplugging the controller.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            })
        };
        let mut child = command.spawn()?;
        std::thread::spawn(move || child.wait());
        for _ in 0..100 {
            if let Ok(stream) = reach(name) {
                return Ok(stream);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(reach(name)?)
    }

    fn set(&mut self, state: &GamepadState) {
        let index = usize::from(state.index);
        let Some(pad) = self.pads.get_mut(index) else { return };
        if !state.connected {
            // The holder lets go of all buttons. Windows keeps its controller.
            return drop(pad.take().map(|pad| pad.shutdown(std::net::Shutdown::Both)));
        }
        if pad.is_none() {
            if self.failed[index].is_some_and(|at| at.elapsed() < PAUSE) {
                return;
            }
            match self.plug(index) {
                Ok(stream) => self.pads[index] = Some(stream),
                Err(error) => {
                    self.failed[index] = Some(Instant::now());
                    return tracing::warn!("the gamepad can't be used: {error:#}");
                }
            }
        }
        if let Some(pad) = &mut self.pads[index]
            && pad.write_all(&report(state)).is_err()
        {
            self.pads[index] = None;
        }
    }

    /// The stream ended.
    fn release(&mut self) {
        for pad in self.pads.iter_mut().filter_map(Option::take) {
            let _ = pad.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use selene_moonlight::pad;

    #[test]
    fn writes_the_report_windows_expects() {
        let state = GamepadState {
            index: 0,
            connected: true,
            buttons: pad::A | pad::START | pad::PADDLE_1,
            left_trigger: 255,
            right_trigger: 1,
            left_x: -2,
            left_y: 0x1234,
            ..Default::default()
        };
        assert_eq!(report(&state)[..10], [0, 20, 0x10, 0x10, 255, 1, 0xfe, 0xff, 0x34, 0x12]);
        assert_eq!([name(0), name(3)], ["gamepad", "gamepad4"]);
    }
}
