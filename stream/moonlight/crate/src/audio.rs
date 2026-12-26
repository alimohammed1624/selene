//! Sound: finished Opus packets, optionally encrypted, with two parity packets after every four.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Result, ensure};
use tracing::{debug, info};

use crate::crypto::aes_cbc_encrypt;
use crate::net;
use crate::parity::Matrix;
use crate::session::{Invitation, SessionKey};

const RTP: usize = 12;
/// Second header, only in parity packets.
const PARITY_HEADER: usize = 12;
/// RTP payload types.
const OPUS: u8 = 97;
const PARITY: u8 = 127;

const DATA: usize = 4;
const EXTRA: usize = 2;
/// Bigger Opus packets don't fit the network, and no stereo setting needs them.
const MAX_OPUS: usize = 1275;

struct Session {
    invitation: Invitation,
    client: Option<SocketAddr>,
    packets: AudioPackets,
}

struct Shared {
    socket: UdpSocket,
    session: Mutex<Option<Session>>,
    stop: AtomicBool,
}

impl Shared {
    fn session(&self) -> MutexGuard<'_, Option<Session>> {
        self.session.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct AudioStream {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl AudioStream {
    pub fn bind(addr: SocketAddr) -> Result<Self> {
        let socket = net::udp(addr, 256 << 10)?;
        socket.set_write_timeout(Some(Duration::from_millis(5)))?;
        let shared = Arc::new(Shared { socket, session: Mutex::new(None), stop: AtomicBool::new(false) });
        let listening = shared.clone();
        let thread = thread::Builder::new().name("audio-listen".into()).spawn(move || listen(&listening))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// Gets ready for a client. With `key`, the sound is encrypted.
    pub fn open(&self, invitation: Invitation, key: Option<Arc<SessionKey>>) {
        *self.shared.session() = Some(Session { invitation, client: None, packets: AudioPackets::new(key) });
    }

    pub fn close(&self) {
        *self.shared.session() = None;
    }

    /// Sends one Opus packet of `milliseconds`. False when nobody listens.
    ///
    /// Parity needs packets of one size. Use a constant bitrate; smaller packets are filled up
    /// to the biggest size seen, as RFC 6716 allows.
    pub fn send(&self, opus: &[u8], milliseconds: u32) -> Result<bool> {
        ensure!((1..=MAX_OPUS).contains(&opus.len()), "Opus packet of {} bytes", opus.len());
        let mut session = self.shared.session();
        let Some(Session { client: Some(client), packets, .. }) = &mut *session else { return Ok(false) };
        for packet in packets.add(opus, milliseconds)? {
            if let Err(error) = self.shared.socket.send_to(&packet, *client) {
                debug!(%error, "sound packet not sent");
            }
        }
        Ok(true)
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn listen(shared: &Shared) {
    let mut packet = [0; 64];
    while !shared.stop.load(Ordering::Relaxed) {
        if !net::readable(&shared.socket, net::TICK) {
            continue;
        }
        let Ok((length, from)) = shared.socket.recv_from(&mut packet) else { continue };
        #[cfg(feature = "lab")]
        crate::lab::dump("audio-ping", &packet[..length]);
        if let Some(session) = &mut *shared.session()
            && session.client != Some(from)
            && net::is_invited(&session.invitation, from, &packet[..length])
        {
            info!(%from, "audio client found");
            session.client = Some(from);
        }
    }
}

/// Makes the packets of one session.
struct AudioPackets {
    key: Option<Arc<SessionKey>>,
    sequence: u16,
    time: u32,
    /// Every packet is filled up to this size.
    size: usize,
    /// Contents of the block so far, and time of its first packet.
    block: Vec<Vec<u8>>,
    block_time: u32,
    matrix: Matrix,
}

impl AudioPackets {
    fn new(key: Option<Arc<SessionKey>>) -> Self {
        Self { key, sequence: 0, time: 0, size: 0, block: Vec::new(), block_time: 0, matrix: Matrix::sound() }
    }

    fn add(&mut self, opus: &[u8], milliseconds: u32) -> Result<Vec<Vec<u8>>> {
        self.size = self.size.max(opus.len());
        let mut content = fill_up(opus, self.size);
        if let Some(key) = &self.key {
            let mut start = [0; 16];
            start[..4].copy_from_slice(&key.key_id.wrapping_add(self.sequence.into()).to_be_bytes());
            content = aes_cbc_encrypt(&key.key, &start, &content)?;
        }
        let mut packets = vec![header(OPUS, self.sequence, self.time)];
        packets[0].extend_from_slice(&content);

        if self.block.is_empty() {
            self.block_time = self.time;
        }
        self.block.push(content);
        if self.block.len() == DATA {
            // The size can change only when it grows, so this skips a few blocks at most.
            if self.block.iter().all(|part| part.len() == self.block[0].len()) {
                let first = self.sequence.wrapping_sub(DATA as u16 - 1);
                for row in 0..EXTRA {
                    packets.push(self.parity(row, first));
                }
            }
            self.block.clear();
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.time = self.time.wrapping_add(milliseconds);
        Ok(packets)
    }

    fn parity(&self, row: usize, first: u16) -> Vec<u8> {
        #[cfg(feature = "lab")]
        let kind = match crate::lab::knob("parity_type", PARITY.into()) {
            // Tries another number every half second, to find the one the client understands.
            -1 => (crate::lab::knob("parity_base", 0) as u32 + self.time / 500 % 32) as u8,
            number => number as u8,
        };
        #[cfg(not(feature = "lab"))]
        let kind = PARITY;
        let mut packet = header(kind, first.wrapping_add((DATA + row) as u16), self.block_time);
        packet.extend_from_slice(&[row as u8, OPUS]);
        packet.extend_from_slice(&first.to_be_bytes());
        packet.extend_from_slice(&self.block_time.to_be_bytes());
        packet.extend_from_slice(&[0; 4]);
        packet.resize(RTP + PARITY_HEADER + self.block[0].len(), 0);
        self.matrix.parity(row, self.block.iter().map(Vec::as_slice), &mut packet[RTP + PARITY_HEADER..]);
        packet
    }
}

fn header(kind: u8, sequence: u16, time: u32) -> Vec<u8> {
    let mut packet = vec![0x80, kind];
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.extend_from_slice(&time.to_be_bytes());
    packet.extend_from_slice(&[0; 4]); // source number
    packet
}

/// Makes an Opus packet `size` bytes long without changing the sound (RFC 6716, section 3.2.5).
/// Packets that hold more than one frame are left alone.
fn fill_up(opus: &[u8], size: usize) -> Vec<u8> {
    let Some(mut fill) = size.checked_sub(opus.len()).filter(|fill| *fill > 0) else { return opus.to_vec() };
    if opus[0] & 3 != 0 {
        return opus.to_vec();
    }
    let mut packet = Vec::with_capacity(size);
    packet.extend_from_slice(&[opus[0] | 3, 1]);
    fill -= 1;
    if fill > 0 {
        packet[1] |= 0x40;
        while fill > 255 {
            packet.push(255); // 254 bytes, and another length byte follows
            fill -= 255;
        }
        packet.push(fill as u8 - 1);
    }
    packet.extend_from_slice(&opus[1..]);
    packet.resize(size, 0);
    packet
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::aes_cbc_decrypt;
    use crate::parity::tests::rebuild;

    /// Undoes `fill_up` by the rules of the RFC.
    fn unfill(packet: &[u8]) -> Vec<u8> {
        if packet[0] & 3 != 3 {
            return packet.to_vec();
        }
        assert_eq!(packet[1] & 0x3F, 1);
        let (mut at, mut fill) = (2, 0);
        let mut more = packet[1] & 0x40 != 0;
        while more {
            let n = usize::from(packet[at]);
            at += 1;
            fill += n.min(254);
            more = n == 255;
        }
        [&[packet[0] & !3], &packet[at..packet.len() - fill]].concat()
    }

    #[test]
    fn filling_up_keeps_the_sound() {
        let opus: Vec<u8> = (0..60).map(|n| n * 4).collect();
        for size in 60..1000 {
            let filled = fill_up(&opus, size);
            assert_eq!(filled.len(), size);
            assert_eq!(unfill(&filled), opus);
        }
        assert_eq!(fill_up(&[1, 2, 3], 10), [1, 2, 3]);
    }

    #[test]
    fn encrypted_packets_and_parity_fit_together() {
        let key = Arc::new(SessionKey::new([5; 16], u32::MAX - 1));
        let mut packets = AudioPackets::new(Some(key.clone()));
        let sounds: Vec<Vec<u8>> = (0..4u8).map(|n| [&[4u8][..], &vec![n; 50 - usize::from(n)]].concat()).collect();
        let sent: Vec<Vec<u8>> = sounds.iter().flat_map(|sound| packets.add(sound, 5).unwrap()).collect();
        assert_eq!(sent.len(), 6);
        let mut parts: Vec<_> = sent[..4].iter().map(|p| Some(p[RTP..].to_vec())).collect();
        parts.extend(sent[4..].iter().map(|p| Some(p[RTP + PARITY_HEADER..].to_vec())));
        (parts[1], parts[2]) = (None, None);
        assert!(rebuild(&Matrix::sound(), &mut parts));
        for (n, sound) in sounds.iter().enumerate() {
            let mut start = [0; 16];
            start[..4].copy_from_slice(&(u32::MAX - 1).wrapping_add(n as u32).to_be_bytes());
            let plain = aes_cbc_decrypt(&key.key, &start, parts[n].as_ref().unwrap()).unwrap();
            assert_eq!(&unfill(&plain), sound);
        }
    }

    #[test]
    fn a_block_of_mixed_sizes_has_no_parity() {
        let mut packets = AudioPackets::new(None);
        let counts: Vec<usize> =
            [10, 20, 20, 20, 5, 6, 20, 1].map(|size| packets.add(&vec![4; size], 5).unwrap().len()).to_vec();
        assert_eq!(counts, [1, 1, 1, 1, 1, 1, 1, 3]);
    }

    #[test]
    fn unusable_sizes_are_errors() {
        let stream = AudioStream::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        assert!(stream.send(&[], 5).is_err());
        assert!(stream.send(&[0; 2000], 5).is_err());
        assert!(!stream.send(&[0; 100], 5).unwrap());
    }
}
