use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use tracing::{debug, info};

use crate::crypto::{aes_gcm_decrypt, aes_gcm_encrypt, hex_encode, random_bytes};
use crate::net::{TcpLimits, TcpService};
use crate::session::{NONCE, SessionKey, TAG};
use crate::types::{PixelFormat, Protection, VideoCodec};

/// Bits of the encryption attributes, one per stream.
const PROTECT_CONTROL: u32 = 0x01;
const PROTECT_VIDEO: u32 = 0x02;
const PROTECT_AUDIO: u32 = 0x04;
const PROTECT_ALL: u32 = PROTECT_CONTROL | PROTECT_VIDEO | PROTECT_AUDIO;
/// The older way to ask for encrypted sound, in the client's general feature flags.
const OLD_PROTECT_AUDIO: u32 = 0x20;

const MAX_REQUEST: usize = 64 << 10;
/// From the launch request to the end of the setup.
const SETUP_TIME: Duration = Duration::from_secs(60);

/// What the launch request over HTTPS agreed on. Good for one stream.
#[derive(Debug, Clone)]
pub struct PendingLaunchParams {
    pub app_id: String,
    pub client_name: String,
    /// Only this address may do the setup and use the streams.
    pub ip: IpAddr,
    pub protection: Protection,
    /// The client can encrypt the setup, and was told to.
    pub sealed_setup: bool,
    pub key: Arc<SessionKey>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub since: Instant,
}

#[derive(Debug, Clone)]
pub struct NegotiatedRtspSession {
    pub peer: SocketAddr,
    pub client_name: String,
    pub app_id: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub codec: VideoCodec,
    pub pixel_format: PixelFormat,
    pub bitrate_kbps: u32,
    pub packet_size: usize,
    pub fec_percentage: u8,
    pub min_required_fec_packets: usize,
    /// Milliseconds of sound per packet.
    pub audio_packet_ms: u32,
    /// Bits of the streams the client will encrypt.
    pub protected: u32,
    pub key: Arc<SessionKey>,
    pub video_ping_payload: [u8; 16],
    pub audio_ping_payload: [u8; 16],
}

impl NegotiatedRtspSession {
    pub fn video_encrypted(&self) -> bool {
        self.protected & PROTECT_VIDEO != 0
    }

    pub fn audio_encrypted(&self) -> bool {
        self.protected & PROTECT_AUDIO != 0
    }
}

pub struct RtspServerConfig {
    pub bind_addr: SocketAddr,
    pub video_port: u16,
    pub audio_port: u16,
    pub control_port: u16,
    pub default_bitrate_kbps: u32,
    pub name: String,
    /// The program can encode H.265.
    pub hevc: bool,
}

/// The launch that waits for its setup, and how far the setup has come.
pub type Setup = Arc<Mutex<Option<SetupState>>>;

pub struct SetupState {
    launch: PendingLaunchParams,
    session_token: String,
    negotiated: Option<NegotiatedRtspSession>,
}

/// Replaces a launch that never finished.
pub fn expect(setup: &Setup, launch: PendingLaunchParams) -> Result<()> {
    let session_token = hex_encode(&random_bytes(8)?);
    *lock(setup) = Some(SetupState { launch, session_token, negotiated: None });
    Ok(())
}

pub fn lock(setup: &Setup) -> MutexGuard<'_, Option<SetupState>> {
    setup.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

type OnPlay = dyn Fn(NegotiatedRtspSession) + Send + Sync;

/// RTSP/1.0 TCP server (default port 48010) implementing Moonlight's full handshake:
/// `OPTIONS -> DESCRIBE -> SETUP(audio, video, control) -> ANNOUNCE -> PLAY`.
///
/// The client uses a new connection for each request and reads until the server closes it, so
/// the state lives in [`Setup`], not in the connection.
pub struct MoonlightRtspServer {
    service: TcpService,
}

impl MoonlightRtspServer {
    pub fn start(cfg: RtspServerConfig, setup: Setup, on_play: Arc<OnPlay>) -> Result<Self> {
        let limits = TcpLimits { clients: 16, clients_per_ip: 8, lifetime: Duration::from_secs(10) };
        let service = TcpService::start("moonlight-rtsp", cfg.bind_addr, limits, move |stream, peer| {
            if let Err(error) = handle_connection(stream, peer, &cfg, &setup, &on_play) {
                info!(%peer, %error, "connection setup refused");
            }
        })?;
        Ok(Self { service })
    }

    pub fn shutdown(&self) {
        self.service.stop();
    }
}

fn new_session(
    peer: SocketAddr,
    cfg: &RtspServerConfig,
    launch: &PendingLaunchParams,
) -> Result<NegotiatedRtspSession> {
    Ok(NegotiatedRtspSession {
        peer,
        client_name: launch.client_name.clone(),
        app_id: launch.app_id.clone(),
        width: launch.width,
        height: launch.height,
        fps_num: launch.fps.max(1),
        fps_den: 1,
        codec: VideoCodec::H264,
        pixel_format: PixelFormat::Nv12LimitedBt709,
        bitrate_kbps: cfg.default_bitrate_kbps,
        packet_size: 1024,
        fec_percentage: 20,
        min_required_fec_packets: 2,
        audio_packet_ms: 5,
        protected: 0,
        key: launch.key.clone(),
        video_ping_payload: hex_word()?,
        audio_ping_payload: hex_word()?,
    })
}

fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    cfg: &RtspServerConfig,
    setup: &Setup,
    on_play: &Arc<OnPlay>,
) -> Result<()> {
    // Look at the launch before reading: strangers don't get to talk to the parser.
    let (key, sealed) = {
        let mut waiting = lock(setup);
        waiting.take_if(|state| state.launch.since.elapsed() > SETUP_TIME);
        let state = waiting.as_ref().context("nobody has asked for a stream")?;
        ensure!(state.launch.ip.to_canonical() == peer.ip().to_canonical(), "another address asked for the stream");
        (state.launch.key.clone(), state.launch.sealed_setup)
    };
    let request = if sealed { read_sealed(&mut stream, &key)? } else { read_plain(&mut stream)? };
    let request = Request::parse(&request)?;
    debug!(%peer, method = %request.method, target = %request.target, "RTSP request");

    let (reply, play) = answer(&request, peer, cfg, setup, &key)?;
    let reply = if sealed { seal_reply(&key, reply.as_bytes())? } else { reply.into_bytes() };
    // The client may start its streams as soon as it has the answer, so be ready before that.
    if let Some(session) = play {
        on_play(session);
    }
    stream.write_all(&reply)?;
    let _ = stream.shutdown(Shutdown::Both);
    Ok(())
}

fn answer(
    request: &Request,
    peer: SocketAddr,
    cfg: &RtspServerConfig,
    setup: &Setup,
    key: &Arc<SessionKey>,
) -> Result<(String, Option<NegotiatedRtspSession>)> {
    let mut waiting = lock(setup);
    let state =
        waiting.as_mut().filter(|state| Arc::ptr_eq(&state.launch.key, key)).context("the launch was replaced")?;
    let cseq = request.headers.get("cseq").and_then(|text| text.parse::<u32>().ok()).unwrap_or(1);
    let ok = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n");
    let session = &state.session_token;
    let protection = state.launch.protection;

    let reply = match request.method.as_str() {
        "OPTIONS" => {
            state.negotiated = Some(new_session(peer, cfg, &state.launch)?);
            format!("{ok}Public: OPTIONS, DESCRIBE, SETUP, ANNOUNCE, PLAY\r\n\r\n")
        }
        "DESCRIBE" => {
            let sdp = description(&cfg.name, protection, cfg.hevc);
            format!("{ok}Content-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}", sdp.len())
        }
        "SETUP" => {
            let negotiated = state.negotiated.as_ref().context("SETUP before OPTIONS")?;
            let (port, word) = if request.target.contains("audio") {
                (cfg.audio_port, Some(&negotiated.audio_ping_payload))
            } else if request.target.contains("video") {
                (cfg.video_port, Some(&negotiated.video_ping_payload))
            } else {
                (cfg.control_port, None)
            };
            let word = word.map(|word| format!("X-SS-Ping-Payload: {}\r\n", String::from_utf8_lossy(word)));
            format!(
                "{ok}Session: {session};timeout=90\r\n{}Transport: unicast;server_port={port}\r\n\r\n",
                word.unwrap_or_default()
            )
        }
        "ANNOUNCE" => {
            let negotiated = state.negotiated.as_mut().context("ANNOUNCE before OPTIONS")?;
            parse_announce_sdp(&String::from_utf8_lossy(&request.body), negotiated);
            let missing = match protection {
                Protection::Required => PROTECT_ALL,
                Protection::Plain | Protection::Preferred => PROTECT_CONTROL,
            } & !negotiated.protected;
            if missing != 0 {
                let names = [(PROTECT_CONTROL, "control"), (PROTECT_VIDEO, "video"), (PROTECT_AUDIO, "audio")];
                let names: Vec<_> = names.iter().filter(|(bit, _)| missing & bit != 0).map(|(_, name)| *name).collect();
                *waiting = None;
                bail!("the client doesn't encrypt: {}", names.join(", "));
            }
            info!(
                %peer,
                size = format!("{}x{}", negotiated.width, negotiated.height),
                fps = negotiated.fps_num,
                codec = ?negotiated.codec,
                kbps = negotiated.bitrate_kbps,
                packet_size = negotiated.packet_size,
                parity = negotiated.fec_percentage,
                video_encrypted = negotiated.video_encrypted(),
                audio_encrypted = negotiated.audio_encrypted(),
                "stream agreed"
            );
            format!("{ok}Session: {session}\r\n\r\n")
        }
        "PLAY" => {
            let reply = format!("{ok}Session: {session}\r\n\r\n");
            let negotiated = state.negotiated.take().filter(|session| session.protected & PROTECT_CONTROL != 0);
            let negotiated = negotiated.context("PLAY before ANNOUNCE")?;
            // One launch, one stream: nobody can start it again with the same key.
            *waiting = None;
            return Ok((reply, Some(negotiated)));
        }
        _ => format!("RTSP/1.0 501 Not Implemented\r\nCSeq: {cseq}\r\n\r\n"),
    };
    Ok((reply, None))
}

/// The start of an H.265 parameter set in Base64: the start code 00 00 00 01, and 40 01, which begins
/// a video parameter set. Moonlight takes H.265 only if the description has the attribute with a value
/// that begins like this one.
const HEVC_SET: &str = "AAAAAUABDAE=";

fn description(name: &str, protection: Protection, hevc: bool) -> String {
    // The client encrypts everything the server supports, so a plain stream needs a short list.
    let offered = match protection {
        Protection::Plain => PROTECT_CONTROL,
        Protection::Preferred | Protection::Required => PROTECT_ALL,
    };
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let video = if hevc { format!("a=fmtp:96 sprop-parameter-sets={HEVC_SET}\r\n") } else { String::new() };
    format!(
        "v=0\r\n\
         o=- 0 0 IN IP4 0.0.0.0\r\n\
         s={name}\r\n\
         t=0 0\r\n\
         a=x-ss-general.featureFlags:0\r\n\
         a=x-ss-general.encryptionSupported:{offered}\r\n\
         a=x-ss-general.encryptionRequested:{offered}\r\n\
         {video}"
    )
}

/// A secret word of 16 characters.
fn hex_word() -> Result<[u8; 16]> {
    let mut word = [0; 16];
    word.copy_from_slice(hex_encode(&random_bytes(8)?).as_bytes());
    Ok(word)
}

fn parse_announce_sdp(sdp: &str, out: &mut NegotiatedRtspSession) {
    let mut csc_mode: Option<u32> = None;
    // Moonlight sends two bitrate attributes: `x-nv-vqos[0].bw.maximumBitrateKbps`
    // carries the encoder budget after its own FEC/audio headroom, while
    // `x-ml-video.configuredBitrateKbps` is the bitrate the user actually selected in
    // the client UI. The latter is the authoritative total network budget; older/non-
    // Moonlight clients may only send the former.
    let mut maximum_bitrate_kbps: Option<u32> = None;
    let mut configured_bitrate_kbps: Option<u32> = None;

    for raw_line in sdp.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("a=") else {
            continue;
        };
        let Some((key, val_raw)) = rest.split_once(':') else {
            continue;
        };
        let val = val_raw.trim();
        match key {
            "x-nv-video[0].clientViewportWd" => {
                if let Ok(v) = val.parse::<u32>()
                    && (320..=8192).contains(&v)
                {
                    out.width = v;
                }
            }
            "x-nv-video[0].clientViewportHt" => {
                if let Ok(v) = val.parse::<u32>()
                    && (240..=8192).contains(&v)
                {
                    out.height = v;
                }
            }
            "x-nv-video[0].maxFPS" => {
                if let Ok(v) = val.parse::<u32>()
                    && (1..=1000).contains(&v)
                {
                    out.fps_num = v;
                    out.fps_den = 1;
                }
            }
            "x-nv-video[0].packetSize" => {
                if let Ok(v) = val.parse::<usize>()
                    && (512..=1456).contains(&v)
                {
                    out.packet_size = v;
                }
            }
            "x-nv-vqos[0].bitStreamFormat" => match val.parse::<u32>().unwrap_or(1) {
                0 => out.codec = VideoCodec::H264,
                _ => out.codec = VideoCodec::Hevc,
            },
            "x-nv-vqos[0].bw.maximumBitrateKbps" => {
                if let Ok(v) = val.parse::<u32>()
                    && v >= 500
                {
                    maximum_bitrate_kbps = Some(v);
                }
            }
            "x-ml-video.configuredBitrateKbps" => {
                if let Ok(v) = val.parse::<u32>()
                    && v >= 500
                {
                    configured_bitrate_kbps = Some(v);
                }
            }
            "x-nv-vqos[0].fec.repairPercent" => {
                if let Ok(v) = val.parse::<u8>() {
                    out.fec_percentage = v.min(50);
                }
            }
            "x-nv-vqos[0].fec.minRequiredFecPackets" => {
                if let Ok(v) = val.parse::<usize>() {
                    out.min_required_fec_packets = v.min(10);
                }
            }
            "x-nv-video[0].encoderCscMode" => {
                csc_mode = val.parse::<u32>().ok();
            }
            "x-nv-aqos.packetDuration" => {
                if let Ok(ms @ (5 | 10)) = val.parse::<u32>() {
                    out.audio_packet_ms = ms;
                }
            }
            "x-nv-general.featureFlags" => {
                if let Ok(flags) = val.parse::<u32>()
                    && (flags & OLD_PROTECT_AUDIO) != 0
                {
                    out.protected |= PROTECT_AUDIO;
                }
            }
            "x-ss-general.encryptionEnabled" => {
                if let Ok(flags) = val.parse::<u32>() {
                    out.protected |= flags & PROTECT_ALL;
                }
            }
            _ => {}
        }
    }

    if let Some(csc) = csc_mode {
        out.pixel_format = match csc {
            0 => PixelFormat::Nv12LimitedBt601,
            1 => PixelFormat::Nv12FullBt601,
            3 => PixelFormat::Nv12FullBt709,
            _ => PixelFormat::Nv12LimitedBt709,
        };
    }

    if let Some(configured) = configured_bitrate_kbps.or(maximum_bitrate_kbps) {
        out.bitrate_kbps = configured;
    }
}

struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Request {
    fn parse(data: &[u8]) -> Result<Self> {
        let end = find_double_crlf(data).context("RTSP request without an end")?;
        let text = String::from_utf8_lossy(&data[..end]);
        let mut lines = text.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split_whitespace();
        let method = first.next().context("empty RTSP request")?.to_uppercase();
        let target = first.next().unwrap_or("/").to_owned();
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        Ok(Self { method, target, headers, body: data[end + 4..].to_vec() })
    }
}

/// Reads one unencrypted request. Its length follows from the header.
fn read_plain(stream: &mut impl Read) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut part = [0; 4096];
    let mut wanted = None;
    while wanted.is_none_or(|wanted| data.len() < wanted) {
        let count = stream.read(&mut part)?;
        ensure!(count > 0, "RTSP request ended early");
        data.extend_from_slice(&part[..count]);
        if wanted.is_none()
            && let Some(end) = find_double_crlf(&data)
        {
            let header = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
            let length = header.lines().find_map(|line| line.strip_prefix("content-length:"));
            let length: usize = length.map_or(Ok(0), |text| text.trim().parse()).context("RTSP length")?;
            ensure!(length <= MAX_REQUEST, "RTSP request too long");
            wanted = Some(end + 4 + length);
        }
        ensure!(data.len() <= 2 * MAX_REQUEST, "RTSP request too long");
    }
    data.truncate(wanted.unwrap_or_default());
    Ok(data)
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// An encrypted message has 24 bytes in front: its length with the top bit set, its number (both
/// big-endian), and the tag.
const SEALED_HEAD: usize = 8 + TAG;
const SEALED_BIT: u32 = 1 << 31;

/// Marks in the nonce for requests and replies.
const FROM_CLIENT: [u8; 2] = *b"CR";
const FROM_SERVER: [u8; 2] = *b"HR";

fn setup_nonce(number: u32, mark: [u8; 2]) -> [u8; NONCE] {
    let mut nonce = [0; NONCE];
    nonce[..4].copy_from_slice(&number.to_le_bytes());
    nonce[10..].copy_from_slice(&mark);
    nonce
}

fn read_sealed(stream: &mut impl Read, key: &SessionKey) -> Result<Vec<u8>> {
    let mut head = [0; SEALED_HEAD];
    stream.read_exact(&mut head)?;
    let word = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    ensure!(word(0) & SEALED_BIT != 0, "the connection setup isn't encrypted");
    let length = (word(0) & !SEALED_BIT) as usize;
    ensure!(length <= MAX_REQUEST, "RTSP request too long");
    let mut sealed = vec![0; length];
    stream.read_exact(&mut sealed)?;
    let tag = head[8..].try_into().expect("16 bytes");
    aes_gcm_decrypt(&key.key, &setup_nonce(word(4), FROM_CLIENT), tag, &sealed)
}

fn seal_reply(key: &SessionKey, reply: &[u8]) -> Result<Vec<u8>> {
    let number = key.next_setup()?;
    let mark = FROM_SERVER;
    #[cfg(feature = "lab")]
    let mark = [crate::lab::knob("setup_mark", mark[0].into()) as u8, mark[1]];
    let (tag, sealed) = aes_gcm_encrypt(&key.key, &setup_nonce(number, mark), reply)?;
    let mut message = (sealed.len() as u32 | SEALED_BIT).to_be_bytes().to_vec();
    message.extend_from_slice(&number.to_be_bytes());
    message.extend_from_slice(&tag);
    message.extend_from_slice(&sealed);
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn base_session() -> NegotiatedRtspSession {
        NegotiatedRtspSession {
            peer: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345),
            client_name: "Moonlight".into(),
            app_id: "test".into(),
            width: 1280,
            height: 720,
            fps_num: 60,
            fps_den: 1,
            codec: VideoCodec::Hevc,
            pixel_format: PixelFormat::Nv12LimitedBt709,
            bitrate_kbps: 20_000,
            packet_size: 1392,
            fec_percentage: 20,
            min_required_fec_packets: 2,
            audio_packet_ms: 5,
            protected: 0,
            key: Arc::new(SessionKey::new([0; 16], 0)),
            video_ping_payload: [0u8; 16],
            audio_ping_payload: [0u8; 16],
        }
    }

    #[test]
    fn hevc_is_described_only_if_it_can_be_encoded() {
        let set = base64_start(HEVC_SET);
        assert_eq!(set, [0, 0, 0, 1, 0x40, 1]);
        assert!(description("PC", Protection::Plain, true).contains(HEVC_SET));
        assert!(!description("PC", Protection::Plain, false).contains("sprop"));
    }

    /// The first six bytes of a text in Base64.
    fn base64_start(text: &str) -> Vec<u8> {
        let digits = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let value = |letter: u8| digits.iter().position(|digit| *digit == letter).unwrap() as u32;
        let words =
            text.as_bytes()[..8].chunks(4).map(|four| four.iter().fold(0, |sum, letter| sum << 6 | value(*letter)));
        words.flat_map(|word| word.to_be_bytes()[1..].to_vec()).collect()
    }

    #[test]
    fn configured_bitrate_wins_over_encoder_budget_regardless_of_order() {
        let mut first = base_session();
        parse_announce_sdp(
            "a=x-ml-video.configuredBitrateKbps:4000\r\n\
             a=x-nv-vqos[0].bw.maximumBitrateKbps:3200\r\n",
            &mut first,
        );
        assert_eq!(first.bitrate_kbps, 4000);

        let mut second = base_session();
        parse_announce_sdp(
            "a=x-nv-vqos[0].bw.maximumBitrateKbps:2700\r\n\
             a=x-ml-video.configuredBitrateKbps:4000\r\n",
            &mut second,
        );
        assert_eq!(second.bitrate_kbps, 4000);
    }

    #[test]
    fn legacy_client_falls_back_to_maximum_bitrate() {
        let mut session = base_session();
        parse_announce_sdp("a=x-nv-vqos[0].bw.maximumBitrateKbps:4500\r\n", &mut session);
        assert_eq!(session.bitrate_kbps, 4500);
    }
}
