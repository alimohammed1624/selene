//! The control stream: input from the client, vibration to the client, requests for key frames,
//! and the sign of life that decides whether a session goes on. Runs over ENet, and every
//! message is encrypted and authenticated.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use rusty_enet as enet;
use tracing::{debug, info, warn};

use crate::crypto::{aes_gcm_decrypt, aes_gcm_encrypt};
use crate::input::InputReader;
use crate::net::{self, Wake};
use crate::session::{NONCE, SessionKey, TAG};
use crate::types::{DisconnectReason, HapticFeedback, InputEvent};

/// Type of the outer, encrypted message.
const SEALED: u16 = 0x0001;
const HEAD: usize = 4;

// Types of the messages inside.
const INVALID_FRAMES: u16 = 0x0301;
const NEED_KEY_FRAME: u16 = 0x0302;
const INPUT: u16 = 0x0206;
const RUMBLE: u16 = 0x010B;
const RUMBLE_TRIGGERS: u16 = 0x5500;

/// Marks in the nonce for messages from the client and from the server.
const FROM_CLIENT: [u8; 2] = *b"CC";
const FROM_SERVER: [u8; 2] = *b"HC";

/// A client has this long to connect after the setup, and may be silent for this long.
const CONNECT_TIME: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(10);

/// ENet connections at once. The client needs one; a second may be a leftover of the first.
const CONNECTIONS: usize = 4;
const CHANNELS: usize = 64;
const MAX_MESSAGE: usize = 16 << 10;

pub enum ControlEvent {
    Connected,
    Input(Vec<InputEvent>),
    KeyFrameNeeded,
    Ended(DisconnectReason),
}

struct Session {
    number: u64,
    ip: IpAddr,
    key: Arc<SessionKey>,
}

#[derive(Default)]
struct State {
    session: Option<Arc<Session>>,
    sessions: u64,
    /// Newest vibration per gamepad and kind. A newer value replaces one that wasn't sent yet.
    vibration: BTreeMap<(u8, bool), HapticFeedback>,
}

struct Shared {
    state: Mutex<State>,
    wake: Wake,
    stop: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct ControlStream {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl ControlStream {
    /// `tell` gets the session's number with every event.
    pub fn bind(addr: SocketAddr, tell: impl Fn(u64, ControlEvent) + Send + 'static) -> Result<Self> {
        let socket = net::udp(addr, 256 << 10)?;
        socket.set_nonblocking(true)?;
        let shared = Arc::new(Shared { state: Mutex::default(), wake: Wake::new()?, stop: AtomicBool::new(false) });
        let running = shared.clone();
        let thread = thread::Builder::new().name("control".into()).spawn(move || run(&running, &socket, &tell))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// Gets ready for a client at this address. Returns the session's number.
    pub fn open(&self, ip: IpAddr, key: Arc<SessionKey>) -> u64 {
        let mut state = self.shared.state();
        state.sessions += 1;
        let number = state.sessions;
        state.session = Some(Arc::new(Session { number, ip, key }));
        state.vibration.clear();
        self.shared.wake.wake();
        number
    }

    /// Ends the session and tells the client.
    pub fn close(&self) {
        self.shared.state().session = None;
        self.shared.wake.wake();
    }

    pub fn vibrate(&self, feedback: HapticFeedback) {
        let place = match feedback {
            HapticFeedback::Rumble { gamepad, .. } => (gamepad, false),
            HapticFeedback::Triggers { gamepad, .. } => (gamepad, true),
        };
        let mut state = self.shared.state();
        if place.0 < 16 && state.session.is_some() {
            state.vibration.insert(place, feedback);
            self.shared.wake.wake();
        }
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake.wake();
    }
}

impl Drop for ControlStream {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Shared, socket: &UdpSocket, tell: &dyn Fn(u64, ControlEvent)) {
    let mut line: Option<Line> = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let wanted = shared.state().session.clone();
        if line.as_ref().map(|line| line.session.number) != wanted.as_ref().map(|session| session.number) {
            if let Some(old) = line.take() {
                old.hang_up();
            }
            line = wanted.and_then(|session| match Line::new(socket, session) {
                Ok(line) => Some(line),
                Err(error) => {
                    warn!(%error, "control stream not started");
                    None
                }
            });
        }
        let Some(current) = &mut line else {
            // Nobody is expected: throw away what arrives.
            while socket.recv_from(&mut [0; 16]).is_ok() {}
            shared.wake.wait_with(socket, net::TICK);
            continue;
        };
        let number = current.session.number;
        let vibration = std::mem::take(&mut shared.state().vibration);
        // The ENet crate is a translation from C. Whatever a stranger makes it do must not end
        // more than this session.
        let result = catch_unwind(AssertUnwindSafe(|| current.work(vibration.into_values(), tell)));
        let ended = result.unwrap_or_else(|_| {
            warn!("the control stream failed");
            Some(DisconnectReason::TimedOut)
        });
        if let Some(reason) = ended {
            let mut state = shared.state();
            if state.session.as_ref().is_some_and(|session| session.number == number) {
                state.session = None;
            }
            drop(state);
            tell(number, ControlEvent::Ended(reason));
            continue;
        }
        shared.wake.wait_with(socket, Duration::from_millis(10));
    }
    if let Some(line) = line {
        line.hang_up();
    }
}

/// The socket as ENet sees it: only datagrams from the expected address.
struct Filtered {
    socket: UdpSocket,
    ip: IpAddr,
}

impl enet::Socket for Filtered {
    type Address = SocketAddr;
    type Error = io::Error;

    fn send(&mut self, address: SocketAddr, buffer: &[u8]) -> io::Result<usize> {
        // A full buffer or an unreachable client is like a lost packet; ENet sends it again.
        Ok(self.socket.send_to(buffer, address).unwrap_or(0))
    }

    fn receive(&mut self, buffer: &mut [u8; enet::MTU_MAX]) -> io::Result<Option<(SocketAddr, enet::PacketReceived)>> {
        for _ in 0..64 {
            match self.socket.recv_from(buffer) {
                Ok((length, from)) if from.ip().to_canonical() == self.ip => {
                    return Ok(Some((from, enet::PacketReceived::Complete(length))));
                }
                Ok(_) => {}
                // Also "connection refused", which is an answer to something we sent earlier.
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }
}

/// The connection of one session.
struct Line {
    session: Arc<Session>,
    host: enet::Host<Filtered>,
    /// The connection that proved to know the key.
    peer: Option<enet::PeerID>,
    /// Last time a genuine message arrived, or when the session began.
    heard: Instant,
    register: Register,
    input: InputReader,
}

impl Line {
    fn new(socket: &UdpSocket, session: Arc<Session>) -> Result<Self> {
        let filtered = Filtered { socket: socket.try_clone()?, ip: session.ip.to_canonical() };
        // By itself, ENet takes the time of day. When that jumps, for example after a sleep of the computer,
        // it would think that the client hasn't answered for hours.
        let begin = Instant::now();
        let settings = enet::HostSettings {
            peer_limit: CONNECTIONS,
            channel_limit: CHANNELS,
            time: Box::new(move || begin.elapsed()),
            ..Default::default()
        };
        let mut host = enet::Host::new(filtered, settings).map_err(|error| anyhow!("ENet: {error}"))?;
        host.set_maximum_packet_size(MAX_MESSAGE).map_err(|error| anyhow!("ENet: {error}"))?;
        host.set_maximum_waiting_data(16 * MAX_MESSAGE).map_err(|error| anyhow!("ENet: {error}"))?;
        Ok(Self {
            session,
            host,
            peer: None,
            heard: Instant::now(),
            register: Register::default(),
            input: InputReader::default(),
        })
    }

    /// Handles what arrived and what has to go out. A reason means that the session is over.
    fn work(
        &mut self,
        vibration: impl Iterator<Item = HapticFeedback>,
        tell: &dyn Fn(u64, ControlEvent),
    ) -> Option<DisconnectReason> {
        let number = self.session.number;
        for _ in 0..512 {
            let event = match self.host.service() {
                Ok(Some(event)) => event.no_ref(),
                Ok(None) => break,
                Err(error) => {
                    debug!(%error, "ENet");
                    break;
                }
            };
            match event {
                enet::EventNoRef::Connect { peer, .. } => {
                    // A lost connection is noticed after 5 to 10 seconds.
                    self.host.peer_mut(peer).set_timeout(0, 5000, 10_000);
                }
                enet::EventNoRef::Disconnect { peer, .. } if self.peer == Some(peer) => {
                    let quiet = self.heard.elapsed() > Duration::from_secs(4);
                    return Some(if quiet { DisconnectReason::TimedOut } else { DisconnectReason::Normal });
                }
                enet::EventNoRef::Disconnect { .. } => {}
                enet::EventNoRef::Receive { peer, packet, .. } => {
                    let Some((kind, body)) = self.open_message(packet.data()) else {
                        debug!("control message that doesn't belong to this session");
                        continue;
                    };
                    self.heard = Instant::now();
                    if self.peer != Some(peer) {
                        if self.peer.is_none() {
                            info!("control stream connected");
                            tell(number, ControlEvent::Connected);
                        }
                        self.peer = Some(peer);
                    }
                    match kind {
                        INPUT => {
                            let events = self.input.read(&body);
                            if !events.is_empty() {
                                tell(number, ControlEvent::Input(events));
                            }
                        }
                        NEED_KEY_FRAME | INVALID_FRAMES => tell(number, ControlEvent::KeyFrameNeeded),
                        _ => {}
                    }
                }
            }
        }
        for feedback in vibration {
            self.send_vibration(feedback);
        }
        self.host.flush();
        let limit = if self.peer.is_some() { SILENCE } else { CONNECT_TIME };
        (self.heard.elapsed() > limit).then_some(DisconnectReason::TimedOut)
    }

    /// Checks and decrypts a message. None if it isn't from this session's client, or a repeat.
    fn open_message(&mut self, data: &[u8]) -> Option<(u16, Vec<u8>)> {
        let (number, message) = open_sealed(&self.session.key.key, FROM_CLIENT, data)?;
        if !self.register.sign_in(number) {
            return None;
        }
        let kind = u16::from_le_bytes(message.get(..2)?.try_into().ok()?);
        let length = usize::from(u16::from_le_bytes(message.get(2..HEAD)?.try_into().ok()?));
        let body = message.get(HEAD..)?.get(..length)?.to_vec();
        #[cfg(feature = "lab")]
        crate::lab::dump(&format!("control {kind:04x}"), &body);
        Some((kind, body))
    }

    fn send_vibration(&mut self, feedback: HapticFeedback) {
        let (kind, numbers) = match feedback {
            HapticFeedback::Rumble { gamepad, low_frequency, high_frequency } => {
                (RUMBLE, vec![0, 0, gamepad.into(), low_frequency, high_frequency])
            }
            HapticFeedback::Triggers { gamepad, left, right } => (RUMBLE_TRIGGERS, vec![gamepad.into(), left, right]),
        };
        let body: Vec<u8> = numbers.into_iter().flat_map(u16::to_le_bytes).collect();
        let Some(peer) = self.peer else { return };
        match seal(&self.session.key, kind, &body) {
            Ok(message) => {
                if let Err(error) = self.host.peer_mut(peer).send(0, &enet::Packet::reliable(message)) {
                    debug!(%error, "vibration not sent");
                }
            }
            Err(error) => warn!(%error, "vibration not sent"),
        }
    }

    /// Tells the client that this is the end.
    fn hang_up(mut self) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            for peer in self.host.connected_peers_mut() {
                peer.disconnect_now(0);
            }
            self.host.flush();
        }));
    }
}

fn nonce(number: u32, mark: [u8; 2]) -> [u8; NONCE] {
    let mut nonce = [0; NONCE];
    nonce[..4].copy_from_slice(&number.to_le_bytes());
    nonce[10..].copy_from_slice(&mark);
    nonce
}

/// Message: type 2, length of the rest 2, number 4, tag 16, encrypted data; little-endian.
fn open_sealed(key: &[u8; 16], mark: [u8; 2], data: &[u8]) -> Option<(u32, Vec<u8>)> {
    let (head, rest) = data.split_first_chunk::<HEAD>()?;
    let length = usize::from(u16::from_le_bytes([head[2], head[3]]));
    if u16::from_le_bytes([head[0], head[1]]) != SEALED || length > rest.len() {
        return None;
    }
    let (number, rest) = rest[..length].split_first_chunk()?;
    let (tag, sealed) = rest.split_first_chunk::<TAG>()?;
    let number = u32::from_le_bytes(*number);
    Some((number, aes_gcm_decrypt(key, &nonce(number, mark), tag, sealed).ok()?))
}

fn seal(key: &SessionKey, kind: u16, body: &[u8]) -> Result<Vec<u8>> {
    let mut plain = kind.to_le_bytes().to_vec();
    plain.extend_from_slice(&u16::try_from(body.len())?.to_le_bytes());
    plain.extend_from_slice(body);
    let number = key.next_control()?;
    let (tag, sealed) = aes_gcm_encrypt(&key.key, &nonce(number, FROM_SERVER), &plain)?;
    let mut message = SEALED.to_le_bytes().to_vec();
    message.extend_from_slice(&u16::try_from(4 + TAG + sealed.len())?.to_le_bytes());
    message.extend_from_slice(&number.to_le_bytes());
    message.extend_from_slice(&tag);
    message.extend_from_slice(&sealed);
    Ok(message)
}

/// How far a message may lag behind the newest one.
const LATEST: usize = 256;

/// The register of used message numbers. The client counts its messages, so a number that comes
/// a second time is a recording that somebody plays back. Every number has one fixed row, which
/// it shares only with numbers that are a multiple of [`LATEST`] away. That makes the register
/// as small after a million messages as after one.
struct Register {
    rows: [Option<u32>; LATEST],
    newest: Option<u32>,
}

impl Default for Register {
    fn default() -> Self {
        Self { rows: [None; LATEST], newest: None }
    }
}

impl Register {
    /// Signs a message in. False if its number was used, or is too old to tell.
    fn sign_in(&mut self, count: u32) -> bool {
        let lag = self.newest.map_or(0, |newest| newest.saturating_sub(count));
        let row = &mut self.rows[count as usize % LATEST];
        if lag as usize >= LATEST || *row == Some(count) {
            return false;
        }
        *row = Some(count);
        self.newest = self.newest.max(Some(count));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::hex_encode;

    #[test]
    fn messages_open_only_with_key_direction_and_all_bytes() {
        let key = SessionKey::new([9; 16], 0);
        let message = seal(&key, RUMBLE, &[1, 2, 3]).unwrap();
        assert_eq!(open_sealed(&key.key, FROM_SERVER, &message).unwrap(), (0, vec![0x0B, 1, 3, 0, 1, 2, 3]));
        // A message must not come back to us as if the client had sent it.
        assert!(open_sealed(&key.key, FROM_CLIENT, &message).is_none());
        assert!(open_sealed(&[8; 16], FROM_SERVER, &message).is_none());
        for n in 0..message.len() {
            assert!(open_sealed(&key.key, FROM_SERVER, &message[..n]).is_none());
            let mut changed = message.clone();
            changed[n] ^= 0x10;
            assert!(open_sealed(&key.key, FROM_SERVER, &changed).is_none(), "{}", hex_encode(&changed));
        }
    }

    #[test]
    fn a_number_counts_once() {
        let mut register = Register::default();
        for count in 0..2000 {
            assert!(register.sign_in(count));
            assert!(!register.sign_in(count));
        }
        // Also for those that share a row with newer ones.
        assert!((0..2000).all(|count| !register.sign_in(count)));
    }

    #[test]
    fn messages_may_overtake_each_other() {
        let mut register = Register::default();
        assert!([3, 0, 2, 1, 7, 5, 6, 4].into_iter().all(|count| register.sign_in(count)));
        assert!((0..8).all(|count| !register.sign_in(count)));
    }

    #[test]
    fn late_messages_are_refused_even_if_new() {
        let (mut register, reach) = (Register::default(), LATEST as u32);
        assert!(register.sign_in(1000));
        assert!(!register.sign_in(1000 - reach) && register.sign_in(1001 - reach));
        // The highest number is not a special case.
        assert!(register.sign_in(u32::MAX) && !register.sign_in(u32::MAX) && !register.sign_in(1001));
        assert!(register.sign_in(u32::MAX - 1));
    }
}
