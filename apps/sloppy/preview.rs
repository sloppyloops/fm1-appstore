// SPDX-License-Identifier: MIT
//! The audio preview: a firmware's 5-second clip (`<id>.mp3`, at most CLIP_MOST bytes, mono MPEG-2), fetched whole a
//! moment after its page opens, checked against the full SHA-256 its signed credits give, then decoded a frame at a
//! time with apps/mp3's minimp3 port (CC0) and played through kit/audio.rs (MPL-2.0, felucca-bsp's I2S), polled:
//! [`pump`] fills whichever half buffer has come free, from the page's loop and from the network's wait (main.rs
//! RadioLink), so a fetch doesn't starve it. Any key stops it (picker.rs).
//!
//! Its RAM, none of it on the stack (pump runs inside smoltcp's poll, ~20 KB deep): the clip in the picker's arena
//! (its thumbnails are dropped first and come back when wanted), the decoder's state and a frame of samples in [`Room`]
//! and its per-frame scratch in [`Work`] (both placed by `hw`: on the unit in .dma and .bss), the sound's two half
//! buffers given to the output by `hw::sound`. The directory and smoltcp's storage are never touched.
use crate::hw;
use crate::volume::{gain_of, next_gain};
use crate::minimp3::{FrameInfo, MAX_SAMPLES_PER_FRAME, Mp3Dec, Work, mp3dec_decode_frame_in, mp3dec_init};
use kit::Global;
use kit::audio::{RATE_DEN, RATE_NUM};

/// The biggest clip: the picker's arena, where it goes (the catalog's largest is 20,271 B: 5 s at 32 kbps).
pub const CLIP_MOST: usize = 20 * 1024;
/// The DAC's frames in each of the two half buffers: 640, 14.5 ms at its ~44.1 kHz (stereo i32: 10 KB for both).
pub const HALF_FRAMES: usize = 640;
pub const BUF_WORDS: usize = 2 * 2 * HALF_FRAMES;
/// What a playing preview keeps from one frame to the next: the decoder's state and its last frame's samples.
#[repr(C)]
pub struct Room {
    dec: Mp3Dec,
    pcm: [i16; MAX_SAMPLES_PER_FRAME],
}

struct Player {
    out: hw::Sound,
    d: Decoding,
}

struct Decoding {
    clip: *const u8,
    clip_len: usize,
    at: usize,
    /// Samples (per channel) decoded in pcm, and the read position in them, 16.16.
    frame: u32,
    pos: u32,
    step: u32,
    channels: u32,
    halves: u32,
    /// The clip has ended, and the silent halves filled since (it's done when both halves are silent).
    ended: bool,
    after_end: u32,
    /// DAC frames sent since the start (the fade in), and a fade out's frames so far (stop(); None: none).
    sent: u32,
    fading: Option<u32>,
}

/// The fade in at the start and the fade out when a preview is cut short: 512 DAC frames, ~11.6 ms.
pub const RAMP_FRAMES: u32 = 512;
/// How long stop() waits at most for the fade out and the silent halves after it.
const STOP_MOST_MS: u32 = 100;

static PLAYER: Global<Option<Player>> = Global::new(None);
static MEM: Global<Option<(&'static mut Room, &'static mut Work)>> = Global::new(None);
/// The gain the last half buffer ended on (Q15), u32::MAX before the first.
static GAIN: Global<u32> = Global::new(u32::MAX);

/// The decoder's RAM, given once (zeros are a valid Room and Work).
pub fn give(room: &'static mut Room, work: &'static mut Work) {
    // Safety: one thread; set before anything plays.
    unsafe { *MEM.get() = Some((room, work)) };
}

/// Starts the clip, which stays where it is (and unchanged) until [`stop`] or its end: false if there's no sound to
/// be had (no RAM given, the output busy).
pub fn start(clip: &[u8]) -> bool {
    stop();
    // Safety: one thread, and nothing is playing (stop()), so nothing else holds the room.
    let Some((room, _)) = (unsafe { MEM.get() }).as_mut() else { return false };
    room.dec.clear();
    mp3dec_init(&mut room.dec);
    let Some(out) = hw::sound(clip) else { return false };
    let d = Decoding {
        clip: clip.as_ptr(),
        clip_len: clip.len().min(CLIP_MOST),
        at: 0,
        frame: 0,
        pos: 0,
        step: 0,
        channels: 1,
        halves: 0,
        ended: false,
        after_end: 0,
        sent: 0,
        fading: None,
    };
    // The pot's gain from the first half (no smoothing from an earlier preview's), faded in from silence.
    GAIN.set(u32::MAX);
    // Safety: one reference, here and in pump(), never at once.
    unsafe { *PLAYER.get() = Some(Player { out, d }) };
    pump();
    true
}

/// How far through the clip it is (its bytes decoded), in percent: None when nothing plays.
pub fn progress() -> Option<u32> {
    // Safety: read only.
    let p = unsafe { PLAYER.get() }.as_ref()?;
    Some(if p.d.ended { 100 } else { (p.d.at * 100 / p.d.clip_len.max(1)) as u32 })
}

pub fn playing() -> bool {
    // Safety: read only.
    unsafe { PLAYER.get() }.is_some()
}

/// Stops it: cut short, its sound faded out over RAMP_FRAMES in the next free half, then both halves made silent
/// (the output itself keeps running on silence: hw::sound), waiting for them (~30 ms, at most STOP_MOST_MS); never
/// a sample's jump, never a half left with old sound in it that the DMA would play again. The halves it filled.
pub fn stop() -> Option<u32> {
    // Safety: as in start(); each reference to the player ends before pump_one() takes its own.
    let player = || unsafe { PLAYER.get() };
    let d = &mut player().as_mut()?.d;
    if d.fading.is_none() && !d.ended {
        d.fading = Some(0);
    }
    let mut halves = d.halves;
    let t0 = hw::ms();
    while player().is_some() && hw::ms().wrapping_sub(t0) < STOP_MOST_MS {
        if !pump_one() {
            hw::hal_delay_us(500);
        }
        halves = player().as_ref().map_or(halves, |p| p.d.halves);
    }
    // (Given up waiting: dropped all the same.)
    player().take();
    Some(halves)
}

/// Decodes the next frame into room.pcm: false at the clip's end.
fn next_frame(p: &mut Decoding, room: &mut Room, work: &mut Work) -> bool {
    // Safety: the clip the picker gave start(), left as it is until stop() (picker.rs keeps the arena for it).
    let clip = unsafe { core::slice::from_raw_parts(p.clip, p.clip_len) };
    while p.at < clip.len() {
        let mut info = FrameInfo::default();
        let n = mp3dec_decode_frame_in(&mut room.dec, &clip[p.at..], Some(&mut room.pcm), &mut info, work);
        if info.frame_bytes <= 0 {
            return false;
        }
        p.at += info.frame_bytes as usize;
        if n > 0 && info.hz > 0 {
            p.frame = n as u32;
            p.pos = 0;
            p.channels = info.channels.clamp(1, 2) as u32;
            // In 1/65536ths of a sample a DAC frame, from the rate the DAC runs at (about 44118 Hz).
            p.step = ((u64::from(info.hz as u32) * u64::from(RATE_DEN) << 16) / u64::from(RATE_NUM)) as u32;
            return true;
        }
    }
    false
}

/// Fills the half buffers that have come free: call at least every ~10 ms (each is 14.5 ms of sound). It decodes a
/// frame (26 ms of 22.05 kHz) whenever the last is used up. After the clip's end (or a fade out's), silent halves
/// until both are, then it's done.
pub fn pump() {
    while pump_one() {}
}

/// One free half filled, if one is: whether one was (false also when it's done, or nothing plays).
fn pump_one() -> bool {
    // Safety: one thread; pump isn't re-entered (hw::sound's output doesn't call it).
    let slot = unsafe { PLAYER.get() };
    let Some(Player { out, d: p }) = slot.as_mut() else { return false };
    // Safety: given once, used only here and in start(), never at once.
    let Some((room, work)) = (unsafe { MEM.get() }).as_mut() else { return false };
    let Some(which) = out.free_half() else { return false };
    if p.after_end >= 2 {
        // Both halves are silent now: done (the DMA goes on playing them).
        *slot = None;
        return false;
    }
    if p.ended {
        p.after_end += 1;
    }
    p.halves += 1;
    // The pot (none read yet: full scale), as the gain this half ramps to.
    let target = gain_of(hw::master().unwrap_or(1023));
    let g0 = match GAIN.read() {
        u32::MAX => target,
        g => g,
    };
    let g1 = next_gain(g0, target);
    GAIN.set(g1);
    let half = out.half(which);
    let n = (half.len() / 2) as i64;
    for f in 0..half.len() / 2 {
        while !p.ended && (p.pos >> 16) >= p.frame {
            if !next_frame(p, room, work) {
                p.ended = true;
            }
        }
        let (l, r) = if p.ended {
            (0, 0)
        } else {
            let i = (p.pos >> 16) as usize;
            p.pos += p.step;
            if p.channels == 2 { (room.pcm[2 * i], room.pcm[2 * i + 1]) } else { (room.pcm[i], room.pcm[i]) }
        };
        // 24-bit samples, the gain ramped from g0 to g1 across the half (Q15: full scale is a sample << 8), faded in
        // over the first RAMP_FRAMES, and out over RAMP_FRAMES once stop() asks.
        let mut g = i64::from(g0) + (i64::from(g1) - i64::from(g0)) * f as i64 / n;
        if p.sent < RAMP_FRAMES {
            g = g * i64::from(p.sent) / i64::from(RAMP_FRAMES);
        }
        if let Some(k) = p.fading {
            g = g * i64::from(RAMP_FRAMES.saturating_sub(k)) / i64::from(RAMP_FRAMES);
            p.fading = Some(k + 1);
            if k + 1 >= RAMP_FRAMES {
                p.ended = true;
            }
        }
        let g = g as i32;
        half[2 * f] = (i32::from(l) * g) >> 7;
        half[2 * f + 1] = (i32::from(r) * g) >> 7;
        p.sent = p.sent.saturating_add(1);
    }
    out.filled();
    true
}
