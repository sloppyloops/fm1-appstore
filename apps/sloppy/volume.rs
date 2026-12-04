// SPDX-License-Identifier: MIT
//! The preview's volume from the FM-1's MASTER pot (kit/master.rs): the reading as a gain with an audio taper, and
//! the gain smoothed from one half buffer to the next (preview.rs ramps it sample by sample within each). Pure:
//! tests/sloppy_lights_host.rs checks the curve and the smoothing.

/// The gain at full scale (Q15): a sample times this, >> 7, is a 24-bit sample at full scale.
pub const GAIN_FULL: u32 = 1 << 15;
/// The pot's bottom: at or under this reading, silence.
pub const POT_DEAD: u32 = 12;

/// The MASTER pot's reading (0..=1023, hw::master) as a gain, Q15: an audio taper (the cube of the turn: -6 dB at
/// about 80 %, -20 dB at about 46 %, -40 dB at about 22 %), full scale at the top, silence at the bottom.
pub fn gain_of(pot: u16) -> u32 {
    let p = u32::from(pot).min(1023);
    if p <= POT_DEAD {
        return 0;
    }
    let x = u64::from((p - POT_DEAD) * 1024 / (1023 - POT_DEAD));
    ((x * x * x * u64::from(GAIN_FULL)) >> 30) as u32
}

/// The gain a half buffer ends on, from the last one's toward the pot's: half the way each half (14.5 ms: settled in
/// about 0.1 s, so the pot's own noise and steps are smoothed out), and there once within 1/256 of full scale (or at
/// silence). pump() ramps from one to the next across the half, sample by sample: no steps to hear.
pub fn next_gain(now: u32, target: u32) -> u32 {
    let d = target.abs_diff(now);
    if d <= GAIN_FULL >> 8 || target == 0 && d <= GAIN_FULL >> 6 {
        target
    } else if target > now {
        now + d / 2
    } else {
        now - d / 2
    }
}

