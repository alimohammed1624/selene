//! Shows a picture, plays sound and receives input in the stock Moonlight app.
//!
//! NOTICE.md says which files come from the crate `waydeck-compat-moonlight` and which are new.

pub mod audio;
pub mod control;
pub mod crypto;
pub mod http;
pub mod identity;
mod input;
pub mod keymap;
#[cfg(feature = "lab")]
pub mod lab;
pub mod mdns;
mod net;
pub mod pairing;
mod parity;
pub mod rtsp;
mod session;
mod types;
pub mod video;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use tracing::{info, warn};

use crate::audio::AudioStream;
use crate::control::{ControlEvent, ControlStream};
use crate::http::{HttpSharedState, MoonlightHttpServers};
use crate::identity::ServerIdentity;
use crate::mdns::MdnsPublisher;
use crate::pairing::PairingManager;
use crate::rtsp::{MoonlightRtspServer, NegotiatedRtspSession, RtspServerConfig, Setup};
use crate::session::Invitation;
use crate::video::VideoStream;

pub use crate::types::*;
pub use crate::video::{VideoSendResult, VideoStreamParams};

/// Events and input batches that wait for the program. A program that doesn't collect them
/// loses some, but the memory doesn't grow.
const WAITING_EVENTS: usize = 256;
const WAITING_INPUT: usize = 1024;

/// All ports, derived from the HTTP port (default `47989`) with the distances Moonlight expects.
/// Another HTTP port allows several servers on one computer.
#[derive(Debug, Clone, Copy)]
pub struct MoonlightPorts {
    pub https: u16,     // base - 5  (default 47984)
    pub http: u16,      // base      (default 47989)
    pub pin_admin: u16, // base + 1  (default 47990, localhost-only)
    pub video: u16,     // base + 9  (default 47998)
    pub control: u16,   // base + 10 (default 47999)
    pub audio: u16,     // base + 11 (default 48000)
    pub rtsp: u16,      // base + 21 (default 48010)
}

impl MoonlightPorts {
    pub fn from_http_port(http: u16) -> Self {
        Self {
            https: http.saturating_sub(5),
            http,
            pin_admin: http.saturating_add(1),
            video: http.saturating_add(9),
            control: http.saturating_add(10),
            audio: http.saturating_add(11),
            rtsp: http.saturating_add(21),
        }
    }
}

impl Default for MoonlightPorts {
    fn default() -> Self {
        Self::from_http_port(47989)
    }
}

#[derive(Debug, Clone)]
pub struct MoonlightAppEntry {
    pub numeric_id: u32,
    pub id: String,
    pub title: String,
    /// Optional PNG box-art bytes served by `/appasset?appid=<numeric_id>`.
    /// When `None`, `/appasset` returns 404 so Moonlight renders its titled fallback card
    /// instead of a blank 1x1 pixel hiding the app title.
    pub box_art_png: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct MoonlightConfig {
    /// The server listens on this address only.
    pub bind_ip: IpAddr,
    pub ports: MoonlightPorts,
    pub hostname: String,
    pub state_dir: Option<PathBuf>,
    pub default_width: u32,
    pub default_height: u32,
    pub default_fps: u32,
    pub default_bitrate_kbps: u32,
    pub apps: Vec<MoonlightAppEntry>,
    /// What the program can encode.
    pub codecs: Vec<VideoCodec>,
    pub encryption: EncryptionPolicy,
    /// Announce the server in the local network.
    pub enable_mdns: bool,
    /// Offer a small page for typing the PIN on `ports.pin_admin`, only for this computer.
    pub enable_builtin_pin_admin: bool,
    /// Optional fixed 4-digit PIN. Only for tests: everyone who knows it can pair.
    pub auto_pin: Option<String>,
    /// Micro-burst packet pacing window as fraction of frame interval (default 0.25).
    pub pacing_fraction: f64,
    /// Hard cap on per-frame packet pacing window in microseconds (default 2500 us).
    pub max_pacing_us: u64,
}

impl Default for MoonlightConfig {
    fn default() -> Self {
        Self {
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            ports: MoonlightPorts::default(),
            hostname: "Selene".into(),
            state_dir: None,
            default_width: 1920,
            default_height: 1080,
            default_fps: 60,
            default_bitrate_kbps: 20_000,
            apps: vec![MoonlightAppEntry {
                numeric_id: 1,
                id: "desktop".into(),
                title: "Desktop".into(),
                box_art_png: None,
            }],
            codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            encryption: EncryptionPolicy::default(),
            enable_mdns: false,
            enable_builtin_pin_admin: false,
            auto_pin: None,
            pacing_fraction: 0.25,
            max_pacing_us: 2500,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MoonlightActiveSession {
    pub session_id: u64,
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
    /// Milliseconds of sound the client expects in one Opus packet (48 kHz, stereo).
    pub audio_packet_ms: u32,
    pub video_encrypted: bool,
    pub audio_encrypted: bool,
}

#[derive(Debug, Clone)]
pub enum MoonlightEvent {
    LaunchApp {
        app_id: String,
    },
    /// The user ended the app in Moonlight.
    StopApp,
    SessionStarted(MoonlightActiveSession),
    SessionEnded {
        session_id: u64,
        reason: DisconnectReason,
    },
    /// The next video frame must be a key frame.
    IdrRequested,
}

/// What the parts of the server share: the streams of the session and the ways to the program.
struct Hub {
    video: VideoStream,
    audio: AudioStream,
    active: Mutex<Option<MoonlightActiveSession>>,
    events: Sender<MoonlightEvent>,
    input: Sender<Vec<InputEvent>>,
    /// Input was lost because the program was too slow, so keys may seem to be held down.
    input_lost: AtomicBool,
    key_frame_wanted: Arc<AtomicBool>,
}

impl Hub {
    fn active(&self) -> MutexGuard<'_, Option<MoonlightActiveSession>> {
        self.active.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn tell(&self, event: MoonlightEvent) {
        if let Err(error) = self.events.try_send(event) {
            warn!(%error, "event lost, the program doesn't collect them");
        }
    }

    fn give_input(&self, events: Vec<InputEvent>) {
        if self.input_lost.load(Ordering::Relaxed) && self.input.try_send(vec![InputEvent::ResetAll]).is_ok() {
            self.input_lost.store(false, Ordering::Relaxed);
        }
        if self.input.try_send(events).is_err() {
            self.input_lost.store(true, Ordering::Relaxed);
        }
    }

    /// Ends the running session, or only the one with this number.
    fn end(&self, number: Option<u64>, reason: DisconnectReason) {
        let mut active = self.active();
        let Some(session) = active.take_if(|session| number.is_none_or(|number| session.session_id == number)) else {
            return;
        };
        self.video.close();
        self.audio.close();
        info!(session = session.session_id, ?reason, "session ended");
        self.give_input(vec![InputEvent::ResetAll]);
        self.tell(MoonlightEvent::SessionEnded { session_id: session.session_id, reason });
    }
}

/// A complete server for the Moonlight app. Dropping it closes all ports and ends all threads.
pub struct MoonlightServer {
    ports: MoonlightPorts,
    identity: Arc<ServerIdentity>,
    pairing: Arc<PairingManager>,
    http: MoonlightHttpServers,
    rtsp: MoonlightRtspServer,
    control: Arc<ControlStream>,
    http_state: Arc<HttpSharedState>,
    _mdns: Option<MdnsPublisher>,
    hub: Arc<Hub>,
    event_rx: Receiver<MoonlightEvent>,
    input_rx: Receiver<Vec<InputEvent>>,
}

impl MoonlightServer {
    pub fn start(cfg: MoonlightConfig) -> Result<Self> {
        let state_dir = match &cfg.state_dir {
            Some(dir) => dir.clone(),
            None => ServerIdentity::default_state_dir()?,
        };
        let identity = Arc::new(ServerIdentity::load_or_generate(&state_dir)?);
        let pairing = Arc::new(PairingManager::new(identity.clone(), cfg.auto_pin.clone()));

        let (events, event_rx) = crossbeam_channel::bounded(WAITING_EVENTS);
        let (input, input_rx) = crossbeam_channel::bounded(WAITING_INPUT);
        let at = |port| SocketAddr::new(cfg.bind_ip, port);
        let key_frame_wanted = Arc::new(AtomicBool::new(false));
        let wanted = key_frame_wanted.clone();
        let hub = Arc::new(Hub {
            video: VideoStream::bind(at(cfg.ports.video), move || wanted.store(true, Ordering::Relaxed))?,
            audio: AudioStream::bind(at(cfg.ports.audio))?,
            active: Mutex::new(None),
            events,
            input,
            input_lost: AtomicBool::new(false),
            key_frame_wanted,
        });
        let to = hub.clone();
        let control = Arc::new(ControlStream::bind(at(cfg.ports.control), move |number, event| match event {
            ControlEvent::Connected => {}
            ControlEvent::Input(events) => to.give_input(events),
            ControlEvent::KeyFrameNeeded => to.video.need_key_frame(),
            ControlEvent::Ended(reason) => to.end(Some(number), reason),
        })?);

        let setup = Setup::default();
        let (to, control_line) = (hub.clone(), control.clone());
        let (pacing_fraction, max_pacing_us) = (cfg.pacing_fraction, cfg.max_pacing_us);
        let codecs = cfg.codecs.clone();
        let rtsp = MoonlightRtspServer::start(
            RtspServerConfig {
                bind_addr: at(cfg.ports.rtsp),
                video_port: cfg.ports.video,
                audio_port: cfg.ports.audio,
                control_port: cfg.ports.control,
                default_bitrate_kbps: cfg.default_bitrate_kbps,
                name: cfg.hostname.clone(),
                hevc: cfg.codecs.contains(&VideoCodec::Hevc),
            },
            setup.clone(),
            Arc::new(move |agreed: NegotiatedRtspSession| {
                start_session(&to, &control_line, &codecs, agreed, (pacing_fraction, max_pacing_us));
            }),
        )?;

        let (launched, cancelled, control_line) = (hub.clone(), hub.clone(), control.clone());
        let http_state = Arc::new(HttpSharedState {
            hostname: cfg.hostname.clone(),
            http_port: cfg.ports.http,
            https_port: cfg.ports.https,
            rtsp_port: cfg.ports.rtsp,
            default_width: cfg.default_width,
            default_height: cfg.default_height,
            default_fps: cfg.default_fps,
            identity: identity.clone(),
            pairing: pairing.clone(),
            apps: RwLock::new(cfg.apps.clone()),
            codecs: cfg.codecs.clone(),
            encryption: cfg.encryption,
            current_game_id: AtomicU32::new(0),
            setup,
            on_launch_app: Arc::new(move |app_id| launched.tell(MoonlightEvent::LaunchApp { app_id })),
            on_cancel_session: Arc::new(move || {
                control_line.close();
                cancelled.end(None, DisconnectReason::Normal);
                cancelled.tell(MoonlightEvent::StopApp);
            }),
        });
        let http = MoonlightHttpServers::start(
            cfg.bind_ip,
            cfg.ports.http,
            cfg.ports.https,
            cfg.enable_builtin_pin_admin.then_some(cfg.ports.pin_admin),
            http_state.clone(),
        )?;
        let mdns = cfg.enable_mdns.then(|| MdnsPublisher::spawn(&cfg.hostname, cfg.ports.http));
        info!(address = %at(cfg.ports.http), encryption = ?cfg.encryption, "Moonlight server ready");

        Ok(Self {
            ports: cfg.ports,
            identity,
            pairing,
            http,
            rtsp,
            control,
            http_state,
            _mdns: mdns,
            hub,
            event_rx,
            input_rx,
        })
    }

    pub fn ports(&self) -> MoonlightPorts {
        self.ports
    }

    pub fn identity(&self) -> &Arc<ServerIdentity> {
        &self.identity
    }

    pub fn pairing(&self) -> &Arc<PairingManager> {
        &self.pairing
    }

    pub fn input_receiver(&self) -> Receiver<Vec<InputEvent>> {
        self.input_rx.clone()
    }

    pub fn active_session(&self) -> Option<MoonlightActiveSession> {
        self.hub.active().clone()
    }

    pub fn clear_current_game(&self) {
        self.http_state.current_game_id.store(0, Ordering::Relaxed);
    }

    /// Hot-reload the published Moonlight `/applist` and `/appasset` entries without restarting.
    pub fn update_apps(&self, apps: Vec<MoonlightAppEntry>) {
        *self.http_state.apps.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = apps;
    }

    pub fn current_video_params(&self) -> VideoStreamParams {
        self.hub.video.params()
    }

    /// Changes pacing and error correction while streaming. The packet size stays.
    pub fn tune_video(&self, change: impl FnOnce(&mut VideoStreamParams)) -> VideoStreamParams {
        self.hub.video.tune(change)
    }

    pub fn set_video_send_buffer_bytes(&self, bytes: i32) {
        self.hub.video.set_send_buffer(bytes);
    }

    pub fn paired_clients(&self) -> Vec<crate::identity::PairedClientRecord> {
        self.identity.list_paired_clients()
    }

    pub fn unpair_client(&self, unique_id: &str) -> Result<bool> {
        self.identity.remove_paired_client(unique_id)
    }

    pub fn disconnect_active_session(&self) {
        self.control.close();
        self.clear_current_game();
        self.hub.end(None, DisconnectReason::Normal);
    }

    /// Queues one encoded frame with start codes (Annex B), a whole picture at a time. Never
    /// waits for the network. `render_done_us` is a steady clock, `host_processing_us` the time
    /// this side needed for the picture, which Moonlight shows in its statistics.
    pub fn send_video_frame(
        &self,
        payload: &[u8],
        is_keyframe: bool,
        render_done_us: u64,
        host_processing_us: u64,
    ) -> Result<VideoSendResult> {
        self.hub.video.send_frame(payload, is_keyframe, render_done_us, host_processing_us)
    }

    /// Sends one stereo Opus packet of `milliseconds`, best encoded with a constant bitrate.
    /// False when nobody listens.
    pub fn send_audio_opus(&self, opus_payload: &[u8], milliseconds: u32) -> Result<bool> {
        self.hub.audio.send(opus_payload, milliseconds)
    }

    pub fn send_haptic_feedback(&self, feedback: HapticFeedback) {
        self.control.vibrate(feedback);
    }

    pub fn poll_events(&self) -> Vec<MoonlightEvent> {
        let mut events: Vec<_> = self.event_rx.try_iter().collect();
        if self.hub.key_frame_wanted.swap(false, Ordering::Relaxed) {
            events.push(MoonlightEvent::IdrRequested);
        }
        events
    }

    /// Asks everything to stop. Dropping the server also waits until it has.
    pub fn shutdown(&self) {
        self.pairing.close();
        self.http.shutdown();
        self.rtsp.shutdown();
        self.control.stop();
        self.hub.video.stop();
        self.hub.audio.stop();
    }
}

impl Drop for MoonlightServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Runs when the client says PLAY.
fn start_session(
    hub: &Hub,
    control: &ControlStream,
    codecs: &[VideoCodec],
    agreed: NegotiatedRtspSession,
    pacing: (f64, u64),
) {
    hub.end(None, DisconnectReason::Replaced);
    if !codecs.contains(&agreed.codec) {
        warn!(codec = ?agreed.codec, "the client chose a codec that wasn't offered");
        control.close();
        return;
    }
    let ip = agreed.peer.ip();
    let session = MoonlightActiveSession {
        // The number comes from the control stream, which also reports the end of the session.
        // Holding the lock keeps such a report waiting until the session is in place.
        session_id: 0,
        peer: agreed.peer,
        client_name: agreed.client_name.clone(),
        app_id: agreed.app_id.clone(),
        width: agreed.width,
        height: agreed.height,
        fps_num: agreed.fps_num,
        fps_den: agreed.fps_den,
        codec: agreed.codec,
        pixel_format: agreed.pixel_format,
        bitrate_kbps: agreed.bitrate_kbps,
        audio_packet_ms: agreed.audio_packet_ms,
        video_encrypted: agreed.video_encrypted(),
        audio_encrypted: agreed.audio_encrypted(),
    };
    let params = VideoStreamParams {
        packet_size: agreed.packet_size,
        fec_percentage: agreed.fec_percentage,
        min_required_fec_packets: agreed.min_required_fec_packets,
        fps_num: agreed.fps_num,
        fps_den: agreed.fps_den,
        pacing_fraction: pacing.0,
        max_pacing_us: pacing.1,
    };
    let mut active = hub.active();
    let key = |encrypted: bool| encrypted.then(|| agreed.key.clone());
    hub.video.open(Invitation { ip, word: agreed.video_ping_payload }, params, key(session.video_encrypted));
    hub.audio.open(Invitation { ip, word: agreed.audio_ping_payload }, key(session.audio_encrypted));
    let session = MoonlightActiveSession { session_id: control.open(ip, agreed.key.clone()), ..session };
    *active = Some(session.clone());
    drop(active);
    hub.tell(MoonlightEvent::SessionStarted(session));
}
