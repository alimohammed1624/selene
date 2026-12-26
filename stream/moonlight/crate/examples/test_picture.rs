//! Streams a moving test picture and a tone to Moonlight, and prints what comes back.
//!
//!     cargo run --release --features lab --example test_picture -- --state DIR [options]
//!
//! Commands on standard input: `rumble PAD LOW HIGH`, `disconnect`, `quit`.
//! The number in the picture is the steady clock in units of one frame, so a screen capture on
//! the same computer shows how old the picture is.

use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSrc};
use selene_moonlight::*;

#[derive(Clone)]
struct Options {
    port: u16,
    bind: String,
    state: String,
    pin: Option<String>,
    encoder: String,
    policy: EncryptionPolicy,
    kbps: Option<u32>,
    beep: bool,
    /// Only key frames.
    keys: bool,
    /// Picture that can't be compressed well, for big frames.
    noise: bool,
    mute: bool,
}

fn options() -> Result<Options> {
    let mut options = Options {
        port: 25989,
        bind: "127.0.0.1".into(),
        state: String::new(),
        pin: None,
        encoder: "va".into(),
        policy: EncryptionPolicy::RequireForOthers,
        kbps: None,
        beep: false,
        keys: false,
        noise: false,
        mute: false,
    };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        let mut value = || words.next().with_context(|| format!("{word} needs a value"));
        match word.as_str() {
            "--port" => options.port = value()?.parse()?,
            "--bind" => options.bind = value()?,
            "--state" => options.state = value()?,
            "--pin" => options.pin = Some(value()?),
            "--encoder" => options.encoder = value()?,
            "--kbps" => options.kbps = Some(value()?.parse()?),
            "--beep" => options.beep = true,
            "--mute" => options.mute = true,
            "--noise" => options.noise = true,
            "--keys" => options.keys = true,
            "--encryption" => {
                options.policy = match value()?.as_str() {
                    "others" => EncryptionPolicy::RequireForOthers,
                    "always" => EncryptionPolicy::RequireAlways,
                    "prefer" => EncryptionPolicy::Prefer,
                    other => bail!("unknown policy {other}"),
                }
            }
            other => bail!("unknown option {other}"),
        }
    }
    if options.state.is_empty() {
        bail!("--state DIR is missing: the folder for keys and paired clients");
    }
    Ok(options)
}

fn steady() -> Duration {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a valid place for the result.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

#[derive(Default)]
struct Counts {
    frames: AtomicU64,
    bytes: AtomicU64,
    keys: AtomicU64,
    skipped: AtomicU64,
    sounds: AtomicU64,
}

struct Running {
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_ansi(false).with_writer(std::io::stderr).init();
    let options = options()?;
    gst::init()?;
    let server = Arc::new(MoonlightServer::start(MoonlightConfig {
        bind_ip: options.bind.parse()?,
        ports: MoonlightPorts::from_http_port(options.port),
        hostname: "Selene test".into(),
        state_dir: Some(options.state.clone().into()),
        apps: vec![MoonlightAppEntry { numeric_id: 1, id: "test".into(), title: "Test".into(), box_art_png: None }],
        auto_pin: options.pin.clone(),
        encryption: options.policy,
        ..Default::default()
    })?);
    let (send, commands) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    println!("ready");

    let counts = Arc::new(Counts::default());
    let want_key = Arc::new(AtomicBool::new(false));
    let input = server.input_receiver();
    let mut running: Option<Running> = None;
    let mut report = Instant::now();
    loop {
        for event in server.poll_events() {
            match event {
                MoonlightEvent::SessionStarted(session) => {
                    println!("{:.3} started {session:?}", steady().as_secs_f64());
                    drop(running.take());
                    running = Some(start(&server, &options, &session, &want_key, &counts)?);
                }
                MoonlightEvent::SessionEnded { reason, .. } => {
                    println!("{:.3} ended {reason:?}", steady().as_secs_f64());
                    running = None;
                }
                MoonlightEvent::IdrRequested => {
                    println!("{:.3} keyframe", steady().as_secs_f64());
                    want_key.store(true, Relaxed);
                }
                MoonlightEvent::StopApp => {
                    println!("stop app");
                    server.clear_current_game();
                }
                other => println!("{other:?}"),
            }
        }
        if let Ok(events) = input.recv_timeout(Duration::from_millis(5)) {
            events.iter().for_each(|event| println!("{:.3} input {event:?}", steady().as_secs_f64()));
        }
        match commands.try_recv().as_deref().map(|line| line.split_whitespace().collect::<Vec<_>>()).as_deref() {
            Ok(["rumble", pad, low, high]) => server.send_haptic_feedback(HapticFeedback::Rumble {
                gamepad: pad.parse()?,
                low_frequency: low.parse()?,
                high_frequency: high.parse()?,
            }),
            Ok(["disconnect"]) => server.disconnect_active_session(),
            Ok(["quit"]) => break,
            _ => {}
        }
        if report.elapsed() > Duration::from_secs(5) {
            let seconds = report.elapsed().as_secs_f64();
            report = Instant::now();
            let memory = std::fs::read_to_string("/proc/self/status")?;
            let field = |name: &str| {
                let line = memory.lines().find(|line| line.starts_with(name)).unwrap_or_default();
                line.split_whitespace().nth(1).unwrap_or("?").to_owned()
            };
            println!(
                "{:.3} stats fps {:.1} mbit {:.2} keys {} skipped {} sounds {:.0}/s rss {} threads {}",
                steady().as_secs_f64(),
                counts.frames.swap(0, Relaxed) as f64 / seconds,
                counts.bytes.swap(0, Relaxed) as f64 * 8e-6 / seconds,
                counts.keys.swap(0, Relaxed),
                counts.skipped.swap(0, Relaxed),
                counts.sounds.swap(0, Relaxed) as f64 / seconds,
                field("VmRSS:"),
                field("Threads:"),
            );
        }
    }
    drop(running);
    drop(server);
    let names = std::fs::read_dir("/proc/self/task")?
        .flatten()
        .filter_map(|task| std::fs::read_to_string(task.path().join("comm")).ok());
    println!("closed, threads left: {}", names.map(|name| name.trim().to_owned()).collect::<Vec<_>>().join(", "));
    Ok(())
}

fn start(
    server: &Arc<MoonlightServer>,
    options: &Options,
    session: &MoonlightActiveSession,
    want_key: &Arc<AtomicBool>,
    counts: &Arc<Counts>,
) -> Result<Running> {
    let stop = Arc::new(AtomicBool::new(false));
    let video = {
        let (server, options, session) = (server.clone(), options.clone(), session.clone());
        let (stop, want_key, counts) = (stop.clone(), want_key.clone(), counts.clone());
        move || {
            if let Err(error) = picture(&server, &options, &session, &stop, &want_key, &counts) {
                eprintln!("picture: {error:#}");
            }
        }
    };
    let sound = {
        let (server, options, session) = (server.clone(), options.clone(), session.clone());
        let (stop, counts) = (stop.clone(), counts.clone());
        move || {
            if let Err(error) = sound(&server, &options, &session, &stop, &counts) {
                eprintln!("sound: {error:#}");
            }
        }
    };
    let threads = vec![std::thread::spawn(video), std::thread::spawn(sound)];
    Ok(Running { stop, threads })
}

struct Pipeline(gst::Pipeline);

impl Pipeline {
    fn new(text: &str) -> Result<(Self, AppSrc, AppSink)> {
        let pipeline = gst::parse::launch(text)?.downcast::<gst::Pipeline>().ok().context("not a pipeline")?;
        let part = |name| pipeline.by_name(name).context("part of the pipeline is missing");
        let source = part("in")?.downcast::<AppSrc>().ok().context("no appsrc")?;
        let sink = part("out")?.downcast::<AppSink>().ok().context("no appsink")?;
        pipeline.set_state(gst::State::Playing)?;
        Ok((Self(pipeline), source, sink))
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

fn picture(
    server: &MoonlightServer,
    options: &Options,
    session: &MoonlightActiveSession,
    stop: &AtomicBool,
    want_key: &AtomicBool,
    counts: &Counts,
) -> Result<()> {
    let (width, height, fps) = (session.width as usize, session.height as usize, session.fps_num);
    // Room for parity and headers.
    let kbps = options.kbps.unwrap_or(session.bitrate_kbps * 3 / 4);
    let encoder = match (options.encoder.as_str(), session.codec) {
        ("va", VideoCodec::H264) => format!(
            "vah264enc bitrate={kbps} rate-control=cbr key-int-max=1024 b-frames=0 ref-frames=1 target-usage=7 ! \
             video/x-h264,profile=high,stream-format=byte-stream,alignment=au"
        ),
        ("va", VideoCodec::Hevc) => format!(
            "vah265enc bitrate={kbps} rate-control=cbr key-int-max=1024 b-frames=0 ref-frames=1 target-usage=7 ! \
             video/x-h265,profile=main,stream-format=byte-stream,alignment=au"
        ),
        (_, VideoCodec::H264) => format!(
            "x264enc bitrate={kbps} tune=zerolatency speed-preset=ultrafast key-int-max=1024 threads=2 ! \
             video/x-h264,stream-format=byte-stream,alignment=au"
        ),
        (_, VideoCodec::Hevc) => format!(
            "x265enc bitrate={kbps} tune=zerolatency speed-preset=ultrafast key-int-max=1024 ! \
             video/x-h265,stream-format=byte-stream,alignment=au"
        ),
    };
    let (pipeline, source, sink) = Pipeline::new(&format!(
        "appsrc name=in is-live=true format=time caps=video/x-raw,format=NV12,width={width},height={height},framerate={fps}/1 ! \
         {encoder} ! appsink name=out sync=false max-buffers=4"
    ))?;
    let mut image = vec![0u8; width * height * 3 / 2];
    let frame_ns = 1_000_000_000 / u64::from(fps);
    let mut number = steady().as_nanos() as u64 / frame_ns + 1;
    let first = number;
    while !stop.load(Relaxed) {
        std::thread::sleep(Duration::from_nanos(number * frame_ns).saturating_sub(steady()));
        let begin = steady();
        draw(&mut image, width, height, number);
        if options.noise {
            let mut random = number | 1;
            for part in image[..width * height / 4].as_chunks_mut::<8>().0 {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                part.copy_from_slice(&(random >> 1 & 0x7F7F_7F7F_7F7F_7F7F).to_le_bytes());
            }
        }
        if options.keys || want_key.swap(false, Relaxed) {
            let force = gst::Structure::builder("GstForceKeyUnit").field("all-headers", true).build();
            sink.send_event(gst::event::CustomUpstream::new(force));
        }
        let mut buffer = gst::Buffer::from_slice(image.clone());
        buffer.get_mut().context("buffer")?.set_pts(gst::ClockTime::from_nseconds((number - first) * frame_ns));
        source.push_buffer(buffer)?;
        let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(500)) else {
            bail!("the encoder gave nothing: {:?}", pipeline.0.bus().and_then(|bus| bus.pop()));
        };
        let encoded = sample.buffer().context("no data")?;
        let key = !encoded.flags().contains(gst::BufferFlags::DELTA_UNIT);
        let data = encoded.map_readable()?;
        let result =
            server.send_video_frame(&data, key, begin.as_micros() as u64, (steady() - begin).as_micros() as u64)?;
        match result {
            VideoSendResult::Queued { .. } => {
                counts.frames.fetch_add(1, Relaxed);
                counts.keys.fetch_add(key.into(), Relaxed);
                counts.bytes.fetch_add(data.len() as u64, Relaxed);
            }
            _ => {
                counts.skipped.fetch_add(1, Relaxed);
            }
        }
        // Skip what can't be drawn in time, so that the number stays equal to the clock.
        number = (number + 1).max(steady().as_nanos() as u64 / frame_ns);
    }
    Ok(())
}

/// Digits as rows of three bits.
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 2, 2, 2],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// Side of a square of the barcode, which has 32 of them in the middle of the picture:
/// 24 bits of the number, most significant first, and 8 bits of their sum.
const CELL: usize = 32;

fn draw(image: &mut [u8], width: usize, height: usize, number: u64) {
    let (light, colour) = image.split_at_mut(width * height);
    for (y, row) in light.chunks_exact_mut(width).enumerate() {
        let shift = number as usize * 3 + y;
        for (x, pixel) in row.iter_mut().enumerate() {
            *pixel = 60 + ((x + shift) / 4 % 64) as u8;
        }
    }
    let tint = (number / 4 % 128) as u8;
    for (n, pixel) in colour.iter_mut().enumerate() {
        *pixel = if n % 2 == 0 { 64 + tint } else { 192 - tint };
    }
    let mut fill = |x: usize, y: usize, w: usize, h: usize, value: u8| {
        for row in light.chunks_exact_mut(width).take((y + h).min(height)).skip(y) {
            row[x.min(width)..(x + w).min(width)].fill(value);
        }
    };
    let bits = number as u32 & 0xFF_FFFF;
    let sum = bits.to_be_bytes().iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    let bits = bits << 8 | u32::from(sum);
    let (left, top) = ((width - 32 * CELL) / 2, height / 2);
    fill(left - 8, top - 8, 32 * CELL + 16, CELL + 16, 16);
    for bit in 0..32 {
        fill(left + bit * CELL, top, CELL, CELL, if bits >> (31 - bit) & 1 != 0 { 235 } else { 16 });
    }
    for (n, digit) in format!("{:08}", number % 100_000_000).bytes().enumerate() {
        for (y, row) in DIGITS[usize::from(digit - b'0')].iter().enumerate() {
            for x in 0..3 {
                let value = if row >> (2 - x) & 1 != 0 { 235 } else { 16 };
                fill(left + n * 60 + x * 14, height / 4 + y * 14, 14, 14, value);
            }
        }
    }
    // A ball that shows how smooth the movement is.
    fill(number as usize * 8 % (width - 60), height * 3 / 4, 60, 60, 235);
}

fn sound(
    server: &MoonlightServer,
    options: &Options,
    session: &MoonlightActiveSession,
    stop: &AtomicBool,
    counts: &Counts,
) -> Result<()> {
    let ms = u64::from(session.audio_packet_ms);
    let (_pipeline, source, sink) = Pipeline::new(&format!(
        "appsrc name=in is-live=true format=time caps=audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved ! \
         opusenc bitrate=128000 bitrate-type=cbr frame-size={ms} audio-type=restricted-lowdelay ! appsink name=out sync=false max-buffers=8"
    ))?;
    let samples = 48 * ms;
    let mut number = steady().as_millis() as u64 / ms + 1;
    let first = number;
    while !stop.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(number * ms).saturating_sub(steady()));
        let mut data = Vec::with_capacity(samples as usize * 4);
        for n in number * samples..(number + 1) * samples {
            let second = n % 48000;
            let wave = |hertz: f64| (second as f64 / 48000.0 * hertz * std::f64::consts::TAU).sin();
            // With --beep: 50 ms of a high tone at the start of every second.
            let beep = if options.beep && second < 2400 { 0.5 * wave(3000.0) } else { 0.0 };
            let value = ((0.25 * wave(440.0) + beep) * 32767.0) as i16;
            data.extend_from_slice(&value.to_le_bytes());
            data.extend_from_slice(&value.to_le_bytes());
        }
        let mut buffer = gst::Buffer::from_slice(data);
        buffer.get_mut().context("buffer")?.set_pts(gst::ClockTime::from_mseconds((number - first) * ms));
        source.push_buffer(buffer)?;
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
            let encoded = sample.buffer().context("no data")?.map_readable()?;
            // Two header packets come before the sound.
            if !options.mute && !encoded.starts_with(b"OpusHead") && !encoded.starts_with(b"OpusTags") {
                counts.sounds.fetch_add(server.send_audio_opus(&encoded, ms as u32)?.into(), Relaxed);
            }
        }
        number += 1;
    }
    Ok(())
}
