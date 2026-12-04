// SPDX-License-Identifier: MIT
//! The picker's button lights (apps/sloppy/lights.rs) and the kit's LED plan (kit/leds.rs), and the preview's volume
//! from the MASTER pot (apps/sloppy/volume.rs), on this computer:
//!   - every screen lights every key it needs (the keys its own words name) and nothing that does nothing there
//!     (what picker.rs does with each key, written out below);
//!   - every scan's plan lights exactly what was asked: nothing else in the held columns (no ghost from two lines),
//!     every lit LED held or pulsed, every LED shown at least glowing; the held line is PLAY's where PLAY or REC is lit;
//!   - a breath follows a smooth curve with no visible steps, its light as the curve says with irregular scans and
//!     stalls; a blink is lit and dark in turn, the progress key moves one way;
//!   - the pot's curve: silent at the bottom, full scale at the top, never down as it goes up; the smoothing settles,
//!     never overshoots, and moves at most half the way a half buffer.
#[allow(dead_code)]
#[path = "../apps/sloppy/lights.rs"]
mod lights;
#[allow(dead_code)]
#[path = "../apps/sloppy/volume.rs"]
mod volume;

use kit::keys::{EDIT, GLO, HOME, NEXT, OCT_DOWN, OCT_UP, PIANO, PLAY, PREV, REC, SEQ};
use kit::leds::{self, IDS, Lights};
use lights::Screen;

static mut FAILS: u32 = 0;

macro_rules! check {
    ($c:expr, $($what:tt)*) => {
        if !$c {
            println!("FAIL: {}", format!($($what)*));
            unsafe { FAILS += 1 };
        }
    };
}

const MOVES: u32 = OCT_DOWN | OCT_UP | PREV | NEXT;

/// What picker.rs does with each screen's keys: (buttons that act, piano keys act, buttons the screen's words need).
fn keys_of(s: Screen) -> (u32, bool, u32) {
    let any = u32::MAX;
    match s {
        Screen::Busy | Screen::Progress { .. } | Screen::Sweep { .. } => (0, false, 0),
        // any_key: any button, piano key or turn; "Press any key": one lit is enough.
        Screen::AnyKey => (any, true, PLAY),
        Screen::Back => (any, true, REC),
        Screen::Failed => (any, true, REC),
        // ask(): PLAY or REC; ask3(): also SELECT / -/+ (moves).
        Screen::Retry { other: false } => (PLAY | REC, false, PLAY | REC),
        Screen::Retry { other: true } => (PLAY | REC | MOVES, false, PLAY | REC),
        // The carousel: OCT-/OCT+ (PREV/NEXT) a page round, HOME the first, SEQ search, GLO about; the keys line names
        // SELECT, PRESET and PLAY (no button lights for the encoders), REC leaves.
        Screen::Home => (PLAY | EDIT | REC | MOVES | HOME | SEQ | GLO, true, PLAY | REC),
        Screen::Search => (PLAY | EDIT | REC | MOVES | HOME | GLO, true, PLAY | REC),
        Screen::Networks => (PLAY | REC | MOVES, false, PLAY | REC),
        // The password: -/+ held choose the layer (textentry::layer).
        Screen::Password => (PLAY | REC | MOVES, true, PLAY | REC),
        Screen::Detail => (PLAY | REC | MOVES | HOME | SEQ | GLO, true, PLAY | REC),
        Screen::Holding => (PLAY, false, PLAY),
        Screen::Confirm => (PLAY | REC, false, PLAY | REC),
    }
}

fn screens() -> Vec<Screen> {
    let mut v = vec![
        Screen::Busy,
        Screen::AnyKey,
        Screen::Back,
        Screen::Failed,
        Screen::Retry { other: false },
        Screen::Retry { other: true },
        Screen::Home,
        Screen::Search,
        Screen::Networks,
        Screen::Password,
        Screen::Detail,
        Screen::Holding,
        Screen::Confirm,
    ];
    for done in [0, 1, 50, 99, 100, 150] {
        v.push(Screen::Progress { done, total: 100 });
    }
    v.push(Screen::Progress { done: 0, total: 0 });
    for step in 0..=PIANO {
        v.push(Screen::Sweep { step });
    }
    v
}

/// The LED ids a Lights shows at all (any level).
fn ids(l: &Lights) -> Vec<usize> {
    let mut out = vec![];
    let b = l.lit | l.glow | l.breathe | l.blink;
    for bit in 0..32 {
        if b >> bit & 1 != 0 {
            out.push(leds::button_id(1 << bit));
        }
    }
    for k in 0..PIANO as usize {
        if (l.piano_lit | l.piano_glow) >> k & 1 != 0 {
            out.push(14 + k);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn check_plan(name: &str, l: &Lights) {
    let wanted = ids(l);
    let full = |id: usize| -> bool {
        let lit_b = (0..32).any(|b| l.lit >> b & 1 != 0 && leds::button_id(1 << b) == id);
        lit_b || id >= 14 && l.piano_lit >> (id - 14) & 1 != 0
    };
    for t in (0..5000).step_by(7) {
        let p = leds::plan(l, t);
        // Nothing lit that wasn't asked: every (column, row) a plan lights is an asked LED's.
        for c in 0..11 {
            for r in 0..4u8 {
                let shown = p.glow[c] >> r & 1 != 0 || p.pulse[c] >> r & 1 != 0 || p.breath[c] >> r & 1 != 0 || (p.hold_cols >> c & 1 != 0 && p.hold_line == r);
                if !shown {
                    continue;
                }
                let id = (0..IDS).find(|&i| leds::place(i) == Some((c, r)));
                check!(id.is_some_and(|i| wanted.contains(&i)), "{name} @{t}: column {c} row {r} lit, not asked (LED {id:?})");
            }
        }
        // Every steadily lit LED: held, or pulsed (and glowing); the held line is PLAY's when PLAY or REC is lit.
        for &id in &wanted {
            let (c, r) = leds::place(id).unwrap();
            let held = p.hold_cols >> c & 1 != 0 && p.hold_line == r;
            if full(id) {
                check!(held || p.pulse[c] >> r & 1 != 0, "{name} @{t}: LED {id} lit but neither held nor pulsed");
            }
            // (A blinking LED is dark half the time: checked below.)
            let is_blink = (0..32).any(|b| l.blink >> b & 1 != 0 && leds::button_id(1 << b) == id) && !full(id);
            let breathes = (0..32).any(|b| l.breathe >> b & 1 != 0 && leds::button_id(1 << b) == id) && !full(id);
            if breathes {
                check!(p.breath[c] >> r & 1 != 0 && !held, "{name} @{t}: LED {id} breathes but isn't pulsed by its curve");
            } else if !is_blink {
                check!(p.glow[c] >> r & 1 != 0, "{name} @{t}: LED {id} asked but not even glowing");
            }
        }
        if l.lit & (PLAY | REC) != 0 {
            check!(p.hold_line == leds::place(12).unwrap().1, "{name}: the held line isn't PLAY's");
        }
    }
}

fn main() {
    let rows = ["PA5", "PA6", "PA7", "PA8"];
    println!("screen -> lights (lit / breathe / blink / piano):");
    for s in screens() {
        let l = lights::of(s);
        let (acts, piano_acts, needed) = keys_of(s);
        let shown = l.buttons();
        check!(shown & needed == needed, "{s:?}: needs {needed:#x}, lit {shown:#x}");
        check!(shown & !acts == 0, "{s:?}: lights {:#x}, which does nothing there", shown & !acts);
        check!(l.piano_glow == 0 || piano_acts, "{s:?}: piano keys glow but do nothing");
        if !matches!(s, Screen::Progress { .. } | Screen::Sweep { .. }) {
            check!(l.piano_lit == 0, "{s:?}: a piano key lit");
        }
        check_plan(&format!("{s:?}"), &l);
        if !matches!(s, Screen::Progress { done: 1 | 50 | 99 | 150, .. } | Screen::Sweep { step: 1..=26 }) {
            println!("  {s:?}: lit {:#06x} breathe {:#06x} blink {:#06x} piano lit {:#x} glow {:#x}", l.lit, l.breathe, l.blink, l.piano_lit, l.piano_glow);
        }
    }
    // The home screen's plan: PLAY, REC, GLO, EDIT held on PA6's line; HOME, SEQ, OCT-, OCT+ pulsed.
    let p = leds::plan(&lights::of(Screen::Home), 0);
    let held: Vec<usize> = (0..14).filter(|&i| leds::place(i).is_some_and(|(c, r)| p.hold_cols >> c & 1 != 0 && r == p.hold_line)).collect();
    println!("home: held line {} ({}), held {:?}, pulsed columns {:?}", p.hold_line, rows[usize::from(p.hold_line)], held,
        (0..11).filter(|&c| p.pulse[c] != 0).collect::<Vec<_>>());
    check!(held == vec![6, 7, 12, 13], "home: held {held:?}, not EDIT, GLO, PLAY, REC");

    // A breath (PLAY on a firmware's page): pulsed every scan for its curve's share of the time since the last, the
    // curve from the microsecond clock. The curve: up for half a breath, down for the other, never dark, and from one
    // millisecond to the next a change too small to see (under 1 % of its value, or of its lowest at the dim end).
    let p = leds::plan(&lights::of(Screen::Detail), 0);
    let (pc, pr) = leds::place(12).unwrap();
    check!(p.breath[pc] >> pr & 1 != 0 && !(p.hold_cols >> pc & 1 != 0 && p.hold_line == pr), "breath: PLAY not breathing");
    check!(p.hold_line == pr && p.hold_cols >> leds::place(13).unwrap().0 & 1 != 0, "breath: REC not held beside it");
    let period = u64::from(leds::BREATH_MS) * 1000;
    let lowest = leds::breath_ppm(0);
    let (mut worst, mut last) = (0f64, leds::breath_ppm(0));
    for ms in 1..=(2 * period / 1000) {
        let v = leds::breath_ppm(ms * 1000);
        let rising = ms * 1000 % period <= period / 2;
        check!(if rising { v >= last } else { v <= last }, "breath: not monotonic at {ms} ms ({last} -> {v})");
        worst = worst.max(f64::from(v.abs_diff(last)) / f64::from(last.max(v)));
        last = v;
    }
    let peak = leds::breath_ppm(period / 2);
    println!("breath: {lowest}..{peak} ppm of the time ({:.2} %..{:.1} %), biggest change in a millisecond {:.2} % of the value",
        f64::from(lowest) / 1e4, f64::from(peak) / 1e4, worst * 100.0);
    check!(lowest > 0 && peak == leds::BREATH_PEAK_PPM && worst < 0.01, "breath: {lowest}..{peak}, steps {worst}");
    // Scans as the picker makes them: every 0.8..1.3 ms, with stalls (a drawing, a flash erase) of 20..70 ms. The light
    // in each 50 ms with no stall in it is the curve's within 4 % (the eye sees the average); a stall only darkens.
    let per_us = 24u32;
    let mut r = 0x1234_5678u64;
    let mut rnd = |n: u64| {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r % n
    };
    let (mut t, mut last_tick) = (0u64, 0u64);
    let mut windows = vec![(0u64, 0f64, false); (3 * period / 50_000) as usize];
    let mut stalls = 0;
    while t < 3 * period {
        let gap = if rnd(400) == 0 { stalls += 1; 50_000 + rnd(50_000) } else { 800 + rnd(500) };
        t += gap;
        let tick = (t * u64::from(per_us)) as u32;
        let on = leds::breath_ticks(leds::breath_ppm(t), tick.wrapping_sub(last_tick as u32), per_us);
        last_tick = u64::from(tick);
        if let Some(w) = windows.get_mut((t / 50_000) as usize) {
            w.0 += u64::from(on);
            w.2 |= gap > 5000;
        }
        // (The windows a stall spans, and the one after: their light is short by the stall.)
        if gap > 5000 {
            for k in ((t - gap) / 50_000)..=(t / 50_000 + 1) {
                if let Some(w) = windows.get_mut(k as usize) {
                    w.2 = true;
                }
            }
        }
    }
    let mut checked = 0;
    let mut off = 0f64;
    let reached = (t / 50_000) as usize;
    for (k, w) in windows.iter().enumerate().take(reached).skip(1) {
        if w.2 {
            continue;
        }
        let mid = k as u64 * 50_000 + 10_000;
        let want: f64 = (0..50).map(|j| f64::from(leds::breath_ppm(k as u64 * 50_000 + j * 1000 + 500))).sum::<f64>() / 50.0;
        let got = w.0 as f64 / f64::from(per_us) / 50_000.0 * 1e6;
        let e = (got - want).abs() / want;
        off = off.max(e);
        checked += 1;
        let _ = mid;
    }
    println!("breath with stalls: {stalls} stalls, {checked} quiet 50 ms windows, light within {:.1} % of the curve", off * 100.0);
    check!(checked > 50 && off < 0.04, "breath: the light strays {:.1} % from the curve", off * 100.0);

    // A blink: REC held then dark, BLINK_MS each.
    let l = lights::of(Screen::Failed);
    let (c, r) = leds::place(13).unwrap();
    let on = |t: u32| {
        let p = leds::plan(&l, t);
        p.hold_cols >> c & 1 != 0 && p.hold_line == r
    };
    check!(on(0) && !on(leds::BLINK_MS) && on(2 * leds::BLINK_MS), "blink: REC not lit, dark, lit");
    let p = leds::plan(&l, leds::BLINK_MS);
    check!(p.glow == [0; 11] && p.pulse == [0; 11] && p.hold_cols == 0, "blink: something lit in the dark half");

    // Progress: one key, moving one way, F3 to G5.
    let mut last = 0;
    for done in 0..=200 {
        let l = lights::of(Screen::Progress { done, total: 200 });
        check!(l.piano_lit.count_ones() == 1, "progress {done}: {} keys", l.piano_lit.count_ones());
        let k = l.piano_lit.trailing_zeros();
        check!(k >= last, "progress {done}: back from {last} to {k}");
        last = k;
    }
    check!(last == PIANO - 1, "progress: ends at {last}");
    check!(lights::of(Screen::Sweep { step: PIANO }) == Lights::DARK, "sweep: not dark at its end");

    // The 595s' word for one column is the scan's.
    for c in 0..11u32 {
        let scan = 0xffff ^ 1 << c ^ if c < 2 { 1 << (11 + c) } else { 0 };
        check!(leds::word(1 << c) == scan, "word {c}");
    }
    check!(leds::word(0) == 0xffff, "word: none");

    // The pot.
    let full = volume::GAIN_FULL;
    check!(volume::gain_of(0) == 0 && volume::gain_of(volume::POT_DEAD as u16) == 0, "pot at the bottom: not silent");
    check!(volume::gain_of(1023) == full, "pot at the top: {} not {full}", volume::gain_of(1023));
    let mut last = 0;
    for p in 0..=1023u16 {
        let g = volume::gain_of(p);
        check!(g >= last && g <= full, "pot {p}: {g} after {last}");
        last = g;
    }
    let db = |g: u32| 20.0 * (f64::from(g) / f64::from(full)).log10();
    println!("pot -> gain: 25 % {:.1} dB, 50 % {:.1} dB, 75 % {:.1} dB, 100 % {:.1} dB", db(volume::gain_of(256)),
        db(volume::gain_of(512)), db(volume::gain_of(767)), db(volume::gain_of(1023)));
    // Smoothing: from silence to full and back, and a noisy pot around the middle.
    for (from, to) in [(0, full), (full, 0), (full / 3, full / 3 + 40), (1000, 990)] {
        let mut g = from;
        let mut halves = 0;
        while g != to && halves < 100 {
            let next = volume::next_gain(g, to);
            check!(next.abs_diff(to) <= g.abs_diff(to), "smoothing {from}->{to}: overshot at {g} -> {next}");
            // (Half the way, or the last 1/256 of full scale at once, 1/64 down to silence.)
            check!(next.abs_diff(g) <= g.abs_diff(to) / 2 + full / 256 || to == 0 && g <= full / 64, "smoothing {from}->{to}: a step of {}", next.abs_diff(g));
            g = next;
            halves += 1;
        }
        check!(g == to && halves <= 12, "smoothing {from}->{to}: {halves} halves");
    }
    let mut g = volume::gain_of(512);
    let mut seen = (u32::MAX, 0);
    for k in 0..400 {
        let pot = 512 + [0i32, 2, -1, 3, -2, 1][k % 6];
        g = volume::next_gain(g, volume::gain_of(pot as u16));
        if k > 50 {
            seen = (seen.0.min(g), seen.1.max(g));
        }
    }
    println!("smoothing: pot 510..515 noise -> gain {}..{} ({:.2} dB)", seen.0, seen.1, db(seen.1) - db(seen.0));
    check!(db(seen.1) - db(seen.0) < 0.5, "smoothing: the pot's noise moves the gain {:.2} dB", db(seen.1) - db(seen.0));

    let fails = unsafe { FAILS };
    if fails != 0 {
        println!("sloppy lights FAILED: {fails}");
        std::process::exit(1);
    }
    println!("sloppy lights OK");
}
