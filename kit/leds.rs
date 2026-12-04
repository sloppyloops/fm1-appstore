// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Leo Kuroshita (@kurogedelic), Hügelton Instruments
//! The FM-1's button and key LEDs, driven from the key matrix's own scan (kit/keys.rs), polled: no interrupt, no
//! timer. Adapted from felucca-bsp's FM-1 input HAL (boards/fm1/fm1_input.h, MPL-2.0): the LED lines PA9, PA10, PH6
//! and PH9 light the LED of rows PA5, PA6, PA7 and PA8 in the column the 74HC595s select (high = lit); they are dark
//! while a column is shifted in and while the rows are read; an LED is lit while its column is selected, and a dim
//! one only briefly (felucca-bsp's glow). The LEDs' ids are the matrix's (kit::keys FM_MAP: 0..13 the buttons, 14..40
//! the piano keys). On the SMK-37 nothing here does anything.
//!
//! What's new here, for a polled app that draws for tens of milliseconds at a time: between scans the LEDs are not
//! dark. The scan ends by latching every column of one LED line's lit LEDs at once with that line high (the hold), so
//! those stay steadily lit through a drawing, a download or a flash erase. A set of columns on one line can't light an
//! LED it wasn't asked for; two lines at once could (the product of their columns), so only one line is held. Lit
//! LEDs on the other lines get a pulse of [`LIT_US`] per scan instead (felucca-bsp's lit tick), and glowing ones are
//! lit during their column's settle time ([`GLOW_US`], at no cost). The line held: PLAY's and REC's when either is
//! lit, else the line with the most lit LEDs.
//!
//! Levels: lit, glow, off; breathe and blink (lit and off, [`BLINK_MS`] each). A breathing LED is never held: every
//! scan lights it for its share of the time since the last scan ([`breath_ppm`], a smooth curve through a perceptual
//! cube, from the app's microsecond clock: [`clock`]), timed on that clock to a fraction of a microsecond, so it is as
//! smooth while the app is busy as when it waits (a drawing that stops the scans only darkens it for that moment). The app says what it wants with [`show`] (no hardware:
//! the scan picks it up), waits with [`refresh`] in its long waits (about once a millisecond) so the levels stay even,
//! and calls [`off`] before it hands the unit over.
use crate::Global;
use crate::hw::{bit, gpio};
use crate::keys;
use crate::platform::{gpio_level, hal_delay_us};

/// A lit LED not on the held line: lit this long once a scan (felucca-bsp's lit LED: ~95 us of a 1.1 ms frame).
pub const LIT_US: u32 = 80;
/// A glowing LED: lit this long of its column's settle time, once a scan (kit::keys SETTLE_US is 10).
pub const GLOW_US: u32 = 8;
/// A breath: from its lowest up to its peak and back.
pub const BREATH_MS: u32 = 2400;
/// The breath's peak, as a share of the time (millionths): a breathing LED is lit this long of each scan's interval
/// at the top (a held LED: about 60 %); its CPU time too.
pub const BREATH_PEAK_PPM: u32 = 220_000;
/// The breath's lowest, perceptually (/65536 of the peak's lightness; the time share is its cube: ~1.6 % of the peak).
const BREATH_FLOOR: u64 = 16384;
/// The longest interval one scan's breath pulse makes up for (after a stall it isn't caught up).
const BREATH_GAP_US: u32 = 2000;
/// A blink: lit this long, then dark this long.
pub const BLINK_MS: u32 = 350;

/// What to light. Buttons as kit::keys' bits (PLAY, REC, OCT_DOWN or PREV, OCT_UP or NEXT, FX..SEQ); piano keys as
/// bit k for key k (0 = F3). An LED in more than one set: lit, then blink, then breathe, then glow.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Lights {
    pub lit: u32,
    pub glow: u32,
    pub breathe: u32,
    pub blink: u32,
    pub piano_lit: u32,
    pub piano_glow: u32,
}

impl Lights {
    pub const DARK: Lights = Lights { lit: 0, glow: 0, breathe: 0, blink: 0, piano_lit: 0, piano_glow: 0 };

    /// The buttons it lights in any way (keys' bits; PREV and NEXT as OCT- and OCT+).
    pub fn buttons(&self) -> u32 {
        let b = self.lit | self.glow | self.breathe | self.blink;
        b | if b & (keys::PREV | keys::OCT_DOWN) != 0 { keys::PREV | keys::OCT_DOWN } else { 0 }
            | if b & (keys::NEXT | keys::OCT_UP) != 0 { keys::NEXT | keys::OCT_UP } else { 0 }
    }
}

const COLUMNS: usize = 11;
/// LED ids: 0..13 the buttons, 14..40 the piano keys.
pub const IDS: usize = 41;

/// LED id -> its column << 2 | its row (0..3: PA5..PA8), from the matrix.
const fn places() -> [u8; IDS] {
    let mut out = [0xffu8; IDS];
    let mut r = 0;
    while r < 4 {
        let mut c = 0;
        while c < COLUMNS {
            let id = keys::FM_MAP[r][c];
            if (id as usize) < IDS {
                out[id as usize] = (c << 2 | r) as u8;
            }
            c += 1;
        }
        r += 1;
    }
    out
}
const PLACE: [u8; IDS] = places();

/// LED `id`'s column and row (0..3: PA5..PA8), if the matrix has it.
pub fn place(id: usize) -> Option<(usize, u8)> {
    let p = *PLACE.get(id)?;
    (p != 0xff).then(|| (usize::from(p >> 2), p & 3))
}

/// The LED id of a keys:: button bit (one bit): 0..13 as the matrix numbers them.
pub fn button_id(b: u32) -> usize {
    match b {
        keys::PREV | keys::OCT_DOWN => 0,
        keys::NEXT | keys::OCT_UP => 1,
        keys::PLAY => 12,
        keys::REC => 13,
        _ => 2 + (b.trailing_zeros() - keys::FX.trailing_zeros()) as usize,
    }
}

/// Level of each id: 0 off, 1 glow, 2 breathe, 3 blink, 4 lit.
fn levels(l: &Lights) -> [u8; IDS] {
    let mut out = [0u8; IDS];
    for (set, level) in [(l.glow, 1u8), (l.breathe, 2), (l.blink, 3), (l.lit, 4)] {
        let mut b = set;
        while b != 0 {
            let one = b & b.wrapping_neg();
            b &= !one;
            let id = button_id(one);
            if id < 14 {
                out[id] = out[id].max(level);
            }
        }
    }
    for k in 0..keys::PIANO as usize {
        let lvl = if l.piano_lit >> k & 1 != 0 { 4 } else if l.piano_glow >> k & 1 != 0 { 1 } else { 0 };
        out[14 + k] = lvl;
    }
    out
}

/// One scan's plan: the line masks each column shows during its settle (glow) and after its read (pulse), and the
/// hold: its columns and its line.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Plan {
    pub glow: [u8; COLUMNS],
    pub pulse: [u8; COLUMNS],
    /// The breathing LEDs, lit for `breath_ticks` of the clock after the pulse.
    pub breath: [u8; COLUMNS],
    pub breath_ticks: u32,
    pub hold_cols: u16,
    pub hold_line: u8,
}

/// The breath at `now_us` (any microsecond clock): the share of time to light a breathing LED, in millionths. A
/// smoothstep up and down over BREATH_MS (its phase to the microsecond, so it moves every scan), from BREATH_FLOOR to
/// full lightness, cubed to a time share (lightness as the eye sees it: no steps at the dim end).
pub fn breath_ppm(now_us: u64) -> u32 {
    let period = u64::from(BREATH_MS) * 1000;
    let half = period / 2;
    let x = now_us % period;
    let t = (if x < half { x } else { period - x }) * 65536 / half;
    let s = t * t / 65536 * (3 * 65536 - 2 * t) / 65536;
    let l = BREATH_FLOOR + (65536 - BREATH_FLOOR) * s / 65536;
    let l3 = l * l / 65536 * l / 65536;
    (u64::from(BREATH_PEAK_PPM) * l3 / 65536) as u32
}

/// One scan's breath pulse: `ppm` of the `elapsed` (clock ticks) since the last, the gap at most BREATH_GAP_US.
pub fn breath_ticks(ppm: u32, elapsed: u32, ticks_per_us: u32) -> u32 {
    let e = elapsed.min(BREATH_GAP_US * ticks_per_us);
    (u64::from(e) * u64::from(ppm) / 1_000_000) as u32
}

/// The plan for `l` at `now_ms`: what each column shows. Pure: tests/sloppy_lights_host.rs.
pub fn plan(l: &Lights, now_ms: u32) -> Plan {
    let mut p = Plan::default();
    let lv = levels(l);
    let blink_on = (now_ms / BLINK_MS) % 2 == 0;
    let mut full = [false; IDS];
    // Lit, blinking or breathing LEDs on each line (whether lit this scan or not): the held line is chosen from
    // these, so it stays the same through a breath or a blink.
    let mut per_line = [0u8; 4];
    for id in 0..IDS {
        if lv[id] < 2 || PLACE[id] == 0xff {
            continue;
        }
        per_line[usize::from(PLACE[id] & 3)] += 1;
        let shown = lv[id] != 3 || blink_on;
        if lv[id] == 2 {
            p.breath[usize::from(PLACE[id] >> 2)] |= 1 << (PLACE[id] & 3);
        } else {
            full[id] = shown;
        }
    }
    for id in 0..IDS {
        if lv[id] == 0 || lv[id] == 2 || lv[id] == 3 && !blink_on || PLACE[id] == 0xff {
            continue;
        }
        p.glow[usize::from(PLACE[id] >> 2)] |= 1 << (PLACE[id] & 3);
    }
    // The held line: PLAY's (and REC's) if either is lit, breathes or blinks, else the line with the most.
    let play_line = PLACE[12] & 3;
    p.hold_line = if lv[12] >= 2 || lv[13] >= 2 {
        play_line
    } else {
        (0..4u8).max_by_key(|&r| (per_line[usize::from(r)], 3 - r)).unwrap_or(0)
    };
    for id in 0..IDS {
        if !full[id] {
            continue;
        }
        let (c, r) = (usize::from(PLACE[id] >> 2), PLACE[id] & 3);
        if r == p.hold_line {
            p.hold_cols |= 1 << c;
        } else {
            p.pulse[c] |= 1 << r;
        }
    }
    if p.hold_cols == 0 {
        p.hold_line = 0;
    }
    p
}

/// The 595s' word selecting these columns (low), as the scan selects one (columns 0 and 1 also clear bits 11, 12).
pub fn word(cols: u16) -> u32 {
    let mut w = 0xffff;
    for c in 0..COLUMNS as u32 {
        if cols >> c & 1 != 0 {
            w ^= 1 << c;
            if c < 2 {
                w ^= 1 << (11 + c);
            }
        }
    }
    w
}

struct State {
    /// show() was called (FM-1): the scan drives the LEDs.
    on: bool,
    /// The lines made plain outputs (normal drive).
    ready: bool,
    want: Lights,
    plan: Plan,
    last_ms: u32,
    /// The app's clock (clock()): ticks and ticks a microsecond; the tick of the last breath pulse.
    clock: Option<(fn() -> u32, u32)>,
    last_tick: Option<u32>,
    /// The breath's time base: microseconds (and ticks over) counted from the clock's ticks, so it never wraps.
    us: u64,
    spare: u32,
}

static STATE: Global<State> = Global::new(State {
    on: false,
    ready: false,
    want: Lights::DARK,
    plan: Plan { glow: [0; COLUMNS], pulse: [0; COLUMNS], breath: [0; COLUMNS], breath_ticks: 0, hold_cols: 0, hold_line: 0 },
    last_ms: 0,
    clock: None,
    last_tick: None,
    us: 0,
    spare: 0,
});

/// The app's free-running clock, for breathing LEDs: a function giving its ticks (u32, wrapping) and how many a
/// microsecond. Without one, a breath pulse is timed in whole microseconds as if scans came every millisecond.
pub fn clock(now: fn() -> u32, ticks_per_us: u32) {
    state().clock = Some((now, ticks_per_us.max(1)));
}

fn state() -> &'static mut State {
    // Safety: one core, polled; nothing here calls back into it.
    unsafe { STATE.get() }
}

/// From now on, these (no hardware here: the next scan or refresh shows them). Nothing on the SMK-37.
pub fn show(l: Lights) {
    let s = state();
    if keys::is_smk() {
        return;
    }
    s.want = l;
    s.on = true;
}

/// What show() was last given.
pub fn shown() -> Lights {
    state().want
}

/// The LED lines: bit r lights row r's LEDs (0..3: PA5..PA8 -> PA9, PA10, PH6, PH9).
pub(crate) fn lines(mask: u8) {
    gpio_level(0, 9, mask & 1 != 0);
    gpio_level(0, 10, mask & 2 != 0);
    gpio_level(7, 6, mask & 4 != 0);
    gpio_level(7, 9, mask & 8 != 0);
}

/// For the scan (kit::keys): whether the LEDs are driven, and this scan's plan, made at `now_ms`.
pub(crate) fn begin(now_ms: u32) -> Option<Plan> {
    let s = state();
    if !s.on {
        return None;
    }
    if !s.ready {
        // Plain outputs, low, at normal drive (felucca-bsp drives them hard for its 1/11 duty; these may stay lit).
        for (port, pin) in [(0u32, 9u32), (0, 10), (7, 6), (7, 9)] {
            gpio(port, 0x18).clear(bit(pin));
            gpio(port, 0x1c).clear(bit(pin));
            crate::platform::gpio_output(port, pin, false);
        }
        s.ready = true;
    }
    lines(0);
    s.plan = plan(&s.want, now_ms);
    s.last_ms = now_ms;
    if s.plan.breath != [0; COLUMNS] {
        let (tick, per_us) = match s.clock {
            Some((f, per_us)) => (f(), per_us),
            None => (0, 1),
        };
        let elapsed = match (s.clock, s.last_tick) {
            (Some(_), Some(t)) => tick.wrapping_sub(t),
            _ => 1000 * per_us,
        };
        s.last_tick = Some(tick);
        // The time base: every tick counted (a stall included), so the breath's phase goes on smoothly.
        let all = u64::from(s.spare) + u64::from(elapsed);
        s.us += all / u64::from(per_us);
        s.spare = (all % u64::from(per_us)) as u32;
        let us = if s.clock.is_some() { s.us } else { u64::from(now_ms) * 1000 };
        s.plan.breath_ticks = breath_ticks(breath_ppm(us), elapsed, per_us);
    } else {
        s.last_tick = None;
    }
    Some(s.plan)
}

/// For the scan: the held columns latched with their line lit (or all dark).
pub(crate) fn end(p: &Plan) {
    keys::shift(word(p.hold_cols));
    lines(if p.hold_cols != 0 { 1 << p.hold_line } else { 0 });
}

/// Column c's pulse, after its rows were read (column c still selected), then its breathing LEDs' share.
#[inline(always)]
pub(crate) fn pulse(p: &Plan, c: usize) {
    if p.pulse[c] != 0 {
        lines(p.pulse[c]);
        hal_delay_us(LIT_US);
        lines(0);
    }
    if p.breath[c] != 0 && p.breath_ticks != 0 {
        lines(p.breath[c]);
        match state().clock {
            Some((now, _)) => {
                let t0 = now();
                while now().wrapping_sub(t0) < p.breath_ticks {}
            }
            None => {
                hal_delay_us(p.breath_ticks);
            }
        }
        lines(0);
    }
}

/// In a long wait, about once a millisecond: the LEDs as a scan shows them (without reading the keys). At most once
/// in a millisecond of `now_ms` (any millisecond clock: kit::keys::poll's), so the glow and the pulses stay even.
pub fn refresh(now_ms: u32) {
    let s = state();
    if !s.on || s.last_ms == now_ms {
        return;
    }
    let Some(p) = begin(now_ms) else { return };
    for c in 0..COLUMNS {
        if p.glow[c] | p.pulse[c] | p.breath[c] == 0 {
            continue;
        }
        keys::shift(word(1 << c));
        lines(p.glow[c]);
        hal_delay_us(GLOW_US);
        lines(0);
        pulse(&p, c);
    }
    end(&p);
}

/// All dark, and the scan leaves them dark (before handing the unit to a firmware or the bootloader).
pub fn off() {
    let s = state();
    if !s.on {
        return;
    }
    s.want = Lights::DARK;
    s.on = false;
    lines(0);
    keys::shift(0xffff);
}
