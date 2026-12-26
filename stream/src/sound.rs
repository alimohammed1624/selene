//! What happens to the VM's sound: packets for Moonlight, or this computer's speakers.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering::Relaxed},
};

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSrc;
use selene_moonlight::MoonlightServer;

use crate::qemu::Ear;

const RATE: usize = 48_000;

#[allow(non_camel_case_types)]
enum OpusEncoder {}

#[link(name = "opus")]
unsafe extern "C" {
    fn opus_encoder_create(rate: i32, channels: i32, application: i32, error: *mut i32) -> *mut OpusEncoder;
    fn opus_encoder_ctl(encoder: *mut OpusEncoder, request: i32, ...) -> i32;
    fn opus_encode(encoder: *mut OpusEncoder, sound: *const i16, frames: i32, out: *mut u8, room: i32) -> i32;
    fn opus_encoder_destroy(encoder: *mut OpusEncoder);
}

struct Opus(*mut OpusEncoder);

// SAFETY: the encoder belongs to no thread, and it is only used through `&mut`.
unsafe impl Send for Opus {}
// SAFETY: as above.
unsafe impl Sync for Opus {}

impl Opus {
    fn new() -> Result<Self> {
        let mut error = 0;
        // SAFETY: valid options from opus_defines.h, and a pointer to a live local.
        let encoder = unsafe {
            opus_encoder_create(RATE as i32, 2, 2051 /* OPUS_APPLICATION_RESTRICTED_LOWDELAY */, &mut error)
        };
        anyhow::ensure!(!encoder.is_null() && error == 0, "Opus doesn't start ({error})");
        // SAFETY: the encoder is valid, and both requests take one int.
        unsafe {
            opus_encoder_ctl(encoder, 4002 /* OPUS_SET_BITRATE */, 128_000i32);
            opus_encoder_ctl(encoder, 4006 /* OPUS_SET_VBR */, 0i32); // Moonlight repairs only packets of one size
        }
        Ok(Self(encoder))
    }

    /// Encodes one packet of stereo sound.
    fn encode<'a>(&mut self, sound: &[i16], out: &'a mut [u8]) -> Option<&'a [u8]> {
        // SAFETY: both pointers come with their lengths, and the encoder is valid.
        let size = unsafe { opus_encode(self.0, sound.as_ptr(), (sound.len() / 2) as i32, out.as_mut_ptr(), out.len() as i32) };
        (size > 0).then(|| &out[..size as usize])
    }
}

impl Drop for Opus {
    fn drop(&mut self) {
        // SAFETY: made by opus_encoder_create and not used afterwards.
        unsafe { opus_encoder_destroy(self.0) };
    }
}

pub struct ToMoonlight {
    server: Arc<MoonlightServer>,
    encoder: Opus,
    waiting: Vec<i16>,
    /// Milliseconds in a packet, as the client asked. 0 while nobody listens.
    packet: Arc<AtomicU32>,
}

impl ToMoonlight {
    pub fn new(server: Arc<MoonlightServer>, packet: Arc<AtomicU32>) -> Result<Self> {
        Ok(Self { server, encoder: Opus::new()?, waiting: Vec::new(), packet })
    }
}

impl Ear for ToMoonlight {
    fn hear(&mut self, sound: &[u8]) {
        let packet = self.packet.load(Relaxed);
        if packet == 0 {
            return self.waiting.clear();
        }
        self.waiting.extend(sound.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)));
        let values = RATE / 1000 * packet as usize * 2;
        let (whole, mut out) = (self.waiting.len() / values * values, [0; 1400]);
        for part in self.waiting[..whole].chunks_exact(values) {
            if let Some(encoded) = self.encoder.encode(part, &mut out) {
                let _ = self.server.send_audio_opus(encoded, packet);
            }
        }
        self.waiting.drain(..whole);
    }
}

/// Plays the sound here. `selene play` needs it in a VM that was started for Moonlight.
pub struct Speakers {
    source: AppSrc,
    pipeline: gst::Element,
}

impl Speakers {
    pub fn new() -> Result<Self> {
        gst::init()?;
        // PipeWire also speaks PulseAudio's language. The sink has to follow the clock: the VM sends
        // nothing while it is quiet, and without a clock each new sound would lose its beginning.
        let output = match gst::ElementFactory::find("pulsesink") {
            Some(_) => "pulsesink buffer-time=20000 latency-time=5000 client-name=Selene",
            None => "autoaudiosink",
        };
        let line = format!(
            "appsrc name=in is-live=true format=time do-timestamp=true max-time=100000000 leaky-type=downstream \
             caps=audio/x-raw,format=S16LE,rate={RATE},channels=2,layout=interleaved ! audioconvert ! audioresample ! {output}"
        );
        let pipeline = gst::parse::launch(&line)?;
        let source = pipeline.downcast_ref::<gst::Bin>().and_then(|bin| bin.by_name("in")).context("no sound pipeline")?;
        pipeline.set_state(gst::State::Playing)?;
        Ok(Self { source: source.downcast().ok().context("no sound pipeline")?, pipeline })
    }
}

impl Ear for Speakers {
    fn hear(&mut self, sound: &[u8]) {
        let _ = self.source.push_buffer(gst::Buffer::from_slice(sound.to_vec()));
    }
}

impl Drop for Speakers {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_have_one_size() {
        let (mut encoder, mut out) = (Opus::new().unwrap(), [0; 1400]);
        for milliseconds in [5, 10] {
            let quiet = vec![0; RATE / 1000 * milliseconds * 2];
            let loud: Vec<i16> = (0..quiet.len()).map(|n| ((n * n * 7919) % 60_000) as i16).collect();
            let sizes = [&quiet, &loud, &quiet].map(|sound| encoder.encode(sound, &mut out).unwrap().len());
            assert_eq!(sizes, [milliseconds * 16; 3]); // 128 kbit/s
        }
    }
}
