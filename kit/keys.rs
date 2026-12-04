// SPDX-License-Identifier: MPL-2.0
//! All the keys, polled: the piano keys and every button, on the FM-1 and the SMK-37. `board::board_keys()` reads
//! only four; this reads the whole matrix. The pins, the words and the tables are felucca-bsp's (boards/fm1/fm1_input.h,
//! Copyright (C) 2026 Leo Kuroshita (@kurogedelic), Hügelton Instruments, and Charles Vestal; boards/smk37/fm1_input.h,
//! Copyright (C) 2026 Kerem Kilic (Ellic Studio)); the shifting is m-bootloader's board's. Both MPL-2.0 here.
//!
//! FM-1: 11 columns x 6 rows behind two 74HC595s (PA4 data, PA3 clock, PA1 latch), the high byte first; a column is
//! one bit low. The rows are PA0, PA5..PA8 and PB7 with pull-ups, low = closed; the keys and buttons are on PA5..PA8.
//! SMK-37: 16 columns x 8 rows behind four 74HC595s on the same pins, the low byte first; column c is bit 24+c
//! (c < 8) or 8+c low, and the low 16 bits are the button LEDs, off when high. The rows are PA2, PA5, PA6, PA7, PA9,
//! PH6, PH8 and PH9. The cells of column p are read with column p-1's word latched, as the stock firmware scans.
//!
//! FM-1 encoders (added by m-apps' sloppy fork, with [`encoders`]): each is two contacts in the same matrix, A and B,
//! on rows PA0, PA5 and PB7 (felucca-bsp's FM1_ENC table, as fm1-native's periph.rs models it, MIT, Copyright (c)
//! 2026 Joakim Eriksson): a quadrature cycle of four states a detent, run backwards clockwise.
use crate::Global;
use crate::hw::sync_cpu;
use crate::platform::{gpio_input, gpio_level, gpio_read, hal_delay_us};

/// The 27 piano keys both boards have, F3 to G5: all of the FM-1's, and the SMK-37's keys 5 to 31 of C3..C6.
pub const PIANO: u32 = 27;

/// Buttons, as bits of [`Keys::buttons`]. PREV and NEXT move through a list: OCT- and OCT+ on the FM-1, which has no
/// others, and < and > on the SMK-37. PLAY is SEQ PLAY and REC is SEQ REC on the SMK-37.
pub const PREV: u32 = 0x1;
pub const NEXT: u32 = 0x2;
pub const PLAY: u32 = 0x4;
pub const REC: u32 = 0x8;
pub const OCT_DOWN: u32 = 0x10;
pub const OCT_UP: u32 = 0x20;
/// FM-1: the panel's other buttons, by their printed labels (felucca-bsp / fm1-base panel.c's default map: matrix
/// button ids 2..11 in this order).
pub const FX: u32 = 0x40;
pub const SEL: u32 = 0x80;
pub const ENV: u32 = 0x100;
pub const LFO: u32 = 0x200;
pub const EDIT: u32 = 0x400;
pub const GLO: u32 = 0x800;
pub const HOME: u32 = 0x1000;
pub const SAVE: u32 = 0x2000;
pub const ARP: u32 = 0x4000;
pub const SEQ: u32 = 0x8000;

/// The FM-1's encoders, as [`Keys::turned`] numbers them (fm1-native's names): SELECT, ALGO, K1..K4, PRESET.
pub const ENC_SELECT: usize = 0;
pub const ENC_ALGO: usize = 1;
pub const ENC_PRESET: usize = 6;
pub const ENCODERS: usize = 7;

#[derive(Clone, Copy, Default)]
pub struct Keys {
    /// FM-1, with encoders(true): detents turned since the last scan, + clockwise, by ENC_*.
    pub turned: [i8; ENCODERS],
    /// Bit k: piano key k held, 0 = F3 .. 26 = G5.
    pub piano: u32,
    /// Went down since the last scan().
    pub piano_pressed: u32,
    /// The buttons held.
    pub buttons: u32,
    pub buttons_pressed: u32,
}

const PA: u32 = 0;
const PH: u32 = 7;
const SETTLE_US: u32 = 10;
const FM_COLUMNS: usize = 11;
const SMK_COLUMNS: usize = 16;
const NONE: u8 = 0xff;

/// FM-1: the id at each column of rows PA5..PA8; 0..13 buttons, 14..40 the piano keys.
pub(crate) const FM_MAP: [[u8; FM_COLUMNS]; 4] = [
    [5, 11, 4, 10, 3, 9, 2, 8, NONE, NONE, NONE],
    [34, 35, 36, 37, 38, 40, 39, 13, 7, 6, 12],
    [23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33],
    [0, 1, 15, 14, 17, 16, 19, 18, 20, 21, 22],
];
const FM_ROWS: [u32; 4] = [5, 6, 7, 8];
/// SMK-37: each key's second contact (it closes once the key is down), column << 4 | row, for keys 5..31, F3..G5.
const SMK_KEYS: [u8; PIANO as usize] = [
    0xf2, 0xe2, 0xc2, 0xa2, 0x82, 0x62, 0x42, 0x22, 0x12, 0x32, 0x33, 0x43, 0x53, 0x63, 0x73, 0x83, 0x93, 0xa3, 0xb3,
    0xc3, 0xd3, 0xe3, 0x23, 0x13, 0x14, 0x24, 0x34,
];
/// SMK-37 buttons: OCTAVE-, OCTAVE+, SEQ PLAY, SEQ REC, <, >.
const SMK_BUTTONS: [(u8, u32); 6] =
    [(0x66, OCT_DOWN), (0x36, OCT_UP), (0x16, PLAY), (0x46, REC), (0x96, PREV), (0x56, NEXT)];
const SMK_ROWS: [(u32, u32); 8] = [(PA, 2), (PA, 5), (PA, 6), (PA, 7), (PA, 9), (PH, 6), (PH, 8), (PH, 9)];

/// FM-1 encoder i: contact A at (column, row), B at (column, row); rows 0 = PA0, 1..4 = PA5..PA8, 5 = PB7.
const FM_ENC: [[u8; 4]; ENCODERS] = [[0, 0, 1, 0], [2, 0, 3, 0], [8, 1, 9, 1], [8, 0, 9, 0], [6, 0, 7, 0], [4, 0, 5, 0], [0, 5, 1, 5]];
const PB: u32 = 1;

/// An encoder's decoding: its last quadrature state (0..3 in Gray order) and the quarter steps since a detent.
#[derive(Clone, Copy, Default)]
pub struct Quadrature {
    state: u8,
    quarters: i8,
}

impl Quadrature {
    /// Contacts A and B closed or not, read now: the detents this completes, + clockwise. A state skipped (two steps at
    /// once) counts for nothing; a detent counts on coming back to rest (both open) at least half a cycle on.
    pub fn step(&mut self, a: bool, b: bool) -> i8 {
        let now = match (a, b) {
            (false, false) => 0,
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
        };
        match (now + 4 - self.state) % 4 {
            1 => self.quarters = self.quarters.saturating_sub(1),
            3 => self.quarters = self.quarters.saturating_add(1),
            _ => {}
        }
        self.state = now;
        if now != 0 {
            return 0;
        }
        let q = self.quarters;
        self.quarters = 0;
        if q >= 2 { 1 } else if q <= -2 { -1 } else { 0 }
    }
}

struct State {
    smk: bool,
    last_piano: u32,
    last_buttons: u32,
    encoders: bool,
    /// The keys' state (two samples the same), and presses not yet taken by scan().
    piano: u32,
    buttons: u32,
    piano_pressed: u32,
    buttons_pressed: u32,
    /// When the oldest input not yet taken came (ms, poll's clock), for the apps' latency logs.
    since: Option<u32>,
    /// scan()'s own clock, for apps that don't give one: 10 ms a scan.
    clock: u32,
    /// Buttons and piano keys held as if closed (force(): a test script's).
    force_buttons: u32,
    force_piano: u32,
    dec: [crate::encoders::Decoder; ENCODERS],
}

static STATE: Global<State> = Global::new(State {
    smk: false,
    last_piano: 0,
    last_buttons: 0,
    encoders: false,
    piano: 0,
    buttons: 0,
    piano_pressed: 0,
    buttons_pressed: 0,
    since: None,
    clock: 0,
    force_buttons: 0,
    force_piano: 0,
    dec: [crate::encoders::Decoder::NEW; ENCODERS],
});

/// FM-1: read the encoders too, from now on (their rows PA0 and PB7 made inputs with pull-ups). Off by default, as
/// apps before it never touched those pins.
pub fn encoders(on: bool) {
    let s = unsafe { STATE.get() };
    if s.smk {
        return;
    }
    s.encoders = on;
    if on {
        gpio_input(PA, 0, true, false);
        gpio_input(PB, 7, true, false);
    }
}

fn smk() -> bool {
    // Safety: read only for a moment.
    unsafe { STATE.get() }.smk
}

/// Whether init() was told the SMK-37 (kit/leds.rs does nothing there).
pub(crate) fn is_smk() -> bool {
    smk()
}

/// A word into the shift registers, latched.
pub(crate) fn shift(word: u32) {
    let smk = smk();
    for b in 0..if smk { 4 } else { 2 } {
        let shift_by = if smk { b * 8 } else { (1 - b) * 8 };
        let byte = (word >> shift_by) as u8;
        for bit in (0..8).rev() {
            gpio_level(PA, 4, byte & 1 << bit != 0);
            gpio_level(PA, 3, true);
            sync_cpu();
            gpio_level(PA, 3, false);
        }
    }
    gpio_level(PA, 1, true);
    sync_cpu();
    gpio_level(PA, 1, false);
}

/// After `board_init()`: the matrix's rows as inputs. `board_restore()` puts them back.
pub fn init(smk: bool) {
    unsafe { STATE.get() }.smk = smk;
    if smk {
        for (port, pin) in SMK_ROWS {
            gpio_input(port, pin, true, false);
        }
    } else {
        for pin in FM_ROWS {
            gpio_input(PA, pin, true, false);
        }
    }
}

/// What the matrix says now: piano keys and buttons closed, and (FM-1, encoders on) each encoder's contacts, bit 0 A
/// and bit 1 B. FM-1 with LEDs shown (kit/leds.rs): each column's glowing LEDs lit for most of its settle time and
/// dark when the rows are read, its lit ones pulsed after the read, and one line's lit LEDs held at the end.
fn read_matrix(now_ms: u32) -> (u32, u32, [u8; ENCODERS]) {
    let (mut piano, mut buttons) = (0, 0);
    let mut enc = [0u8; ENCODERS];
    if !smk() {
        let with_encoders = unsafe { STATE.get() }.encoders;
        let leds = crate::leds::begin(now_ms);
        for p in 0..FM_COLUMNS as u32 {
            shift(0xffff ^ 1 << p ^ if p < 2 { 1 << (11 + p) } else { 0 });
            match &leds {
                Some(l) if l.glow[p as usize] != 0 => {
                    crate::leds::lines(l.glow[p as usize]);
                    hal_delay_us(crate::leds::GLOW_US);
                    crate::leds::lines(0);
                    hal_delay_us(SETTLE_US - crate::leds::GLOW_US);
                }
                _ => {
                    hal_delay_us(SETTLE_US);
                }
            }
            if with_encoders {
                let closed = |row: u8| match row {
                    0 => !gpio_read(PA, 0),
                    1..=4 => !gpio_read(PA, FM_ROWS[usize::from(row) - 1]),
                    _ => !gpio_read(PB, 7),
                };
                for (i, e) in FM_ENC.iter().enumerate() {
                    if u32::from(e[0]) == p && closed(e[1]) {
                        enc[i] |= 1;
                    }
                    if u32::from(e[2]) == p && closed(e[3]) {
                        enc[i] |= 2;
                    }
                }
            }
            for (r, &pin) in FM_ROWS.iter().enumerate() {
                let id = FM_MAP[r][p as usize];
                if id == NONE || gpio_read(PA, pin) {
                    continue;
                }
                match id {
                    14.. => piano |= 1 << (id - 14),
                    0 => buttons |= PREV | OCT_DOWN,
                    1 => buttons |= NEXT | OCT_UP,
                    12 => buttons |= PLAY,
                    13 => buttons |= REC,
                    2..=11 => buttons |= FX << u32::from(id - 2),
                    _ => {}
                }
            }
            if let Some(l) = &leds {
                crate::leds::pulse(l, p as usize);
            }
        }
        match &leds {
            Some(l) => crate::leds::end(l),
            None => shift(0xffff),
        }
        return (piano, buttons, enc);
    }
    let mut cells = [0u8; SMK_COLUMNS];
    for (p, cell) in cells.iter_mut().enumerate() {
        let c = ((p + SMK_COLUMNS - 1) % SMK_COLUMNS) as u32;
        shift((0xffff_0000 ^ if c < 8 { 0x0100_0000 << c } else { 0x0001_0000 << (c - 8) }) | 0xffff);
        hal_delay_us(SETTLE_US);
        for (r, &(port, pin)) in SMK_ROWS.iter().enumerate() {
            if !gpio_read(port, pin) {
                *cell |= 1 << r;
            }
        }
    }
    shift(u32::MAX);
    let closed = |key: u8| cells[usize::from(key >> 4)] >> (key & 15) & 1 != 0;
    for (k, &key) in SMK_KEYS.iter().enumerate() {
        if closed(key) {
            piano |= 1 << k;
        }
    }
    for (key, bit) in SMK_BUTTONS {
        if closed(key) {
            buttons |= bit;
        }
    }
    (piano, buttons, enc)
}

/// One sample of the matrix (about 0.3 ms), kept for the next scan: presses (two samples closed; a release two open)
/// and, FM-1 with encoders on, the encoders' detents (kit/encoders.rs, which wants a sample about every millisecond:
/// call this as often as that from anything that takes long, a download, a drawing). `now_ms`: any millisecond clock.
pub fn poll(now_ms: u32) {
    if !smk() {
        crate::master::step();
    }
    let (piano, buttons, enc) = read_matrix(now_ms);
    let s = unsafe { STATE.get() };
    let (piano, buttons) = (piano | s.force_piano, buttons | s.force_buttons);
    let mut turned = false;
    if s.encoders {
        for (d, &e) in s.dec.iter_mut().zip(enc.iter()) {
            d.sample(e & 1 != 0, e & 2 != 0, now_ms);
            turned |= d.pending();
        }
    }
    // Two samples the same, either way.
    let piano_now = (s.piano & (piano | s.last_piano)) | (piano & s.last_piano);
    let buttons_now = (s.buttons & (buttons | s.last_buttons)) | (buttons & s.last_buttons);
    s.last_piano = piano;
    s.last_buttons = buttons;
    s.piano_pressed |= piano_now & !s.piano;
    s.buttons_pressed |= buttons_now & !s.buttons;
    s.piano = piano_now;
    s.buttons = buttons_now;
    if s.since.is_none() && (turned || s.piano_pressed | s.buttons_pressed != 0) {
        s.since = Some(now_ms);
    }
}

/// Buttons (PLAY, ...) and piano keys held as if their contacts were closed, until the next call (zeros: let go):
/// for a test script, which goes in where the matrix does (the same debounce, the same scan).
pub fn force(buttons: u32, piano: u32) {
    let s = unsafe { STATE.get() };
    s.force_buttons = buttons;
    s.force_piano = piano;
}

/// Detents of encoder e as if turned (a test script's), at `now_ms` (poll's clock).
pub fn turn(e: usize, steps: i16, now_ms: u32) {
    let s = unsafe { STATE.get() };
    if let Some(d) = s.dec.get_mut(e) {
        d.add(steps);
        s.since.get_or_insert(now_ms);
    }
}

/// Whether a press, or a detent of one of the encoders in `encoders` (bit e: ENC_*), waits for scan(): what a screen
/// that uses only those should give way to (a detent of another, or contact noise on one, isn't for it).
pub fn pending_of(encoders: u32) -> bool {
    let s = unsafe { STATE.get() };
    s.piano_pressed | s.buttons_pressed != 0 || s.dec.iter().enumerate().any(|(e, d)| encoders >> e & 1 != 0 && d.pending())
}

/// Whether a press or a detent waits for scan() (to stop something long for it).
pub fn pending() -> bool {
    let s = unsafe { STATE.get() };
    s.piano_pressed | s.buttons_pressed != 0 || s.dec.iter().any(|d| d.pending())
}

/// A sample, then what came since the last scan: the presses and every detent (a fast spin: several), and when the
/// oldest of them came (poll's clock).
pub fn scan_at(k: &mut Keys, now_ms: u32) -> Option<u32> {
    poll(now_ms);
    let s = unsafe { STATE.get() };
    for (t, d) in k.turned.iter_mut().zip(s.dec.iter_mut()) {
        *t = d.take().clamp(-127, 127) as i8;
    }
    k.piano_pressed = core::mem::take(&mut s.piano_pressed);
    k.buttons_pressed = core::mem::take(&mut s.buttons_pressed);
    k.piano = s.piano;
    k.buttons = s.buttons;
    s.since.take()
}

/// scan_at() on a clock of its own (10 ms a call), for apps that call it every few ms.
pub fn scan(k: &mut Keys) {
    let s = unsafe { STATE.get() };
    s.clock = s.clock.wrapping_add(10);
    let now = s.clock;
    scan_at(k, now);
}

/// The encoders' contacts now (bit 0 A, bit 1 B) and their decoders' rest states and counts, for a probe.
pub fn encoder_probe() -> ([u8; ENCODERS], [crate::encoders::Decoder; ENCODERS]) {
    let now = unsafe { STATE.get() }.clock;
    let (_, _, enc) = read_matrix(now);
    (enc, unsafe { STATE.get() }.dec)
}
