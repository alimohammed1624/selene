//! The picture: cuts encoded frames into packets, adds error correction, encrypts, and sends
//! them spread over a part of the frame time.

use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
use tracing::{debug, info};

use crate::net;
use crate::parity::{MAX_BLOCK, Matrix};
use crate::session::{Invitation, NONCE, Sealer, SessionKey, TAG};

/// RTP header, with four unused bytes at the end.
const RTP: usize = 16;
/// Header of the stream itself, behind the RTP header.
const HEADER: usize = 16;
/// Stands in front of the encoded data of every frame.
const FRAME_START: usize = 8;
/// In front of every encrypted packet: nonce, frame number, tag.
const SEAL: usize = NONCE + 4 + TAG;
/// The number of a block has two bits.
const MAX_BLOCKS: usize = 4;

/// At most this much waits for sending. More means that the network can't follow.
const QUEUE_FRAMES: usize = 4;
const QUEUE_BYTES: usize = 8 << 20;
/// Packets that leave without a pause between them.
const BURST: usize = 12;
/// Never faster than about 1 Gbit/s, so that a big key frame doesn't overrun a home network.
const BYTES_PER_MICROSECOND: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoStreamParams {
    /// Bytes per packet, without the RTP header.
    pub packet_size: usize,
    /// Parity packets per hundred data packets.
    pub fec_percentage: u8,
    /// Smallest number of parity packets per block.
    pub min_required_fec_packets: usize,
    pub fps_num: u32,
    pub fps_den: u32,
    /// Part of the frame time over which a frame is spread, and its upper limit.
    pub pacing_fraction: f64,
    pub max_pacing_us: u64,
}

impl Default for VideoStreamParams {
    fn default() -> Self {
        Self {
            packet_size: 1024,
            fec_percentage: 20,
            min_required_fec_packets: 2,
            fps_num: 60,
            fps_den: 1,
            pacing_fraction: 0.25,
            max_pacing_us: 2500,
        }
    }
}

/// What became of a frame given to [`VideoStream::send_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoSendResult {
    Queued {
        data_packets: usize,
        parity_packets: usize,
    },
    /// No client is watching.
    NoClient,
    /// The client can't decode this frame: a key frame has to come first.
    NeedsKeyFrame,
    /// The network is too slow. Waiting frames were thrown away; a key frame has to come next.
    TooSlow,
}

struct Frame {
    data: Vec<u8>,
    key: bool,
    /// 90 kHz clock.
    time: u32,
    /// Time the host needed for the frame, in tenths of a millisecond.
    host_time: u16,
}

struct Session {
    invitation: Invitation,
    client: Option<SocketAddr>,
    params: VideoStreamParams,
    key: Option<Arc<SessionKey>>,
    needs_key_frame: bool,
    /// Tells the sending thread that it must start anew.
    number: u64,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    sessions: u64,
    queue: VecDeque<Frame>,
    queued_bytes: usize,
    params: VideoStreamParams,
}

impl State {
    fn forget_queue(&mut self) {
        self.queue.clear();
        self.queued_bytes = 0;
    }
}

struct Shared {
    socket: UdpSocket,
    state: Mutex<State>,
    news: Condvar,
    stop: AtomicBool,
    /// Asks the program for a key frame.
    want_key_frame: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct VideoStream {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl VideoStream {
    pub fn bind(addr: SocketAddr, want_key_frame: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let socket = net::udp(addr, 2 << 20)?;
        // Sending only waits when the send buffer is full. Then the frame is late anyway.
        socket.set_write_timeout(Some(Duration::from_millis(20)))?;
        let shared = Arc::new(Shared {
            socket,
            state: Mutex::default(),
            news: Condvar::new(),
            stop: AtomicBool::new(false),
            want_key_frame: Box::new(want_key_frame),
        });
        let mut stream = Self { shared: shared.clone(), threads: Vec::new() };
        let listening = shared.clone();
        for (name, run) in [
            ("video-listen", Box::new(move || listen(&listening)) as Box<dyn FnOnce() + Send>),
            ("video-send", Box::new(move || send(&shared))),
        ] {
            stream.threads.push(thread::Builder::new().name(name.into()).spawn(run)?);
        }
        Ok(stream)
    }

    /// Gets ready for a client, which has to show the word of the invitation. With `key`, every
    /// packet is encrypted.
    pub fn open(&self, invitation: Invitation, params: VideoStreamParams, key: Option<Arc<SessionKey>>) {
        let mut state = self.shared.state();
        state.forget_queue();
        state.sessions += 1;
        state.params = params;
        let number = state.sessions;
        state.session = Some(Session { invitation, client: None, params, key, needs_key_frame: true, number });
    }

    pub fn close(&self) {
        let mut state = self.shared.state();
        state.forget_queue();
        state.session = None;
    }

    /// The next frame must be a key frame, because the client lost something.
    pub fn need_key_frame(&self) {
        (self.shared.want_key_frame)();
    }

    pub fn params(&self) -> VideoStreamParams {
        self.shared.state().params
    }

    /// Changes settings of the running stream.
    pub fn tune(&self, change: impl FnOnce(&mut VideoStreamParams)) -> VideoStreamParams {
        let mut state = self.shared.state();
        let mut params = state.params;
        change(&mut params);
        params.packet_size = state.params.packet_size;
        state.params = params;
        if let Some(session) = &mut state.session {
            session.params = params;
        }
        params
    }

    pub fn set_send_buffer(&self, bytes: i32) {
        net::set_send_buffer(&self.shared.socket, bytes);
    }

    /// Queues one encoded frame. Never waits for the network.
    ///
    /// `time_us` is when the picture was made, on any steady clock. `host_us` is how long this
    /// side needed for it; Moonlight shows it in its statistics.
    pub fn send_frame(&self, data: &[u8], key: bool, time_us: u64, host_us: u64) -> Result<VideoSendResult> {
        ensure!(!data.is_empty(), "empty video frame");
        let mut state = self.shared.state();
        let state = &mut *state;
        let Some(session) = &mut state.session else { return Ok(VideoSendResult::NoClient) };
        if session.client.is_none() {
            return Ok(VideoSendResult::NoClient);
        }
        if session.needs_key_frame && !key {
            return Ok(VideoSendResult::NeedsKeyFrame);
        }
        let plan = match Plan::new(data.len(), &session.params) {
            Ok(plan) => plan,
            Err(error) => {
                session.needs_key_frame = true;
                (self.shared.want_key_frame)();
                return Err(error);
            }
        };
        if state.queue.len() >= QUEUE_FRAMES || state.queued_bytes + data.len() > QUEUE_BYTES {
            session.needs_key_frame = !key;
            state.queue.clear();
            state.queued_bytes = 0;
            if !key {
                debug!("video queue full, waiting for a key frame");
                (self.shared.want_key_frame)();
                return Ok(VideoSendResult::TooSlow);
            }
        }
        session.needs_key_frame = false;
        state.queued_bytes += data.len();
        state.queue.push_back(Frame {
            data: data.to_vec(),
            key,
            time: (time_us.wrapping_mul(9) / 100) as u32,
            host_time: (host_us / 100).min(u16::MAX.into()) as u16,
        });
        self.shared.news.notify_all();
        Ok(VideoSendResult::Queued {
            data_packets: plan.blocks.iter().map(|block| block.data).sum(),
            parity_packets: plan.blocks.iter().map(|block| block.parity).sum(),
        })
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.news.notify_all();
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.stop();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Learns the client's address from the packets it sends to open its firewall.
fn listen(shared: &Shared) {
    let mut packet = [0; 64];
    while !shared.stop.load(Ordering::Relaxed) {
        if !net::readable(&shared.socket, net::TICK) {
            continue;
        }
        let Ok((length, from)) = shared.socket.recv_from(&mut packet) else { continue };
        #[cfg(feature = "lab")]
        crate::lab::dump("video-ping", &packet[..length]);
        let mut state = shared.state();
        let Some(session) = &mut state.session else { continue };
        if session.client == Some(from) || !net::is_invited(&session.invitation, from, &packet[..length]) {
            continue;
        }
        info!(%from, "video client found");
        session.client = Some(from);
        session.needs_key_frame = true;
        state.forget_queue();
        drop(state);
        (shared.want_key_frame)();
    }
}

fn send(shared: &Shared) {
    let mut current: Option<(u64, Packetizer)> = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let (frame, client, params, key, number) = {
            let state = shared.state();
            let waiting = shared.news.wait_timeout_while(state, net::TICK, |state| {
                state.queue.is_empty() && !shared.stop.load(Ordering::Relaxed)
            });
            let mut state = waiting.unwrap_or_else(|poisoned| poisoned.into_inner()).0;
            let Some(frame) = state.queue.pop_front() else { continue };
            state.queued_bytes = state.queued_bytes.saturating_sub(frame.data.len());
            let Some(session) = &state.session else { continue };
            let Some(client) = session.client else { continue };
            (frame, client, session.params, session.key.clone(), session.number)
        };
        if current.as_ref().is_none_or(|(old, _)| *old != number) {
            match Packetizer::new(key) {
                Ok(new) => current = Some((number, new)),
                Err(error) => {
                    tracing::error!(%error, "video encryption is not available");
                    continue;
                }
            }
        }
        let Some((_, packetizer)) = &mut current else { continue };
        match packetizer.packets(&frame, &params) {
            Ok(packets) => transmit(shared, client, &params, packets),
            Err(error) => debug!(%error, "frame not sent"),
        }
    }
}

fn transmit(shared: &Shared, client: SocketAddr, params: &VideoStreamParams, packets: Packets<'_>) {
    let bytes = packets.bytes.len();
    let frame_us = 1e6 * f64::from(params.fps_den.max(1)) / f64::from(params.fps_num.max(1));
    let window = (frame_us * params.pacing_fraction.clamp(0.0, 1.0)).min(params.max_pacing_us as f64);
    let window = window.max((bytes / BYTES_PER_MICROSECOND) as f64).min(frame_us);
    let start = Instant::now();
    let count = bytes / packets.length;
    for (n, packet) in packets.bytes.chunks_exact(packets.length).enumerate() {
        if n > 0 && n % BURST == 0 {
            let due = start + Duration::from_micros((window * n as f64 / count as f64) as u64);
            thread::sleep(due.saturating_duration_since(Instant::now()));
            if shared.stop.load(Ordering::Relaxed) {
                return;
            }
        }
        if let Err(error) = shared.socket.send_to(packet, client) {
            debug!(%error, "rest of a frame not sent");
            return;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    data: usize,
    parity: usize,
    /// Parity per hundred, as the client is told. It calculates `parity` from this.
    percent: usize,
}

/// How a frame is cut up.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    /// Room for encoded data in one packet.
    room: usize,
    blocks: Vec<Block>,
}

impl Plan {
    fn new(length: usize, params: &VideoStreamParams) -> Result<Self> {
        ensure!((HEADER + FRAME_START + 1..=2048).contains(&params.packet_size), "unusable video packet size");
        let room = params.packet_size - HEADER;
        let packets = (FRAME_START + length).div_ceil(room);
        let wanted = usize::from(params.fec_percentage.min(100));
        // A frame that is too big with parity goes without: arriving is better than nothing.
        share_out(packets, wanted, params.min_required_fec_packets)
            .or_else(|| share_out(packets, 0, params.min_required_fec_packets))
            .map(|blocks| Self { room, blocks })
            .ok_or_else(|| anyhow!("a video frame of {length} bytes is too big for this connection"))
    }
}

/// Shares packets out to as few blocks as possible, evenly. None if they don't fit into a frame.
fn share_out(packets: usize, percent: usize, least_parity: usize) -> Option<Vec<Block>> {
    // `data` packets need `data * percent / 100` more, and together they fill at most one block:
    // data * (100 + percent) / 100 <= MAX_BLOCK. Rounding the parity up changes nothing, because
    // MAX_BLOCK - data is a whole number.
    let fullest = MAX_BLOCK * 100 / (100 + percent);
    let blocks = packets.div_ceil(fullest);
    (blocks <= MAX_BLOCKS)
        .then(|| (0..blocks).map(|n| Block::new((packets + n) / blocks, percent, least_parity)).collect())
}

impl Block {
    /// Unless parity is off, a small block gets at least `least_parity` parity packets, by telling
    /// the client a higher percentage. It has to fit into one byte, and the block into its limit.
    fn new(data: usize, percent: usize, least_parity: usize) -> Self {
        let for_least = if percent == 0 { 0 } else { (least_parity * 100).div_ceil(data) };
        let that_fits = (MAX_BLOCK - data) * 100 / data;
        let percent = percent.max(for_least).min(that_fits).min(u8::MAX.into());
        Self { data, parity: repair_packets(data, percent), percent }
    }
}

/// The client uses the same rounding to find out how many parity packets there are.
fn repair_packets(data: usize, percent: usize) -> usize {
    (data * percent).div_ceil(100)
}

/// Finished packets of one frame, one behind the other, all of the same length.
struct Packets<'a> {
    bytes: &'a [u8],
    length: usize,
}

/// Turns the frames of one session into packets.
struct Packetizer {
    frame_number: u32,
    packet_number: u32,
    sequence: u16,
    sealing: Option<(Arc<SessionKey>, Sealer)>,
    buffer: Vec<u8>,
}

impl Packetizer {
    fn new(key: Option<Arc<SessionKey>>) -> Result<Self> {
        let sealing = match key {
            Some(key) => Some((key.clone(), Sealer::new(&key.key)?)),
            None => None,
        };
        // Frame numbers start at one.
        Ok(Self { frame_number: 1, packet_number: 0, sequence: 0, sealing, buffer: Vec::new() })
    }

    fn packets(&mut self, frame: &Frame, params: &VideoStreamParams) -> Result<Packets<'_>> {
        let plan = Plan::new(frame.data.len(), params)?;
        let seal = if self.sealing.is_some() { SEAL } else { 0 };
        let length = seal + RTP + HEADER + plan.room;
        let count: usize = plan.blocks.iter().map(|block| block.data + block.parity).sum();
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.clear();
        buffer.resize(count * length, 0);

        #[cfg(feature = "lab")]
        if crate::lab::knob("plans", 0) != 0 {
            let blocks: Vec<_> = plan.blocks.iter().map(|b| format!("{}+{}", b.data, b.parity)).collect();
            eprintln!("LAB plan {} bytes {} blocks {}", self.frame_number, frame.data.len(), blocks.join(" "));
        }
        let mut content = Content::new(frame);
        let mut rest = buffer.as_mut_slice();
        for (number, block) in plan.blocks.iter().enumerate() {
            let (part, after) = rest.split_at_mut((block.data + block.parity) * length);
            rest = after;
            let (data, parity) = part.split_at_mut(block.data * length);
            for (index, packet) in data.chunks_exact_mut(length).enumerate() {
                let packet = &mut packet[seal..];
                content.fill(&mut packet[RTP + HEADER..]);
                let mut flags = 1; // carries picture data
                // Every block has a start and an end mark. The client checks them after a repair.
                flags |= if index == 0 { 4 } else { 0 };
                flags |= if index + 1 == block.data { 2 } else { 0 };
                self.header(packet, frame, Some(flags), (number, plan.blocks.len()), index, block);
            }
            let matrix = Matrix::video(block.data, block.parity)?;
            for (index, packet) in parity.chunks_exact_mut(length).enumerate() {
                let packet = &mut packet[seal..];
                // Over whole packets, including their headers.
                matrix.parity(index, data.chunks_exact(length).map(|data| &data[seal..]), packet);
                self.header(packet, frame, None, (number, plan.blocks.len()), block.data + index, block);
            }
        }
        if let Some((key, sealer)) = &mut self.sealing {
            for packet in buffer.chunks_exact_mut(length) {
                let (front, body) = packet.split_at_mut(SEAL);
                let nonce = key.next_video();
                let tag = sealer.seal(&nonce, body)?;
                front[..NONCE].copy_from_slice(&nonce);
                front[NONCE..NONCE + 4].copy_from_slice(&self.frame_number.to_le_bytes());
                front[NONCE + 4..].copy_from_slice(&tag);
            }
        }
        self.frame_number = self.frame_number.wrapping_add(1);
        self.buffer = buffer;
        Ok(Packets { bytes: &self.buffer, length })
    }

    /// Writes both headers of one packet. `index` counts the packets of the block; `flags` are for
    /// data packets only.
    fn header(
        &mut self,
        packet: &mut [u8],
        frame: &Frame,
        flags: Option<u8>,
        place: (usize, usize),
        index: usize,
        block: &Block,
    ) {
        // Places of the numbers in the header, in bits.
        let (at_number, at_block, at_last) = (8, 4, 6);
        let (at_percent, at_index, at_data) = (4, 12, 22);
        #[cfg(feature = "lab")]
        let (at_number, at_block, at_last) = (
            crate::lab::knob("at_number", at_number) as u32,
            crate::lab::knob("at_block", at_block as i64) as usize,
            crate::lab::knob("at_last", at_last as i64) as usize,
        );
        #[cfg(feature = "lab")]
        let (at_percent, at_index, at_data) = (
            crate::lab::knob("at_percent", at_percent) as u32,
            crate::lab::knob("at_index", at_index) as u32,
            crate::lab::knob("at_data", at_data) as u32,
        );
        packet[0] = 0x90; // RTP version 2, with extension
        packet[1] = 0;
        packet[2..4].copy_from_slice(&self.sequence.to_be_bytes());
        packet[4..8].copy_from_slice(&frame.time.to_be_bytes());
        let header = &mut packet[RTP..RTP + HEADER];
        header[4..8].copy_from_slice(&self.frame_number.to_le_bytes());
        // The client restores these two fields of a lost packet, so parity packets have parity
        // here. Only data packets are counted: a gap inside a frame would make it invalid.
        if let Some(flags) = flags {
            header[..4].copy_from_slice(&(self.packet_number << at_number).to_le_bytes());
            header[8] = flags;
            self.packet_number = self.packet_number.wrapping_add(1);
        }
        header[11] = (place.0 << at_block | (place.1 - 1) << at_last) as u8;
        let numbers =
            (index as u32) << at_index | (block.data as u32) << at_data | (block.percent as u32) << at_percent;
        header[12..].copy_from_slice(&numbers.to_le_bytes());
        self.sequence = self.sequence.wrapping_add(1);
    }
}

/// The start of a frame and its encoded data, as one row of bytes.
struct Content<'a> {
    start: [u8; FRAME_START],
    given: usize,
    data: &'a [u8],
}

impl<'a> Content<'a> {
    fn new(frame: &'a Frame) -> Self {
        // Type of this header, host time, and kind of frame: 2 is a key frame. Moonlight 6.2.0
        // ignores the kind and the other bytes for H.264 and HEVC.
        let mut start = [1, 0, 0, if frame.key { 2 } else { 1 }, 0, 0, 0, 0];
        start[1..3].copy_from_slice(&frame.host_time.to_le_bytes());
        #[cfg(feature = "lab")]
        {
            start[0] = crate::lab::knob("start0", 1) as u8;
            start[3] = crate::lab::knob(if frame.key { "kind_key" } else { "kind_delta" }, start[3].into()) as u8;
        }
        Self { start, given: 0, data: &frame.data }
    }

    fn fill(&mut self, mut out: &mut [u8]) {
        while self.given < FRAME_START && !out.is_empty() {
            out[0] = self.start[self.given];
            self.given += 1;
            out = &mut out[1..];
        }
        let (now, later) = self.data.split_at(self.data.len().min(out.len()));
        out[..now.len()].copy_from_slice(now);
        self.data = later;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parity::tests::rebuild;
    use std::sync::atomic::AtomicUsize;

    fn params(packet_size: usize, percent: u8, least: usize) -> VideoStreamParams {
        VideoStreamParams {
            packet_size,
            fec_percentage: percent,
            min_required_fec_packets: least,
            ..Default::default()
        }
    }

    fn frame(length: usize) -> Frame {
        Frame { data: (0..length).map(|n| (n * 7 + n / 251) as u8).collect(), key: true, time: 9, host_time: 44 }
    }

    /// What a client does: decrypt, sort into blocks, repair, put together.
    fn receive(packets: &[Vec<u8>], key: Option<&[u8; 16]>, lost: impl Fn(usize) -> bool) -> Option<Vec<u8>> {
        let mut blocks: Vec<Vec<Option<Vec<u8>>>> = vec![Vec::new(); MAX_BLOCKS];
        let mut counts = [(0, 0); MAX_BLOCKS];
        let mut last_block = 0;
        for (n, packet) in packets.iter().enumerate() {
            let packet = match key {
                Some(key) => {
                    let tag = packet[NONCE + 4..SEAL].try_into().unwrap();
                    crate::crypto::aes_gcm_decrypt(key, &packet[..NONCE], tag, &packet[SEAL..]).unwrap()
                }
                None => packet.clone(),
            };
            let numbers = u32::from_le_bytes(packet[28..32].try_into().unwrap()) as usize;
            let (block, data, percent) = (usize::from(packet[27] >> 4 & 3), numbers >> 22, numbers >> 4 & 0xFF);
            assert_eq!(numbers >> 12 & 0x3FF, blocks[block].len());
            last_block = usize::from(packet[27] >> 6);
            counts[block] = (data, repair_packets(data, percent));
            blocks[block].push((!lost(n)).then_some(packet));
        }
        let mut content = Vec::new();
        for (block, (data, parity)) in blocks.iter_mut().zip(counts).take(last_block + 1) {
            assert_eq!(block.len(), data + parity);
            if !rebuild(&Matrix::video(data, parity).unwrap(), block) {
                return None;
            }
            for (n, packet) in block[..data].iter().flatten().enumerate() {
                let marks = 1 | if n == 0 { 4 } else { 0 } | if n + 1 == data { 2 } else { 0 };
                assert_eq!(packet[24], marks);
                content.extend_from_slice(&packet[32..]);
            }
        }
        Some(content.split_off(FRAME_START))
    }

    fn cut(packetizer: &mut Packetizer, frame: &Frame, params: &VideoStreamParams) -> Vec<Vec<u8>> {
        let packets = packetizer.packets(frame, params).unwrap();
        packets.bytes.chunks_exact(packets.length).map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn frames_survive_loss_with_and_without_encryption() {
        let key = Arc::new(SessionKey::new([3; 16], 0));
        for key in [None, Some(key)] {
            let mut packetizer = Packetizer::new(key.clone()).unwrap();
            for length in [1, 1335, 1336, 1337, 20_000, 290_000, 1_000_000] {
                let frame = frame(length);
                let packets = cut(&mut packetizer, &frame, &params(1360, 20, 2));
                let key = key.as_ref().map(|key| &key.key);
                // Zeros fill the last packet.
                let whole = |content: Vec<u8>| {
                    content[..length] == frame.data && content[length..].iter().all(|byte| *byte == 0)
                };
                assert!(whole(receive(&packets, key, |_| false).unwrap()));
                assert!(whole(receive(&packets, key, |n| n % 7 == 1).unwrap()), "{length}");
                // Small frames have as many parity packets as data, so they survive even this.
                assert!(length < 20_000 || receive(&packets, key, |n| n % 2 == 0).is_none());
            }
        }
    }

    #[test]
    fn blocks_stay_within_their_limits() {
        for size in [32, 1024, 1360, 1456] {
            for percent in [0, 1, 20, 50, 100, 255] {
                for length in [1, 7, 1000, 100_000, 400_000, 900_000, 1_300_000] {
                    let Ok(plan) = Plan::new(length, &params(size, percent, 2)) else { continue };
                    assert!(plan.blocks.len() <= MAX_BLOCKS);
                    let data: usize = plan.blocks.iter().map(|block| block.data).sum();
                    assert_eq!(data, (length + FRAME_START).div_ceil(plan.room));
                    for block in plan.blocks {
                        assert!(block.data > 0 && block.data + block.parity <= MAX_BLOCK && block.percent <= 255);
                    }
                }
            }
        }
    }

    #[test]
    fn frames_use_as_few_blocks_as_the_limits_allow() {
        for percent in 0..=100 {
            // What fits into one block, found by trying.
            let fullest =
                (1..=MAX_BLOCK).filter(|data| data + repair_packets(*data, percent) <= MAX_BLOCK).max().unwrap();
            for packets in 1..=MAX_BLOCKS * MAX_BLOCK + 1 {
                let Some(blocks) = share_out(packets, percent, 2) else {
                    assert!(packets > MAX_BLOCKS * fullest);
                    continue;
                };
                assert_eq!(blocks.len(), packets.div_ceil(fullest));
                assert_eq!(blocks.iter().map(|block| block.data).sum::<usize>(), packets);
                let sizes = blocks.iter().map(|block| block.data);
                assert!(sizes.clone().max().unwrap() - sizes.min().unwrap() <= 1);
                for Block { data, parity, percent: told } in blocks {
                    assert!(data + parity <= MAX_BLOCK && told <= 255 && parity == repair_packets(data, told));
                    // All the parity that was asked for, unless the block is full.
                    assert!(parity >= repair_packets(data, percent).min(MAX_BLOCK - data));
                    assert!(percent == 0 || parity >= 2 || data > MAX_BLOCK - 2);
                }
            }
        }
        // One packet more than four full blocks is too much: 4 * 255 without parity, 4 * 212 with 20 %.
        assert!(
            share_out(MAX_BLOCKS * MAX_BLOCK, 0, 2).is_some() && share_out(MAX_BLOCKS * MAX_BLOCK + 1, 0, 2).is_none()
        );
        assert!(share_out(849, 20, 2).is_none() && share_out(848, 20, 2).is_some());
    }

    #[test]
    fn unusable_frames_and_settings_are_errors() {
        assert!(Plan::new(2_000_000, &params(1360, 20, 2)).is_err());
        assert!(Plan::new(usize::MAX / 2, &params(1360, 20, 2)).is_err());
        for size in [0, 16, 24, 5000, usize::MAX] {
            assert!(Plan::new(100, &params(size, 20, 2)).is_err());
        }
    }

    #[test]
    fn a_slow_client_cant_make_the_queue_grow() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let stream = VideoStream::bind("127.0.0.1:0".parse().unwrap(), move || {
            count.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        assert_eq!(stream.send_frame(&[1], true, 0, 0).unwrap(), VideoSendResult::NoClient);
        // Slow enough that the frames pile up: one frame may take a second.
        let slow =
            VideoStreamParams { fps_num: 1, pacing_fraction: 1.0, max_pacing_us: 1_000_000, ..params(1024, 20, 2) };
        let word = [7; 16];
        stream.open(Invitation { ip: "127.0.0.1".parse().unwrap(), word }, slow, None);
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.send_to(&word, stream.shared.socket.local_addr().unwrap()).unwrap();
        while stream.shared.state().session.as_ref().unwrap().client.is_none() {
            thread::sleep(Duration::from_millis(5));
        }
        let frame = vec![1; 100_000];
        assert_eq!(stream.send_frame(&frame, false, 0, 0).unwrap(), VideoSendResult::NeedsKeyFrame);
        assert!(matches!(stream.send_frame(&frame, true, 0, 0).unwrap(), VideoSendResult::Queued { .. }));
        let results: Vec<_> = (0..50).map(|_| stream.send_frame(&frame, false, 0, 0).unwrap()).collect();
        assert!(results.contains(&VideoSendResult::TooSlow));
        assert_eq!(results.last(), Some(&VideoSendResult::NeedsKeyFrame));
        assert!(stream.shared.state().queue.len() <= QUEUE_FRAMES);
        assert!(asked.load(Ordering::Relaxed) >= 2);

        // A frame that is too big is lost, so that one also needs a key frame after it.
        assert!(matches!(stream.send_frame(&frame, true, 0, 0).unwrap(), VideoSendResult::Queued { .. }));
        let before = asked.load(Ordering::Relaxed);
        assert!(stream.send_frame(&vec![1; 2_000_000], false, 0, 0).is_err());
        assert_eq!(asked.load(Ordering::Relaxed), before + 1);
        assert_eq!(stream.send_frame(&frame, false, 0, 0).unwrap(), VideoSendResult::NeedsKeyFrame);
    }
}
