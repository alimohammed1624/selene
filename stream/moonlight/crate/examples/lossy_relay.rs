//! Stands between Moonlight and the server and loses video and sound packets on purpose.
//!
//!     lossy_relay LISTEN_IP SERVER_IP HTTP_PORT PERCENT [SEED]
//!
//! With the environment variable LOSE_SOUND=N it loses packet N of every block of four sound
//! packets instead, and nothing else.
//!
//! Both sides use the same port numbers on different addresses of the loopback network. For
//! unencrypted video it also works out which frames were damaged and which of them the parity
//! packets can repair. Prints one line every second.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Data packets, all packets, lost data packets, lost packets.
#[derive(Default, Clone, Copy)]
struct Block {
    data: u32,
    all: u32,
    lost_data: u32,
    lost: u32,
}

impl Block {
    fn repairable(&self) -> bool {
        self.all - self.lost >= self.data
    }
}

#[derive(Default)]
struct Statistics {
    /// Per stream: packets, lost packets.
    video: (u64, u64),
    sound: (u64, u64),
    /// By frame and block number.
    video_blocks: BTreeMap<(u32, u8), Block>,
    sound_blocks: BTreeMap<u32, Block>,
}

fn main() -> Result<(), Failure> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [listen, server, port, percent, ..] = words.as_slice() else {
        return Err("lossy_relay LISTEN_IP SERVER_IP HTTP_PORT PERCENT [SEED]".into());
    };
    let (listen, server): (IpAddr, IpAddr) = (listen.parse()?, server.parse()?);
    let (port, percent): (u16, f64) = (port.parse()?, percent.parse()?);
    let seed: u64 = words.get(4).map_or(Ok(1), |text| text.parse())?;
    let statistics = Arc::new(Mutex::new(Statistics::default()));

    let lose_sound: Option<u8> = std::env::var("LOSE_SOUND").ok().and_then(|text| text.parse().ok());

    for port in [port - 5, port, port + 21] {
        let listener = TcpListener::bind((listen, port))?;
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                std::thread::spawn(move || join(client, (server, port).into()));
            }
        });
    }
    for (offset, loss) in [(9, percent), (10, 0.0), (11, percent)] {
        let near = Arc::new(UdpSocket::bind((listen, port + offset))?);
        let far = Arc::new(UdpSocket::bind((listen, 0))?);
        far.connect((server, port + offset))?;
        let client: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
        {
            let (near, far, client) = (near.clone(), far.clone(), client.clone());
            std::thread::spawn(move || {
                let mut data = [0; 4096];
                loop {
                    if let Ok((length, from)) = near.recv_from(&mut data) {
                        *client.lock().unwrap() = Some(from);
                        let _ = far.send(&data[..length]);
                    }
                }
            });
        }
        let statistics = statistics.clone();
        let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(offset);
        std::thread::spawn(move || {
            let mut data = [0; 4096];
            loop {
                let Ok(length) = far.recv(&mut data) else { continue };
                // Xorshift, so that a run can be repeated exactly.
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                let lost = (random >> 11) as f64 / (1u64 << 53) as f64 * 100.0 < loss;
                let lost = match lose_sound {
                    Some(place) => offset == 11 && data[1] == 97 && data[3] & 3 == place,
                    None => lost,
                };
                match offset {
                    9 => statistics.lock().unwrap().count_video(&data[..length], lost),
                    11 => statistics.lock().unwrap().count_sound(&data[..length], lost),
                    _ => {}
                }
                if !lost && let Some(client) = *client.lock().unwrap() {
                    let _ = near.send_to(&data[..length], client);
                }
            }
        });
    }
    println!("ready");
    loop {
        std::thread::sleep(Duration::from_secs(1));
        println!("{}", statistics.lock().unwrap().line());
    }
}

/// Copies both directions of one TCP connection.
fn join(client: TcpStream, server: SocketAddr) -> Result<(), Failure> {
    let server = TcpStream::connect(server)?;
    let copy = |mut from: TcpStream, mut to: TcpStream| {
        let mut data = [0; 16384];
        while let Ok(length @ 1..) = from.read(&mut data) {
            if to.write_all(&data[..length]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(std::net::Shutdown::Write);
    };
    let (a, b) = (client.try_clone()?, server.try_clone()?);
    std::thread::spawn(move || copy(a, b));
    copy(server, client);
    Ok(())
}

impl Statistics {
    fn count_video(&mut self, packet: &[u8], lost: bool) {
        self.video.0 += 1;
        self.video.1 += u64::from(lost);
        // An encrypted packet begins with a counter, so this can't be mistaken for long.
        if packet.len() < 32 || packet[0] != 0x90 || packet[1] != 0 {
            return;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().unwrap());
        let (frame, numbers) = (word(20), word(28));
        let block = self.video_blocks.entry((frame, packet[27] >> 4 & 3)).or_default();
        block.add(numbers >> 12 & 0x3FF, numbers >> 22, lost);
        if lost && std::env::var_os("DETAIL").is_some() {
            let sequence = u16::from_be_bytes([packet[2], packet[3]]);
            println!(
                "lost frame {frame} block {} packet {} sequence {sequence}",
                packet[27] >> 4 & 3,
                numbers >> 12 & 0x3FF
            );
        }
    }

    fn count_sound(&mut self, packet: &[u8], lost: bool) {
        self.sound.0 += 1;
        self.sound.1 += u64::from(lost);
        if packet.len() < 24 {
            return;
        }
        // The packet numbers begin at 0, and four data packets are a block. A parity packet
        // names the first one.
        let number = |at: usize| u32::from(u16::from_be_bytes([packet[at], packet[at + 1]]));
        let (first, index) = match packet[1] {
            97 => (number(2) & !3, number(2) & 3),
            _ => (number(14), 4 + u32::from(packet[12])),
        };
        self.sound_blocks.entry(first).or_default().add(index, 4, lost);
    }

    fn line(&self) -> String {
        // The newest frame and block may still be under way.
        let newest = self.video_blocks.keys().next_back().map_or(0, |key| key.0);
        let mut frames: BTreeMap<u32, (bool, bool)> = BTreeMap::new();
        for ((frame, _), block) in self.video_blocks.iter().filter(|((frame, _), _)| *frame < newest) {
            let state = frames.entry(*frame).or_insert((false, true));
            state.0 |= block.lost_data > 0;
            state.1 &= block.repairable();
        }
        let hit = frames.values().filter(|(hit, _)| *hit).count();
        let hopeless = frames.values().filter(|(_, repairable)| !repairable).count();
        let last = self.sound_blocks.keys().next_back().copied().unwrap_or(0);
        let blocks = self.sound_blocks.iter().filter(|(first, _)| **first < last).map(|(_, block)| block);
        let sounds_hit: u32 = blocks.clone().map(|block| block.lost_data).sum();
        let sounds_gone: u32 = blocks.filter(|block| !block.repairable()).map(|block| block.lost_data).sum();
        format!(
            "video packets {} lost {} frames {} hit {hit} repairable {} hopeless {hopeless} | \
             sound packets {} lost {} data-lost {sounds_hit} repairable {}",
            self.video.0,
            self.video.1,
            frames.len(),
            hit - hopeless.min(hit),
            self.sound.0,
            self.sound.1,
            sounds_hit - sounds_gone,
        )
    }
}

impl Block {
    fn add(&mut self, index: u32, data: u32, lost: bool) {
        self.data = data;
        self.all += 1;
        self.lost += u32::from(lost);
        self.lost_data += u32::from(lost && index < data);
    }
}
