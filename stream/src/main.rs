//! Shows a Selene VM in the Moonlight app on the same computer.
//!
//! setup/moonlight.py starts this and tells it everything, as one JSON object per line on
//! standard input: first the options, then PINs and Remote Desktop sessions. It answers with one
//! object per line on standard output. When standard input closes, the program ends.

mod encode;
mod guard;
mod pads;
mod qemu;
mod rdp;
mod sound;

use std::{
    fs::File,
    io::{BufRead, Write},
    net::{IpAddr, Ipv4Addr},
    os::fd::AsFd,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender};
use selene_moonlight::{
    GamepadState, InputEvent, MoonlightActiveSession, MoonlightAppEntry, MoonlightConfig, MoonlightEvent, MoonlightPorts, MoonlightServer, VideoCodec,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{encode::Stats, guard::Guard, pads::Pads, qemu::Sound, rdp::Screen};

/// The licences of everything that is part of this program.
const LICENSES: &str = include_str!("../LICENSES.txt");

const HELP: &str = "This program is started by \"selene stream\".
  --check GPU   print what this computer can encode, and what is missing
  --speakers    play the sound of the VM in this directory until standard input closes
  --licenses    print the licences of all parts";

/// The first line on standard input.
#[derive(Deserialize)]
struct Options {
    /// The first of the ports. The others have fixed distances from it.
    port: u16,
    /// Where the identity and the paired Moonlight are kept.
    state: PathBuf,
    /// What Moonlight calls this computer.
    name: String,
    /// The VM's GPU, like /dev/dri/renderD128.
    gpu: String,
    python: PathBuf,
    /// gamepad.py
    gamepad: PathBuf,
    /// Whether QEMU gives its sound to us.
    sound: bool,
}

/// Every other line.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Order {
    /// Lets the Moonlight that knows this PIN pair, once.
    Pin(String),
    /// Forgets a paired client by the fingerprint of its certificate.
    Unpair(String),
    /// How to reach Windows, for the next picture and until told otherwise.
    Session { arguments: Vec<String>, mouse: Option<PathBuf> },
}

/// Where our answers go. FreeRDP writes its log to standard output, in pieces that can end in the
/// middle of a line, and moonlight.py would lose the answer behind one.
static ANSWERS: OnceLock<Mutex<File>> = OnceLock::new();

/// Keeps standard output for our answers. What libraries write there goes to standard error from now on.
fn keep_output() -> std::io::Result<()> {
    let ours = std::io::stdout().as_fd().try_clone_to_owned()?;
    // SAFETY: a plain system call. Rust makes sure at the start that both numbers are open.
    if unsafe { libc::dup2(2, 1) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let _ = ANSWERS.set(Mutex::new(ours.into()));
    Ok(())
}

fn say(event: &str, mut about: Value) {
    about["event"] = event.into();
    let Some(answers) = ANSWERS.get() else { return };
    // If nobody listens any more, standard input has closed too.
    let _ = rdp::lock(answers).write_all(format!("{about}\n").as_bytes());
}

fn codec_name(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "h264",
        VideoCodec::Hevc => "hevc",
    }
}

fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words != ["--licenses"]
        && let Err(error) = keep_output()
    {
        eprintln!("no way to answer: {error}");
        std::process::exit(1);
    }
    let done = match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--check", gpu] => check(gpu),
        ["--speakers"] => speakers(),
        ["--licenses"] => std::io::stdout().write_all(LICENSES.as_bytes()).map_err(Into::into),
        [] => serve(),
        _ => {
            eprintln!("{HELP}");
            std::process::exit(2);
        }
    };
    if let Err(error) = done {
        say("error", json!({"text": format!("{error:#}")}));
        std::process::exit(1);
    }
}

fn check(gpu: &str) -> Result<()> {
    let (codecs, missing) = encode::abilities(gpu)?;
    let codecs: Vec<_> = codecs.into_iter().map(codec_name).collect();
    say("check", json!({"codecs": codecs, "missing": missing}));
    Ok(())
}

fn log() {
    use tracing_subscriber::{filter::LevelFilter, layer::SubscriberExt, util::SubscriberInitExt};
    let lines = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::io::stderr);
    tracing_subscriber::registry().with(lines).with(LevelFilter::INFO).init();
}

/// Reads lines until standard input closes.
fn listen<T: for<'a> Deserialize<'a> + Send + 'static>() -> Receiver<T> {
    let (sender, receiver) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(order) => drop(sender.send(order)),
                Err(error) => tracing::warn!("a line that makes no sense: {error}"),
            }
        }
    });
    receiver
}

fn speakers() -> Result<()> {
    let guard = Guard::start()?;
    log();
    let orders = listen::<Value>();
    let mut sound: Option<Sound> = None;
    while orders.recv_timeout(Duration::from_secs(1)) != Err(crossbeam_channel::RecvTimeoutError::Disconnected) {
        if sound.as_ref().is_some_and(Sound::works) {
            continue;
        }
        drop(sound.take());
        match Sound::listen(&guard, sound::Speakers::new()?) {
            Ok(made) => sound = Some(made),
            Err(error) => tracing::info!("no sound yet: {error:#}"),
        }
    }
    Ok(())
}

/// How to reach Windows.
#[derive(Clone)]
struct Way {
    arguments: Vec<String>,
    mouse: Option<PathBuf>,
}

/// One picture for one Moonlight.
struct Stream {
    about: MoonlightActiveSession,
    screen: Arc<Screen>,
    video: JoinHandle<()>,
    desktop: Option<JoinHandle<()>>,
}

struct Server {
    moonlight: Arc<MoonlightServer>,
    gpu: String,
    stream: Option<Stream>,
    way: Option<Way>,
    /// The way that failed. The next try waits for another one.
    lost: bool,
    /// To the thread that passes on what gamepads do. None lets go of all of them.
    pads: Sender<Option<GamepadState>>,
    key: Arc<AtomicBool>,
    stats: Arc<Stats>,
    /// Milliseconds of sound in a packet, 0 without a stream.
    packet: Arc<AtomicU32>,
    news: Sender<News>,
}

/// From the threads of a stream to the main loop.
enum News {
    DesktopEnded(rdp::Ending),
    VideoFailed(String),
}

fn serve() -> Result<()> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let options: Options = serde_json::from_str(&line).context("the options make no sense")?;
    let guard = Guard::start()?;
    log();
    let (codecs, missing) = encode::abilities(&options.gpu)?;
    anyhow::ensure!(missing.is_empty() && !codecs.is_empty(), "this computer can't encode the picture");
    let moonlight = Arc::new(MoonlightServer::start(MoonlightConfig {
        // Only this computer. Others need a security review first.
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        enable_mdns: false,
        ports: MoonlightPorts::from_http_port(options.port),
        hostname: options.name,
        state_dir: Some(options.state),
        apps: vec![MoonlightAppEntry { numeric_id: 1, id: "windows".into(), title: "Windows".into(), box_art_png: None }],
        codecs,
        ..Default::default()
    })?);
    let (news, heard) = crossbeam_channel::unbounded();
    let (pads, states) = crossbeam_channel::unbounded();
    let controllers = Pads::new(options.python, options.gamepad, guard.clone(), moonlight.clone());
    std::thread::Builder::new().name("gamepads".into()).spawn(move || controllers.work(&states))?;
    let mut server = Server {
        pads,
        moonlight: moonlight.clone(),
        gpu: options.gpu,
        stream: None,
        way: None,
        lost: false,
        key: Arc::default(),
        stats: Arc::default(),
        packet: Arc::default(),
        news,
    };
    if options.sound {
        let (server, packet) = (moonlight.clone(), server.packet.clone());
        std::thread::Builder::new().name("sound".into()).spawn(move || keep_sound(&guard, &server, &packet))?;
    }
    let clients = moonlight.paired_clients();
    say("ready", json!({"clients": clients.iter().map(|client| &client.fingerprint).collect::<Vec<_>>()}));
    server.work(&listen(), &heard, clients.len())?;
    server.end();
    // Nothing is left to save. Waiting for every thread could take longer than anyone wants to wait.
    std::process::exit(0);
}

/// Connects the VM's sound, again if the connection was cut.
fn keep_sound(guard: &Arc<Guard>, server: &Arc<MoonlightServer>, packet: &Arc<AtomicU32>) {
    let (mut sound, mut complained): (Option<Sound>, bool) = (None, false);
    loop {
        if !sound.as_ref().is_some_and(Sound::works) {
            drop(sound.take());
            let ear = sound::ToMoonlight::new(server.clone(), packet.clone());
            match ear.and_then(|ear| Sound::listen(guard, ear)) {
                Ok(made) => {
                    tracing::info!("sound connected");
                    sound = Some(made);
                }
                Err(error) if !complained => {
                    tracing::warn!("no sound yet: {error:#}");
                    complained = true;
                }
                Err(_) => (),
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

impl Server {
    fn work(&mut self, orders: &Receiver<Order>, news: &Receiver<News>, mut paired: usize) -> Result<()> {
        let input = self.moonlight.input_receiver();
        let mut report = Instant::now();
        loop {
            for event in self.moonlight.poll_events() {
                self.event(event)?;
            }
            loop {
                match orders.try_recv() {
                    Ok(order) => self.order(order),
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            for news in news.try_iter() {
                match news {
                    News::DesktopEnded(ending) => {
                        tracing::warn!(?ending, "Remote Desktop ended");
                        self.lost = true;
                        say("lost", json!({"reason": ending.reason, "code": ending.code}));
                    }
                    News::VideoFailed(error) => anyhow::bail!(error),
                }
            }
            if self.moonlight.pairing().met_unusable_key() {
                say("unusable-key", json!({}));
            }
            let clients = self.moonlight.paired_clients();
            if clients.len() != paired {
                paired = clients.len();
                say("paired", json!({"clients": clients.iter().map(|client| &client.fingerprint).collect::<Vec<_>>()}));
            }
            if let Ok(events) = input.recv_timeout(Duration::from_millis(5)) {
                events.iter().for_each(|event| self.input(event));
            }
            if report.elapsed() > Duration::from_secs(5) {
                self.report(report.elapsed().as_secs_f64());
                report = Instant::now();
            }
        }
    }

    fn event(&mut self, event: MoonlightEvent) -> Result<()> {
        match event {
            MoonlightEvent::SessionStarted(about) => {
                self.end();
                self.begin(about)?;
            }
            MoonlightEvent::SessionEnded { reason, .. } => {
                self.end();
                say("ended", json!({"reason": format!("{reason:?}")}));
            }
            MoonlightEvent::StopApp => self.moonlight.clear_current_game(),
            MoonlightEvent::IdrRequested => self.key.store(true, Relaxed),
            MoonlightEvent::LaunchApp { .. } => (),
        }
        Ok(())
    }

    fn order(&mut self, order: Order) {
        match order {
            Order::Pin(pin) => {
                if let Err(error) = self.moonlight.pairing().submit_pin(&pin) {
                    tracing::warn!("{error}");
                }
            }
            Order::Unpair(fingerprint) => {
                if let Err(error) = self.moonlight.unpair_client(&fingerprint) {
                    tracing::warn!("{error}");
                }
            }
            Order::Session { arguments, mouse } => {
                self.way = Some(Way { arguments, mouse });
                self.lost = false;
                self.connect();
            }
        }
    }

    fn begin(&mut self, about: MoonlightActiveSession) -> Result<()> {
        tracing::info!(about.width, about.height, about.fps_num, about.bitrate_kbps, codec = ?about.codec, "stream");
        let screen = Arc::new(Screen::default());
        let video = encode::Video {
            width: about.width,
            height: about.height,
            fps: about.fps_num / about.fps_den.max(1),
            codec: about.codec,
            colors: about.pixel_format,
            kbps: about.bitrate_kbps,
            gpu: self.gpu.clone(),
        };
        let (server, key, stats, news) = (self.moonlight.clone(), self.key.clone(), self.stats.clone(), self.news.clone());
        let shown = screen.clone();
        let video = std::thread::Builder::new().name("video".into()).spawn(move || {
            let work = AssertUnwindSafe(|| encode::stream(server, &shown, &video, &key, &stats));
            let failed = match catch_unwind(work) {
                Ok(Ok(())) => return,
                Ok(Err(error)) => format!("{error:#}"),
                Err(_) => "a fault in the video thread".into(), // what it was is in the log
            };
            let _ = news.send(News::VideoFailed(failed));
        })?;
        self.packet.store(about.audio_packet_ms, Relaxed);
        say(
            "started",
            json!({"width": about.width, "height": about.height, "fps": about.fps_num / about.fps_den.max(1), "codec": codec_name(about.codec)}),
        );
        self.stream = Some(Stream { about, screen, video, desktop: None });
        self.connect();
        Ok(())
    }

    /// Opens the Remote Desktop session for the running stream, if it has none.
    fn connect(&mut self) {
        let (Some(stream), Some(way), false) = (&mut self.stream, &self.way, self.lost) else { return };
        if let Some(old) = stream.desktop.take() {
            if !old.is_finished() {
                stream.desktop = Some(old);
                return;
            }
            let _ = old.join();
        }
        if let Some(path) = way.mouse.clone() {
            let screen = stream.screen.clone();
            std::thread::spawn(move || screen.find_helper(&path));
        }
        let size = format!("/size:{}x{}", stream.about.width, stream.about.height);
        let arguments: Vec<String> = ["selene-stream".to_owned(), size].into_iter().chain(way.arguments.iter().cloned()).collect();
        let (screen, news) = (stream.screen.clone(), self.news.clone());
        let desktop = std::thread::Builder::new().name("desktop".into()).spawn(move || {
            let ending = rdp::run(&screen, &arguments);
            if !screen.stopped() {
                let _ = news.send(News::DesktopEnded(ending));
            }
        });
        stream.desktop = desktop.ok();
        let shown = stream.screen.clone();
        shown.updates.store(0, Relaxed);
        std::thread::spawn(move || {
            // Tell once Windows shows something.
            for _ in 0..600 {
                if shown.connected() && shown.updates.load(Relaxed) > 0 {
                    tracing::info!("Windows shows its picture");
                    return say("connected", json!({}));
                }
                if shown.stopped() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }

    fn input(&mut self, event: &InputEvent) {
        let Some(stream) = &self.stream else { return };
        match event {
            InputEvent::Gamepad(state) => drop(self.pads.send(Some(*state))),
            other => stream.screen.input(other),
        }
    }

    fn end(&mut self) {
        self.packet.store(0, Relaxed);
        let _ = self.pads.send(None);
        let Some(stream) = self.stream.take() else { return };
        stream.screen.input(&InputEvent::ResetAll);
        stream.screen.stop();
        let _ = stream.video.join();
        // Leaving takes as long as Windows needs to answer. The session is the same one next time,
        // so wait a little, but not for a Windows that is gone.
        let begin = Instant::now();
        while stream.desktop.as_ref().is_some_and(|desktop| !desktop.is_finished()) && begin.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Writes how the stream does into the log.
    fn report(&self, seconds: f64) {
        let Some(stream) = &self.stream else { return };
        let taken = |value: &std::sync::atomic::AtomicU64| value.swap(0, Relaxed) as f64;
        let frames = taken(&self.stats.frames).max(1.0);
        tracing::info!(
            "{:.1} frames a second, {:.1} from Windows, {:.1} Mbit/s, waited {:.1} ms, encoded in {:.1} ms",
            frames / seconds,
            taken(&stream.screen.updates) / seconds,
            taken(&self.stats.bytes) * 8e-6 / seconds,
            taken(&self.stats.wait_us) / frames / 1000.0,
            taken(&self.stats.encode_us) / frames / 1000.0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_moonlight_py_sends() {
        let order = |text| serde_json::from_str::<Order>(text).unwrap();
        assert!(matches!(order(r#"{"pin": "0042"}"#), Order::Pin(pin) if pin == "0042"));
        assert!(matches!(order(r#"{"unpair": "AB"}"#), Order::Unpair(_)));
        let Order::Session { arguments, mouse } = order(r#"{"session": {"arguments": ["/v:127.0.0.1"], "mouse": null}}"#) else { panic!() };
        assert!(arguments.len() == 1 && mouse.is_none());
    }
}
