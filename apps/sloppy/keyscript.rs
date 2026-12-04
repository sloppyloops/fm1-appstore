// SPDX-License-Identifier: MIT
//! Keys from a script (dry-run builds: `keys=` in the settings, tools/sloppy_cfg.py --keys), for testing on a unit
//! with nobody at it. They go in where the matrix's do (kit::keys::force and turn: the same debounce, the same
//! decoder's detents, the same scan), so the picker can't tell them apart. Items, `;` between them:
//!
//!   wait MS                          nothing for a while
//!   wait home | wait idle            until the home screen is drawn next / until the picker has nothing to fetch
//!                                    (at most GATE_MS: then it goes on, and `gave_up` counts it, so a script never
//!                                    stops a unit for good: 2026-12-03 a `wait idle` on a firmware's page did)
//!   next|prev|play|rec|glo|home [xN] [every MS]   a press (held 60 ms), N times MS apart (default 150)
//!   hold BUTTON MS                   held that long (PLAY 1200: an install's hold)
//!   sel|algo|preset +-N [every MS]   N detents: all at once (a fast spin), or one every MS
//!   type WORD                        piano keys, a..z (F3 up), 250 ms apart
//!   end                              stop here
//!
//! Its clock starts when the home screen is first drawn (keys while the catalog loads would be lost on a loading
//! screen). After the last, REC (held 400 ms) again and again until the picker ends (from any screen), as a person leaving it.
//! No hardware here: it builds on a computer, for the host tests.

/// The longest a `wait home` / `wait idle` waits.
pub const GATE_MS: u32 = 20_000;
pub const NEXT: u32 = 0x2;
pub const PREV: u32 = 0x1;
pub const PLAY: u32 = 0x4;
/// GLO (Settings) and HOME (kit::keys's bits).
pub const GLO: u32 = 0x800;
pub const HOME: u32 = 0x1000;
pub const REC: u32 = 0x8;
const PRESS_MS: u32 = 60;

/// What the script does now.
/// What the picker says it's doing, for `wait home` and `wait idle`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gate {
    None,
    Home,
    Idle,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ev {
    /// Buttons and piano keys held (as closed contacts) from now: all zero lets go.
    Hold(u32, u32),
    /// Detents of encoder (kit::keys::ENC_*).
    Turn(usize, i16),
}

pub struct Script<'a> {
    text: &'a [u8],
    at: usize,
    /// When the next thing happens; and what's held now, until when.
    due: Option<u32>,
    release: Option<u32>,
    /// The item running: its remaining repeats and their spacing.
    item: &'a [u8],
    left: u32,
    every: u32,
    typed: usize,
    pub done: bool,
    /// Started (the home screen drawn); waiting for the picker to say Home or Idle.
    started: bool,
    gate: Gate,
    gate_since: u32,
    /// Gates that ran out (GATE_MS).
    pub gave_up: u32,
}

fn words(item: &[u8]) -> impl Iterator<Item = &[u8]> {
    item.split(|&c| c == b' ' || c == b'\t').filter(|w| !w.is_empty())
}

fn number(w: &[u8]) -> Option<i32> {
    let (neg, digits) = match w.first() {
        Some(b'-') => (true, &w[1..]),
        Some(b'+') => (false, &w[1..]),
        _ => (false, w),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) || digits.len() > 6 {
        return None;
    }
    let n = digits.iter().fold(0i32, |n, &d| n * 10 + i32::from(d - b'0'));
    Some(if neg { -n } else { n })
}

fn button(w: &[u8]) -> Option<u32> {
    Some(match w {
        b"next" => NEXT,
        b"prev" => PREV,
        b"play" => PLAY,
        b"rec" => REC,
        b"glo" => GLO,
        b"home" => HOME,
        _ => return None,
    })
}

/// The encoder a word names: kit::keys ENC_SELECT 0, ENC_ALGO 1, ENC_PRESET 6.
fn encoder(w: &[u8]) -> Option<usize> {
    Some(match w {
        b"sel" | b"select" => 0,
        b"algo" => 1,
        b"preset" => 6,
        _ => return None,
    })
}

/// `xN` and `every MS` after an item's own words.
fn repeat(item: &[u8]) -> (u32, u32) {
    let (mut n, mut every) = (1, 150);
    let mut w = words(item).peekable();
    while let Some(x) = w.next() {
        if let Some(v) = x.strip_prefix(b"x").and_then(number) {
            n = v.max(1) as u32;
        } else if x == b"every" {
            every = w.peek().and_then(|v| number(v)).unwrap_or(150).max(0) as u32;
        }
    }
    (n, every)
}

impl<'a> Script<'a> {
    pub fn new(text: &'a [u8]) -> Script<'a> {
        Script { text, at: 0, due: None, release: None, item: b"", left: 0, every: 0, typed: 0, done: text.is_empty(), started: false,
            gate: Gate::None, gate_since: 0, gave_up: 0 }
    }

    /// The picker drew its home screen (Home) or has nothing to fetch (Idle), at now_ms: the first Home starts the
    /// script's clock; either ends a `wait` for it.
    pub fn event(&mut self, what: Gate, now_ms: u32) {
        if what == Gate::Home && !self.started {
            self.started = true;
            self.due = Some(now_ms);
        }
        if what == self.gate {
            self.gate = Gate::None;
            self.due = Some(now_ms);
        }
    }

    fn next_item(&mut self) -> Option<&'a [u8]> {
        while self.at < self.text.len() {
            let rest = &self.text[self.at..];
            let end = rest.iter().position(|&c| c == b';' || c == b'\n').unwrap_or(rest.len());
            self.at += end + 1;
            let item = rest[..end].trim_ascii();
            if !item.is_empty() {
                return Some(item);
            }
        }
        None
    }

    /// What happens at `now_ms` (call it every millisecond or so): an event, and the item it came from for the log.
    pub fn tick(&mut self, now_ms: u32) -> Option<(Ev, &'a [u8])> {
        if let Some(t) = self.release {
            if now_ms.wrapping_sub(t) as i32 >= 0 {
                self.release = None;
                return Some((Ev::Hold(0, 0), b""));
            }
            return None;
        }
        if self.gate != Gate::None && now_ms.wrapping_sub(self.gate_since) >= GATE_MS {
            self.gate = Gate::None;
            self.gave_up += 1;
            self.due = Some(now_ms);
        }
        if !self.started || self.gate != Gate::None {
            return None;
        }
        let due = *self.due.get_or_insert(now_ms);
        if (now_ms.wrapping_sub(due) as i32) < 0 {
            return None;
        }
        if self.left == 0 {
            if self.done {
                // Leaving, as a person would: REC until the picker ends.
                return self.press(now_ms, REC, 0, 400, b"rec");
            }
            let Some(item) = self.next_item() else {
                self.done = true;
                return None;
            };
            self.item = item;
            let (n, every) = repeat(item);
            (self.left, self.every, self.typed) = (n, every, 0);
        }
        let item = self.item;
        let mut w = words(item);
        let first = w.next().unwrap_or(b"");
        let arg = w.next().unwrap_or(b"");
        self.left -= 1;
        if first == b"wait" && (arg == b"home" || arg == b"idle") {
            self.gate = if arg == b"home" { Gate::Home } else { Gate::Idle };
            self.gate_since = now_ms;
            return None;
        }
        if first == b"wait" {
            self.due = Some(now_ms.wrapping_add(number(arg).unwrap_or(0).max(0) as u32));
            return None;
        }
        if first == b"end" {
            self.left = 0;
            self.done = true;
            return None;
        }
        if first == b"hold" {
            let held = number(w.next().unwrap_or(b"")).unwrap_or(1200).max(0) as u32;
            return button(arg).and_then(|b| self.press(now_ms, b, 0, held, item));
        }
        if first == b"type" {
            let Some(&ch) = arg.get(self.typed) else {
                self.left = 0;
                return None;
            };
            self.typed += 1;
            if self.typed < arg.len() {
                self.left = 1;
            }
            self.every = 250;
            let key = if ch.is_ascii_lowercase() { ch - b'a' } else { 26 };
            return self.press(now_ms, 0, 1 << key, PRESS_MS, item);
        }
        if let Some(b) = button(first) {
            return self.press(now_ms, b, 0, PRESS_MS, item);
        }
        if let Some(e) = encoder(first) {
            let n = number(arg).unwrap_or(1);
            if words(item).any(|x| x == b"every") && self.typed == 0 && n.unsigned_abs() > 1 {
                // `sel +5 every 100`: five single detents, 100 ms apart.
                (self.left, self.typed) = (n.unsigned_abs() - 1, 1);
            }
            let step = if self.typed == 1 { n.signum() } else { n };
            self.due = Some(now_ms.wrapping_add(if self.left > 0 { self.every } else { 0 }));
            return Some((Ev::Turn(e, step as i16), item));
        }
        // An item it doesn't know: skipped.
        self.left = 0;
        None
    }

    fn press(&mut self, now_ms: u32, buttons: u32, piano: u32, held: u32, item: &'a [u8]) -> Option<(Ev, &'a [u8])> {
        self.release = Some(now_ms.wrapping_add(held));
        let gap = if self.left > 0 { self.every.max(held + 30) } else { held + 30 };
        self.due = Some(now_ms.wrapping_add(gap));
        Some((Ev::Hold(buttons, piano), item))
    }
}
