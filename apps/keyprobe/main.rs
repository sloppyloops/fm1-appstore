// SPDX-License-Identifier: MIT
//! A probe of the FM-1's encoders on the hardware: for 30 s it samples the key matrix every millisecond
//! (kit::keys::poll), shows each encoder's contacts, its rest state, and the detents counted by kit/encoders.rs (felucca-
//! bsp's decoder) and by the first model (kit::keys::Quadrature, sampled at 1 kHz and at 100 Hz as the picker's loop
//! did); and logs, at the end, each encoder's numbers and its first 40 contact changes (state:ms since the last).
//!
//! Run it from run-ram and turn each knob in turn, slowly then fast, both ways; then read the log (kit/logread).
#![no_std]
#[path = "../wifi/bsp/fm1_time.rs"]
mod fm1_time;

use kit::board::{board_init, board_restore};
use kit::display::line;
use kit::keys::{self, ENCODERS, Keys, Quadrature};
use kit::{app, log};

const WHITE: u16 = 0xffff;
const GREEN: u16 = 0x07e0;
const YELLOW: u16 = 0xffe0;
const RUN_MS: u32 = 30_000;
const TRACE: usize = 40;
const NAMES: [&[u8]; ENCODERS] = [b"SELECT", b"ALGO", b"ENC2", b"ENC3", b"ENC4", b"ENC5", b"PRESET"];

kit::app!(main);

fn ms() -> u32 {
    fm1_time::ticks() / (fm1_time::TICKS_PER_US * 1000)
}

fn num(out: &mut [u8], at: &mut usize, v: i32) {
    if v < 0 {
        out[*at] = b'-';
        *at += 1;
    }
    let mut d = [0u8; 10];
    let (mut n, mut k) = (v.unsigned_abs(), 0);
    loop {
        d[k] = b'0' + (n % 10) as u8;
        k += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    while k > 0 && *at < out.len() {
        k -= 1;
        out[*at] = d[k];
        *at += 1;
    }
}

fn put(out: &mut [u8], at: &mut usize, s: &[u8]) {
    for &c in s {
        if *at < out.len() {
            out[*at] = c;
            *at += 1;
        }
    }
}

fn main(_lsb_mhz: u32) -> i32 {
    if app::board() != 1 {
        log!("keyprobe: the FM-1 only");
        return 1;
    }
    fm1_time::init();
    board_init(false);
    keys::init(false);
    keys::encoders(true);
    let screen = kit::display::init(1);
    if screen {
        for row in 0..15 {
            line(row, WHITE, b"");
        }
        line(0, GREEN, b"KEY PROBE: TURN EACH KNOB");
    }
    let mut k = Keys::default();
    let mut q1 = [Quadrature::default(); ENCODERS];
    let mut q100 = [Quadrature::default(); ENCODERS];
    let (mut steps, mut old1, mut old100) = ([0i32; ENCODERS], [0i32; ENCODERS], [0i32; ENCODERS]);
    let mut last = [0xFFu8; ENCODERS];
    let mut last_at = [0u32; ENCODERS];
    let mut trace = [[(0u8, 0u16); TRACE]; ENCODERS];
    let mut traced = [0usize; ENCODERS];
    let (mut samples, mut slow) = (0u32, 0u32);
    let t0 = ms();
    let (first, _) = keys::encoder_probe();
    log!("keyprobe: contacts at the start (bit0 A, bit1 B): ", first[0], " ", first[1], " ", first[2], " ", first[3], " ", first[4],
        " ", first[5], " ", first[6]);
    let mut shown = 0;
    loop {
        let now = ms();
        if now.wrapping_sub(t0) >= RUN_MS {
            break;
        }
        let (enc, _) = keys::encoder_probe();
        samples += 1;
        let take_slow = now.wrapping_sub(t0) / 10 != slow;
        if take_slow {
            slow = now.wrapping_sub(t0) / 10;
        }
        for e in 0..ENCODERS {
            let (a, b) = (enc[e] & 1 != 0, enc[e] & 2 != 0);
            old1[e] += i32::from(q1[e].step(a, b));
            if take_slow {
                old100[e] += i32::from(q100[e].step(a, b));
            }
            if enc[e] != last[e] {
                if last[e] != 0xFF && traced[e] < TRACE {
                    trace[e][traced[e]] = (enc[e], now.wrapping_sub(last_at[e]).min(65535) as u16);
                    traced[e] += 1;
                }
                last[e] = enc[e];
                last_at[e] = now;
            }
        }
        // The decoder (kit/encoders.rs), through scan as an app has it.
        keys::scan_at(&mut k, now);
        for e in 0..ENCODERS {
            steps[e] += i32::from(k.turned[e]);
        }
        if screen && now.wrapping_sub(shown) >= 200 {
            shown = now;
            let (_, dec) = keys::encoder_probe();
            for e in 0..ENCODERS {
                let mut l = [b' '; 30];
                let mut at = 0;
                put(&mut l, &mut at, NAMES[e]);
                put(&mut l, &mut at, b" AB");
                num(&mut l, &mut at, i32::from(enc[e]));
                put(&mut l, &mut at, b" R");
                num(&mut l, &mut at, dec[e].rest().map_or(-1, i32::from));
                put(&mut l, &mut at, b" N");
                num(&mut l, &mut at, steps[e]);
                put(&mut l, &mut at, b" O");
                num(&mut l, &mut at, old1[e]);
                put(&mut l, &mut at, b"/");
                num(&mut l, &mut at, old100[e]);
                line(2 + e as u32, if steps[e] != 0 { GREEN } else { WHITE }, &l[..at]);
            }
            let mut l = [b' '; 30];
            let mut at = 0;
            put(&mut l, &mut at, b"SECONDS LEFT ");
            num(&mut l, &mut at, ((RUN_MS - now.wrapping_sub(t0).min(RUN_MS)) / 1000) as i32);
            line(11, YELLOW, &l[..at]);
            line(12, WHITE, b"N: NEW DECODER  O: OLD 1KHZ/100HZ");
        }
        fm1_time::delay_us(700);
    }
    let (_, dec) = keys::encoder_probe();
    log!("keyprobe: ", samples, " samples in ", RUN_MS, " ms");
    for e in 0..ENCODERS {
        log!(NAMES[e], ": rest ", dec[e].rest().map_or(9, u32::from), ", detents ", steps[e], " (old model 1 kHz ", old1[e], ", 100 Hz ",
            old100[e], "), transitions ", dec[e].moves, ", jumps ", dec[e].jumps);
        let mut l = [0u8; TRACE * 7];
        let mut at = 0;
        for &(s, dt) in &trace[e][..traced[e]] {
            num(&mut l, &mut at, i32::from(s));
            put(&mut l, &mut at, b":");
            num(&mut l, &mut at, i32::from(dt));
            put(&mut l, &mut at, b" ");
        }
        if at != 0 {
            log!("  ", &l[..at]);
        }
    }
    if screen {
        line(11, GREEN, b"DONE: THE LOG HAS IT");
    }
    board_restore();
    0
}
