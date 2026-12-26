//! Turns pictures into H.264 or H.265 on the GPU, through GStreamer.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSrc};
use selene_moonlight::{MoonlightServer, PixelFormat, VideoCodec};

use crate::rdp::{Cursor, Screen, lock};

/// GStreamer elements that every stream needs, and the plugin of each.
const PARTS: [(&str, &str); 4] =
    [("appsrc", "app"), ("videoconvert", "videoconvertscale"), ("h264parse", "videoparsersbad"), ("h265parse", "videoparsersbad")];

/// What can turn pictures into this codec here, best first. VA-API is for AMD and Intel.
/// Some Intel GPUs only have the "lp" kind. NVIDIA's has not been tested.
fn elements(codec: VideoCodec) -> [&'static str; 3] {
    match codec {
        VideoCodec::H264 => ["vah264enc", "vah264lpenc", "nvh264enc"],
        VideoCodec::Hevc => ["vah265enc", "vah265lpenc", "nvh265enc"],
    }
}

/// The encoder for this codec, on the GPU that the VM uses if it has one.
fn find(codec: VideoCodec, gpu: &str) -> Option<String> {
    let node = gpu.rsplit('/').next().unwrap_or_default();
    // With several GPUs, the names for all but the first contain the device.
    let on_node = |name: &str| name.strip_prefix("va").map(|rest| format!("va{node}{rest}"));
    let names = elements(codec);
    let there = |name: &String| gst::ElementFactory::find(name).is_some();
    names.iter().filter_map(|name| on_node(name)).find(there).or_else(|| names.iter().map(|&name| name.to_owned()).find(there))
}

/// The codecs that this computer can encode, and the plugins that are missing.
pub fn abilities(gpu: &str) -> Result<(Vec<VideoCodec>, Vec<&'static str>)> {
    gst::init()?;
    let missing = PARTS.iter().filter(|(element, _)| gst::ElementFactory::find(element).is_none()).map(|(_, plugin)| *plugin).collect();
    Ok(([VideoCodec::H264, VideoCodec::Hevc].into_iter().filter(|codec| find(*codec, gpu).is_some()).collect(), missing))
}

#[derive(Default)]
pub struct Stats {
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    pub encode_us: AtomicU64,
    /// Time that new pictures waited before the encoder got them.
    pub wait_us: AtomicU64,
}

pub struct Video {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    pub colors: PixelFormat,
    pub kbps: u32,
    pub gpu: String,
}

/// Draws the mouse cursor, which Remote Desktop sends separately, into a picture.
fn draw(cursor: &Cursor, at: (i32, i32), pixels: &mut [u8], width: usize, height: usize) {
    let (left, top) = (at.0 - cursor.tip.0, at.1 - cursor.tip.1);
    for (row, line) in cursor.pixels.chunks_exact(cursor.width.max(1) * 4).enumerate() {
        let y = top + row as i32;
        for (column, from) in line.as_chunks::<4>().0.iter().enumerate() {
            let x = left + column as i32;
            if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                continue;
            }
            let (to, alpha) = (&mut pixels[(y as usize * width + x as usize) * 4..][..3], u32::from(from[3]));
            for (to, from) in to.iter_mut().zip(from) {
                *to = ((u32::from(*from) * alpha + u32::from(*to) * (255 - alpha)) / 255) as u8;
            }
        }
    }
}

fn pipeline(video: &Video) -> Result<gst::Pipeline> {
    let Video { width, height, fps, codec, kbps, .. } = *video;
    let encoder = find(codec, &video.gpu).context("no GPU encoder")?;
    let (parser, format) = match codec {
        VideoCodec::Hevc => ("h265parse", "video/x-h265"),
        VideoCodec::H264 => ("h264parse", "video/x-h264"),
    };
    // Range, matrix, transfer and primaries, as GStreamer numbers them.
    let colors = match video.colors {
        PixelFormat::Nv12LimitedBt709 => "bt709",
        PixelFormat::Nv12LimitedBt601 => "bt601",
        PixelFormat::Nv12FullBt709 => "1:3:5:1",
        PixelFormat::Nv12FullBt601 => "1:4:16:4",
    };
    let on_gpu = encoder.starts_with("va");
    let convert = match encoder.strip_prefix("varender").and_then(|rest| rest.split_once('h')) {
        Some((number, _)) => format!("varender{number}postproc"),
        None if on_gpu => "vapostproc".to_owned(),
        None => "videoconvert n-threads=4".to_owned(),
    };
    let memory = if on_gpu { "(memory:VAMemory)" } else { "" };
    let line = format!(
        "appsrc name=in is-live=true format=time caps=video/x-raw,format=BGRx,width={width},height={height},framerate={fps}/1 \
         ! {convert} ! video/x-raw{memory},format=NV12,width={width},height={height},colorimetry={colors} \
         ! {encoder} name=encoder ! {parser} config-interval=-1 ! {format},stream-format=byte-stream,alignment=au \
         ! appsink name=out sync=false max-buffers=8"
    );
    tracing::info!("{line}");
    let pipeline = gst::parse::launch(&line)?.downcast::<gst::Pipeline>().ok().context("no pipeline")?;
    let element = pipeline.by_name("encoder").context("no encoder")?;
    let bitrate = kbps.to_string();
    let wishes: &[(&str, &str)] = if on_gpu {
        &[("rate-control", "cbr"), ("bitrate", &bitrate), ("b-frames", "0"), ("ref-frames", "1"), ("key-int-max", "1024"), ("target-usage", "6")]
    } else {
        &[("rc-mode", "cbr"), ("bitrate", &bitrate), ("bframes", "0"), ("gop-size", "-1"), ("zerolatency", "true"), ("preset", "low-latency-hq")]
    };
    for (name, value) in wishes {
        // Not every encoder has them all, and some GPUs lack a value, such as the constant bitrate.
        match element.find_property(name) {
            Some(property) if gst::glib::Value::deserialize(value, property.value_type()).is_ok() => element.set_property_from_str(name, value),
            Some(_) => tracing::warn!("{encoder} has no {name}={value} and keeps its default"),
            None => (),
        }
    }
    Ok(pipeline)
}

/// Encodes the screen and sends it until the screen stops.
pub fn stream(server: Arc<MoonlightServer>, screen: &Screen, video: &Video, key: &AtomicBool, stats: &Arc<Stats>) -> Result<()> {
    let (width, height) = (video.width as usize, video.height as usize);
    let pipeline = pipeline(video)?;
    let source = pipeline.by_name("in").and_then(|element| element.downcast::<AppSrc>().ok()).context("no source")?;
    let sink = pipeline.by_name("out").and_then(|element| element.downcast::<AppSink>().ok()).context("no sink")?;
    let encoder = pipeline.by_name("encoder").context("no encoder")?;
    let bus = pipeline.bus().context("no bus")?;
    pipeline.set_state(gst::State::Playing)?;
    let (begin, counts) = (Instant::now(), stats.clone());
    let sending = std::thread::Builder::new().name("send".into()).spawn(move || {
        while let Ok(sample) = sink.pull_sample() {
            let Some((buffer, data)) = sample.buffer().and_then(|buffer| Some((buffer, buffer.map_readable().ok()?))) else { continue };
            let now = begin.elapsed().as_micros() as u64;
            // GStreamer's encoders move all times forward by 1,000 hours.
            let took = now.saturating_sub(buffer.pts().map_or(0, |time| time.useconds() % 3_600_000_000_000));
            counts.frames.fetch_add(1, Relaxed);
            counts.bytes.fetch_add(data.len() as u64, Relaxed);
            counts.encode_us.fetch_add(took, Relaxed);
            let is_key = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
            if let Err(error) = server.send_video_frame(&data, is_key, now - took, took) {
                tracing::warn!("{error}");
            }
        }
    })?;
    let worked = feed(&source, &encoder, &bus, screen, video, key, stats, begin, (width, height));
    let _ = source.end_of_stream();
    pipeline.set_state(gst::State::Null)?;
    let _ = sending.join();
    worked
}

#[allow(clippy::too_many_arguments)] // the inside of `stream`, apart so that it can use `?`
fn feed(
    source: &AppSrc,
    encoder: &gst::Element,
    bus: &gst::Bus,
    screen: &Screen,
    video: &Video,
    key: &AtomicBool,
    stats: &Stats,
    begin: Instant,
    (width, height): (usize, usize),
) -> Result<()> {
    let size = width * height * 4;
    let pool = gst::BufferPool::new();
    let mut config = pool.config();
    config.set_params(None, size as u32, 4, 8);
    pool.set_config(config)?;
    pool.set_active(true)?;
    let gap = Duration::from_secs(1) / video.fps.max(1);
    let (mut last, mut next) = (u64::MAX, Instant::now());
    while !screen.stopped() {
        if let Some(message) = bus.pop_filtered(&[gst::MessageType::Error])
            && let gst::MessageView::Error(error) = message.view()
        {
            anyhow::bail!("the encoder failed: {}", error.error());
        }
        // A picture that lines up behind another one only gets old. So while the encoder can't follow, wait,
        // and then take the newest. GStreamer could wait in push_buffer, but forever if the encoder fails meanwhile.
        if source.current_level_bytes() > 0 {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let mut buffer = pool.acquire_buffer(None)?;
        let writable = buffer.get_mut().context("a buffer in use")?;
        {
            let mut map = writable.map_writable()?;
            let mut picture = lock(&screen.picture);
            // A picture that did not change is repeated 10 times a second, so that Moonlight knows we are here.
            let quiet = Instant::now() + Duration::from_millis(100);
            while picture.serial == last && Instant::now() < quiet && !screen.stopped() && !key.load(Relaxed) {
                picture = screen.changed.wait_timeout(picture, Duration::from_millis(20)).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
            }
            // Never faster than Moonlight asked for, but without a fixed beat, so that a new picture leaves at once.
            let now = Instant::now();
            if next > now {
                drop(picture);
                std::thread::sleep(next - now);
                picture = lock(&screen.picture);
            }
            next = Instant::now().max(next + gap / 2) + gap / 2;
            last = picture.serial;
            if (picture.width, picture.height) == (width, height) {
                map[..size].copy_from_slice(&picture.pixels);
                if let Some(at) = picture.at.take() {
                    stats.wait_us.fetch_add(at.elapsed().as_micros().min(100_000) as u64, Relaxed);
                }
            } else {
                map[..size].fill(0x20); // dark grey until Windows shows something
            }
            drop(picture);
            if let Some(cursor) = &*lock(&screen.cursor) {
                draw(cursor, (screen.x.load(Relaxed), screen.y.load(Relaxed)), &mut map, width, height);
            }
        }
        writable.set_pts(gst::ClockTime::from_useconds(begin.elapsed().as_micros() as u64));
        if key.swap(false, Relaxed) {
            encoder.send_event(gstreamer_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build());
        }
        if source.push_buffer(buffer).is_err() {
            // The reason is on the bus, a moment later.
            let message = bus.timed_pop_filtered(gst::ClockTime::from_seconds(1), &[gst::MessageType::Error]);
            let reason = message.as_ref().and_then(|message| match message.view() {
                gst::MessageView::Error(error) => Some(error.error().to_string()),
                _ => None,
            });
            anyhow::bail!("the encoder stopped: {}", reason.unwrap_or_default());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_is_cut_off_at_the_edges() {
        let cursor = Cursor { width: 2, tip: (1, 1), pixels: [[200, 100, 50, 255], [0, 0, 0, 0], [10, 10, 10, 255], [100, 100, 100, 128]].concat() };
        let mut pixels = vec![0; 3 * 2 * 4];
        draw(&cursor, (0, 0), &mut pixels, 3, 2);
        assert_eq!(pixels[..4], [50, 50, 50, 0]); // only the last pixel, half see-through
        assert!(pixels[4..].iter().all(|&value| value == 0));
        draw(&cursor, (3, 2), &mut pixels, 3, 2);
        assert_eq!(pixels[20..23], [200, 100, 50]);
    }
}
