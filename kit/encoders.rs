// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Leo Kuroshita (@kurogedelic), Hügelton Instruments
//! The FM-1's encoders decoded as felucca-bsp does it on the hardware (boards/fm1/fm1_input.h `fm1__frame`, MPL-2.0,
//! ported to Rust): the stock quadrature tables (0x4182 one way, 0x2814 the other, idx = previous state << 2 | now,
//! state = A << 1 | B, + clockwise), and detents. A detent is a whole quadrature cycle (4 transitions) and the knob
//! rests in one state: the one first seen (relearned after REST_MS still elsewhere). Steps count on arriving back at
//! it, the net transitions rounded to whole cycles (2 or more count one: a lost transition or two is forgiven); a jump
//! of two states counts on the way it was going (on the detent: the way of a click in the last GO_MS). Bounce and
//! back-and-forth cancel out. Every sample's state counts, so it wants sampling often: felucca-bsp does ~910 a second
//! from a timer interrupt; kit::keys::poll() is for calling as often as the app can (about 1 kHz).
//!
//! (kit/keys.rs's first model of these, `Quadrature`, came from the emulator: it took state 0 as the detent and only
//! the sign of what a scan saw, and on the hardware it saw nothing.)

/// Still this long off the detent state: that is the detent (felucca-bsp FM1_REST_FRAMES, ~1 s).
pub const REST_MS: u32 = 990;
/// A two-state jump from the detent goes on the way of a click this recent (FM1_ENC_GO, ~22 ms).
pub const GO_MS: u32 = 22;

#[derive(Clone, Copy)]
pub struct Decoder {
    prev: u8,
    last: u8,
    rest: u8,
    still_since: u32,
    relearned: bool,
    sub: i8,
    steps: i16,
    dir: i8,
    dir_at: u32,
    /// Transitions taken, and two-state jumps (for the probe and the log).
    pub moves: u32,
    pub jumps: u32,
}

impl Decoder {
    pub const NEW: Decoder =
        Decoder { prev: 0xFF, last: 0xFF, rest: 0, still_since: 0, relearned: false, sub: 0, steps: 0, dir: 0, dir_at: 0, moves: 0, jumps: 0 };

    /// The state the knob rests in, once seen.
    pub fn rest(&self) -> Option<u8> {
        (self.prev != 0xFF).then_some(self.rest)
    }

    /// One sample: contacts A and B closed or not, at `now_ms`.
    pub fn sample(&mut self, a: bool, b: bool, now_ms: u32) {
        let cur = u8::from(a) << 1 | u8::from(b);
        if cur != self.last {
            self.last = cur;
            self.still_since = now_ms;
            self.relearned = false;
        }
        if self.prev == 0xFF {
            self.prev = cur;
            self.rest = cur;
        }
        if !self.relearned && now_ms.wrapping_sub(self.still_since) >= REST_MS {
            self.relearned = true;
            if cur != self.rest {
                // Parked a long time off the detent state (held at power-on): that is the detent.
                self.rest = cur;
                self.sub = 0;
            }
        }
        if cur == self.prev {
            return;
        }
        let idx = u32::from(self.prev) << 2 | u32::from(cur);
        if (0x4182u32 >> idx) & 1 != 0 {
            self.sub = self.sub.saturating_add(1);
            self.moves += 1;
        } else if (0x2814u32 >> idx) & 1 != 0 {
            self.sub = self.sub.saturating_sub(1);
            self.moves += 1;
        } else {
            // Two states in one sample: a fast turn, the way it was going.
            let d = if self.sub > 0 {
                1
            } else if self.sub < 0 {
                -1
            } else if now_ms.wrapping_sub(self.dir_at) <= GO_MS {
                self.dir
            } else {
                0
            };
            self.jumps += 1;
            self.sub = self.sub.saturating_add(2 * d);
        }
        self.prev = cur;
        if !(-100..=100).contains(&self.sub) {
            self.sub = 0;
        }
        if cur == self.rest {
            let n = i16::from(self.sub).abs();
            let n = if n >= 2 { (n + 2) / 4 } else { 0 };
            if n != 0 {
                self.steps = self.steps.saturating_add(if self.sub < 0 { -n } else { n });
                self.dir = if self.sub < 0 { -1 } else { 1 };
                self.dir_at = now_ms;
            }
            self.sub = 0;
        }
    }

    /// Detents from elsewhere (a test script's), as if turned.
    pub fn add(&mut self, steps: i16) {
        self.steps = self.steps.saturating_add(steps);
    }

    /// Detents counted and not taken yet.
    pub fn pending(&self) -> bool {
        self.steps != 0
    }

    /// The detents since the last take, + clockwise.
    pub fn take(&mut self) -> i16 {
        core::mem::take(&mut self.steps)
    }
}
