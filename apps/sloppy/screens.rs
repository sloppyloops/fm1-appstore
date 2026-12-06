// SPDX-License-Identifier: MIT
//! What the picker shows, in the launcher's look (kit/canvas.rs), drawn on the canvas only, so they also draw on a
//! computer (tests/sloppy_screens_host.rs): an app store in 240 x 240.
//! - Home: one big carousel: the focused firmware's screenshot large, its name and author under it, the
//!   edges of the one before and after; SELECT moves along, PRESET goes through the pages (Popular, New, genres, A-Z,
//!   My Library), named large at the top with a dot each.
//! - Search results: compact rows, a thumbnail, the name and its author.
//! - A firmware's page: the screenshot large, its credits, a few lines about it, and Install.
//! The bar at the bottom always says what each key and encoder does here; REC is always back.
use crate::catalog::{Info, TAGS};
use crate::dir::{CATEGORIES, Rec, STAFF_PICK};
use kit::canvas::{BAR_Y, BLUE, Canvas, DIM, FAINT, Face, GREEN, INK, LINE, N as CANVAS_N, ORANGE, RED, SHADOW, WHITE, fit, rgb, text_w};

const N: i32 = CANVAS_N as i32;
const GREY: u16 = rgb(170, 180, 194);
const TOP: i32 = 24;

/// A line of text made here, cut at its room (one size for all: one copy of its code).
pub struct Line {
    b: [u8; LINE_MOST],
    n: usize,
}

const LINE_MOST: usize = 200;

impl Line {
    pub fn new() -> Line {
        Line { b: [0; LINE_MOST], n: 0 }
    }

    pub fn put(&mut self, s: &[u8]) -> &mut Self {
        let k = s.len().min(LINE_MOST - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&s[..k]);
        self.n += k;
        self
    }

    pub fn number(&mut self, v: u32) -> &mut Self {
        let (mut tmp, mut k, mut u) = ([0u8; 10], 0, v);
        loop {
            tmp[k] = b'0' + (u % 10) as u8;
            k += 1;
            u /= 10;
            if u == 0 {
                break;
            }
        }
        tmp[..k].reverse();
        self.put(&tmp[..k])
    }

    pub fn text(&self) -> &[u8] {
        &self.b[..self.n]
    }
}

/// How a firmware stands with this unit.
#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum Fit {
    /// (0, what zeroed buffers hold.)
    Ok = 0,
    /// What the unit has now.
    Installed,
    /// Known not to save on this unit's flash chip: installs and plays, with a warning.
    NotThisChip,
    /// Needs the room the picker is kept in: installing it removes the store (one screen says so: screens::no_room).
    NoRoom,
}

/// A firmware without a picture: a colour of its own, from its name and author (the same every time), green if it's
/// on this FM-1, grey if it can't save here.
fn colour_of(f: Fit, name: &[u8], author: &[u8]) -> u16 {
    match f {
        Fit::Installed => GREEN,
        Fit::NotThisChip => GREY,
        Fit::Ok | Fit::NoRoom => {
            const C: [u16; 6] =
                [BLUE, rgb(120, 96, 210), rgb(236, 132, 40), rgb(52, 150, 170), rgb(214, 72, 64), rgb(196, 76, 140)];
            let h = name.iter().chain(author).fold(2166136261u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(16777619));
            C[(h >> 8) as usize % C.len()]
        }
    }
}

/// The page's title, with something small on the right.
#[inline(never)]
fn header(c: &mut Canvas, title: &[u8], right: &[u8]) {
    // A whole screen: all of it to the panel.
    c.mark(0, 0, N, N);
    c.clear(0, 0, N, BAR_Y);
    let mut room = N - 24;
    if !right.is_empty() {
        let mut cut = [0u8; 64];
        let right = fit(Face::Small, right, 120, &mut cut);
        let w = text_w(Face::Small, right, 8);
        c.text(N - 10 - w, 6, Face::Small, right, DIM, 8);
        room -= w + 8;
    }
    let mut cut = [0u8; 64];
    c.text(10, 3, Face::Big, fit(Face::Big, title, room, &mut cut), INK, 9);
}

/// A firmware's picture at size x size, with a shadow: its thumbnail scaled, else a placeholder (picture_only).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn picture(c: &mut Canvas, x: i32, y: i32, size: i32, r: &Rec, f: Fit, thumb: Option<&[u8]>, loading: bool) {
    c.shape(x - 1, y + 1, size + 2, size + 2, 8, SHADOW, 6, 4);
    picture_only(c, x, y, size, r, f, thumb, loading);
}

/// A firmware's picture at size x size: its thumbnail, scaled down or up. Without one, never a grey box: while it's
/// `loading` (the catalog has one, not here yet), the outline of a screen, pale; with none in the catalog (or one that
/// didn't check), a tile in its own colour with its name large (its first letter on a small one).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn picture_only(c: &mut Canvas, x: i32, y: i32, size: i32, r: &Rec, f: Fit, thumb: Option<&[u8]>, loading: bool) {
    let drawn = thumb.is_some_and(|t| {
        let (w, h) = crate::thumb::size(t).unwrap_or((1, 1));
        let (w, h) = (w as i32, h as i32);
        // Half size first when that's still as large; then each pixel kept to the screen pixels it covers (none, one
        // or a few: down or up).
        let step = if size * 2 <= w { 2 } else { 1 };
        crate::thumb::draw(t, step as u32, false, |px, py, colour| {
            let (x0, x1) = (x + px * step * size / w, x + (px + 1) * step * size / w);
            let (y0, y1) = (y + py * step * size / h, y + (py + 1) * step * size / h);
            for sy in y0.max(TOP)..y1.min(BAR_Y) {
                for sx in x0.max(0)..x1.min(N) {
                    c.fb[sy as usize][sx as usize] = colour;
                }
            }
        })
    });
    if drawn {
        return;
    }
    if loading {
        // A skeleton: a pale screen with the shapes of one (a top bar, three rows), coming.
        c.shape(x, y, size, size, 8, rgb(222, 229, 238), 16, 1);
        let u = (size / 12).max(3);
        let pale = rgb(236, 241, 247);
        c.shape(x + u, y + u, size - 2 * u, u + u / 2, u / 2, pale, 16, 1);
        for k in 0..3 {
            c.shape(x + u, y + 4 * u + k * 2 * u, (size - 2 * u) * (6 - k) / 6, u, u / 2, pale, 16, 1);
        }
        c.shape(x + u, y + size - 3 * u, 2 * u, 2 * u, u, pale, 16, 1);
        c.shape(x + 4 * u, y + size - 3 * u, 2 * u, 2 * u, u, pale, 16, 1);
        return;
    }
    c.shape(x, y, size, size, 8, colour_of(f, r.name, r.author), 16, 1);
    if size < 90 {
        let ch = [r.name.first().copied().unwrap_or(b'?').to_ascii_uppercase()];
        let scale = (size / 4).clamp(8, 30);
        c.text(x + (size - text_w(Face::Big, &ch, scale)) / 2, y + size / 2 - scale * 2 + 4, Face::Big, &ch, WHITE, scale);
        return;
    }
    // Its name, large: on one line, or two split at the space nearest the middle, each cut to the room.
    let scale = size / 11;
    let room = size - 16;
    let name = r.name;
    let split = if text_w(Face::Big, name, scale) <= room {
        None
    } else {
        (1..name.len()).filter(|&k| name[k] == b' ').min_by_key(|&k| (2 * k as i32 - name.len() as i32).abs())
    };
    let lines: [&[u8]; 2] = match split {
        Some(k) => [&name[..k], &name[k + 1..]],
        None => [name, b""],
    };
    let n = if split.is_some() { 2 } else { 1 };
    let line_h = scale * 2 + 2;
    let mut ty = y + (size - n * line_h) / 2;
    for l in lines.iter().take(n as usize) {
        let mut cut = [0u8; 64];
        let t = fit(Face::Big, l, room * 8 / scale, &mut cut);
        c.text(x + (size - text_w(Face::Big, t, scale)) / 2, ty, Face::Big, t, WHITE, scale);
        ty += line_h;
    }
}

/// A pill: words on a colour, from x.
#[inline(never)]
fn pill(c: &mut Canvas, x: i32, y: i32, words: &[u8], colour: u16) -> i32 {
    let w = text_w(Face::Small, words, 8) + 10;
    c.shape(x, y, w, 15, 7, colour, 16, 1);
    c.text(x + 5, y + 1, Face::Small, words, WHITE, 8);
    x + w + 4
}

#[inline(never)]
fn badge(c: &mut Canvas, x: i32, y: i32, f: Fit) -> i32 {
    match f {
        Fit::Installed => pill(c, x, y, b"On this FM-1", GREEN),
        Fit::NotThisChip => pill(c, x, y, b"Can't save here", ORANGE),
        Fit::NoRoom => pill(c, x, y, b"Removes the store", ORANGE),
        Fit::Ok => x,
    }
}

/// "1.8.3  572 KB".
fn version_size(r: &Rec) -> Line {
    let mut l = Line::new();
    let mut cut = [0u8; 64];
    l.put(fit(Face::Small, r.version, 60, &mut cut)).put(b"  ").number(u32::from(r.image_kib)).put(b" KB");
    l
}

/// The bar: what's focused or a note on top, and what each control does, below.
#[inline(never)]
/// The full-width bar (bar) for a question's screen: what to do, then the other choice.
pub fn ask_bar(c: &mut Canvas, top: &[u8], colour: u16, keys: &[u8]) {
    bar(c, top, colour, keys);
}

fn bar(c: &mut Canvas, top: &[u8], colour: u16, keys: &[u8]) {
    // The full width for words (the kit's bar gives a third of it to its wordmark): what's focused or a note, then
    // what each control does here.
    c.clear(0, BAR_Y, N, N - BAR_Y);
    for y in BAR_Y..N {
        for x in 0..N {
            c.blend(x, y, WHITE, 9);
        }
    }
    c.fill(0, BAR_Y, N, 1, LINE);
    c.mark(0, BAR_Y, N, N - BAR_Y);
    let mut room = [0u8; 64];
    c.text(8, BAR_Y + 5, Face::Small, fit(Face::Small, top, N - 16, &mut room), colour, 8);
    let mut room = [0u8; 64];
    c.text(8, BAR_Y + 21, Face::Small, fit(Face::Small, keys, N - 16, &mut room), DIM, 8);
}

// ---- home: one big carousel ----

/// What home needs to draw a record: the directory's record, how it fits this unit, its thumbnail if here.
pub trait View {
    fn rec(&self, i: usize) -> Rec<'_>;
    fn fit(&self, i: usize) -> Fit;
    fn thumb(&self, i: usize) -> Option<&[u8]>;
    /// Whether its thumbnail is coming: the catalog has one, not here yet.
    fn loading(&self, i: usize) -> bool;
}

/// What of a screen to draw again: all of it; the focus moved from `prev` in the same list (the parts that changed);
/// one record's picture (its thumbnail came); or home's next page of the carousel (all but the bar of keys). Only
/// what's drawn goes to the panel.
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    All,
    Focus(usize),
    Tile(usize),
    Page,
}

/// A page of the carousel (one big carousel, beginner first): its title and
/// its neighbours' (PRESET goes to them), where it is among `pages`, its records and the focused one, what it says
/// when it has none. No count of firmwares anywhere (it keeps growing): the dots count pages.
pub struct Home<'a> {
    pub title: &'a [u8],
    pub before: &'a [u8],
    pub after: &'a [u8],
    pub page: usize,
    pub pages: usize,
    pub items: &'a [u16],
    pub sel: usize,
    pub empty: &'a [u8],
    pub dry: bool,
}

/// The focused picture: the 120 px thumbnail a little larger; on a white card with a soft edge.
const P: i32 = 132;
const PX: i32 = (N - P) / 2;
const PY: i32 = 44;
/// The neighbours' pictures, SEEN of each at the screen's edges (there's more this way).
const S: i32 = 100;
const SY: i32 = PY + (P - S) / 2;
const SEEN: i32 = 30;
/// The focused one's name, then its author; the keys at the bottom.
const NAME_Y: i32 = PY + P + 11;
const BY_Y: i32 = NAME_Y + 20;
const KEYS_Y: i32 = 222;
const NAME_SCALE: i32 = 10;

/// Home: the page `h` (its focused record and its neighbours'), `part`: what changed since it was drawn.
#[inline(never)]
pub fn home(c: &mut Canvas, v: &dyn View, h: &Home, part: Part) {
    match part {
        Part::Focus(prev) => {
            // A step along: the focused picture, the neighbours' edges and the words under it (the bar stays).
            focus(c, v, h);
            sliver(c, v, h, false);
            sliver(c, v, h, true);
            names(c, v, h, h.items.get(prev).copied());
            return;
        }
        Part::Tile(i) => {
            let at = |k: Option<usize>| k.and_then(|k| h.items.get(k)).is_some_and(|&r| usize::from(r) == i);
            if at(Some(h.sel)) {
                focus(c, v, h);
            }
            if at(h.sel.checked_sub(1)) {
                sliver(c, v, h, false);
            }
            if at(Some(h.sel + 1)) {
                sliver(c, v, h, true);
            }
            return;
        }
        Part::All => {
            c.mark(0, 0, N, N);
            c.clear(0, 0, N, N);
            keys_bar(c, h.dry);
        }
        Part::Page => {
            c.mark(0, 0, N, KEYS_Y);
            c.clear(0, 0, N, KEYS_Y);
        }
    }
    // The page's name, large, its neighbours' at the sides, and a dot a page.
    let mut cut = [0u8; 64];
    let title = fit(Face::Big, h.title, (N - 90) * 8 / 12, &mut cut);
    let tw = text_w(Face::Big, title, 12);
    c.text((N - tw) / 2, 1, Face::Big, title, INK, 12);
    let side = (N - tw) / 2 - 14;
    let mut l = Line::new();
    l.put(b"< ").put(h.before);
    let mut cut = [0u8; 64];
    c.text(6, 9, Face::Small, fit(Face::Small, l.text(), side, &mut cut), FAINT, 8);
    let mut l = Line::new();
    l.put(h.after).put(b" >");
    let mut cut = [0u8; 64];
    let t = fit(Face::Small, l.text(), side, &mut cut);
    c.text(N - 6 - text_w(Face::Small, t, 8), 9, Face::Small, t, FAINT, 8);
    let pages = h.pages as i32;
    let mut x = (N - (pages - 1) * 10 - 16) / 2;
    for k in 0..h.pages {
        let on = k == h.page;
        c.shape(x, 30, if on { 16 } else { 6 }, 6, 3, if on { BLUE } else { LINE }, 16, 1);
        x += if on { 26 } else { 10 };
    }
    // The card under the focused picture, a soft shadow under it (kept above the words: they're drawn again alone).
    c.shape(PX - 6, PY - 3, P + 12, P + 12, 10, SHADOW, 6, 3);
    c.shape(PX - 6, PY - 6, P + 12, P + 12, 10, WHITE, 16, 1);
    focus(c, v, h);
    sliver(c, v, h, false);
    sliver(c, v, h, true);
    names(c, v, h, None);
}

/// The focused record's picture on its card, or what an empty page says.
#[inline(never)]
fn focus(c: &mut Canvas, v: &dyn View, h: &Home) {
    c.fill(PX - 2, PY - 2, P + 4, P + 4, WHITE);
    match h.items.get(h.sel) {
        Some(&i) => {
            let i = usize::from(i);
            let f = v.fit(i);
            picture_only(c, PX, PY, P, &v.rec(i), f, v.thumb(i), v.loading(i));
        }
        None => wrap(c, PX + 10, PY + 46, P - 20, h.empty, 3, DIM),
    }
    c.mark(PX - 2, PY - 2, P + 4, P + 4);
}

/// The record before (`after` false) or after the focused one, its edge at the screen's side, veiled; nothing at an
/// end of the page.
#[inline(never)]
fn sliver(c: &mut Canvas, v: &dyn View, h: &Home, after: bool) {
    let rx = if after { N - SEEN - 2 } else { 0 };
    c.clear(rx, SY - 2, SEEN + 2, S + 4);
    let k = if after { h.sel.checked_add(1) } else { h.sel.checked_sub(1) };
    if let Some(&i) = k.and_then(|k| h.items.get(k)) {
        let i = usize::from(i);
        let x = if after { N - SEEN } else { SEEN - S };
        picture_only(c, x, SY, S, &v.rec(i), v.fit(i), v.thumb(i), v.loading(i));
        let vx = if after { N - SEEN } else { 0 };
        for y in SY..SY + S {
            for x in vx..vx + SEEN {
                c.blend(x, y, WHITE, 7);
            }
        }
    }
    c.mark(rx, SY - 2, SEEN + 2, S + 4);
}

/// The focused record's name, large, and its author under it, centred; drawn again over the width of these and of
/// `prev`'s (the record focused before), so a step sends no more than that.
#[inline(never)]
fn names(c: &mut Canvas, v: &dyn View, h: &Home, prev: Option<u16>) {
    // The author's line: "by X", and a pill after it if it's on this FM-1 or can't save here (beside the words, not
    // over the screenshot). (name width, author width, its whole line's width)
    let lines = |i: Option<u16>, cut: &mut [u8; 64], by: &mut Line| -> (i32, i32, i32) {
        let Some(i) = i else { return (0, 0, 0) };
        let r = v.rec(usize::from(i));
        let name = fit(Face::Big, r.name, (N - 16) * 8 / NAME_SCALE, cut);
        let nw = text_w(Face::Big, name, NAME_SCALE);
        if !r.author.is_empty() {
            by.put(b"by ").put(r.author);
        }
        let pw = badge_w(v.fit(usize::from(i)));
        let mut room = [0u8; 64];
        let aw = text_w(Face::Small, fit(Face::Small, by.text(), N - 16 - pw, &mut room), 8);
        (nw, aw, aw + if aw > 0 && pw > 0 { 6 + pw } else { pw })
    };
    let (mut cut, mut by) = ([0u8; 64], Line::new());
    let now = h.items.get(h.sel).copied();
    let (nw, aw, bw) = lines(now, &mut cut, &mut by);
    let (mut cut2, mut by2) = ([0u8; 64], Line::new());
    let (pw, _, pb) = lines(prev, &mut cut2, &mut by2);
    let w = nw.max(bw).max(pw).max(pb) + 8;
    c.clear((N - w) / 2, NAME_Y, w, KEYS_Y - NAME_Y);
    if let Some(i) = now {
        let r = v.rec(usize::from(i));
        let f = v.fit(usize::from(i));
        let name = fit(Face::Big, r.name, (N - 16) * 8 / NAME_SCALE, &mut cut);
        c.text((N - nw) / 2, NAME_Y, Face::Big, name, INK, NAME_SCALE);
        let mut room = [0u8; 64];
        let x = (N - bw) / 2;
        c.text(x, BY_Y, Face::Small, fit(Face::Small, by.text(), N - 16 - badge_w(f), &mut room), DIM, 8);
        badge(c, x + if aw > 0 { aw + 6 } else { 0 }, BY_Y - 2, f);
    }
    c.mark((N - w) / 2, NAME_Y, w, KEYS_Y - NAME_Y);
}

/// A badge's width (badge), 0 for none.
fn badge_w(f: Fit) -> i32 {
    match f {
        Fit::Installed => text_w(Face::Small, b"On this FM-1", 8) + 10,
        Fit::NotThisChip => text_w(Face::Small, b"Can't save here", 8) + 10,
        Fit::NoRoom => text_w(Face::Small, b"Removes the store", 8) + 10,
        Fit::Ok => 0,
    }
}

/// What the keys do on home, one line at the bottom.
#[inline(never)]
fn keys_bar(c: &mut Canvas, dry: bool) {
    for y in KEYS_Y..N {
        for x in 0..N {
            c.blend(x, y, WHITE, 9);
        }
    }
    c.fill(0, KEYS_Y, N, 1, LINE);
    let keys: &[u8] = if dry { b"TEST  SELECT: browse  PRESET: category  PLAY: open" } else { b"SELECT: browse   PRESET: category   PLAY: open" };
    let mut room = [0u8; 64];
    let t = fit(Face::Small, keys, N - 8, &mut room);
    c.text((N - text_w(Face::Small, t, 8)) / 2, KEYS_Y + 2, Face::Small, t, DIM, 8);
}

// ---- search results ----

/// One row of a list.
#[derive(Clone, Copy)]
pub enum Item {
    /// A record of the directory.
    Rec(usize),
    /// A line of words (nothing found, and the like).
    Note(&'static [u8]),
}

const ROW_H: i32 = 43;
const ROWS: usize = 4;

/// A list: its title and what's on the right of it (the query), its n items (item(k): the k-th, so a long list needs
/// no array of them), the focused one, the bar's top line and its keys.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn list(c: &mut Canvas, v: &dyn View, title: &[u8], right: &[u8], n: usize, item: &dyn Fn(usize) -> Item, sel: usize, top: &[u8], keys: &[u8],
    part: Part) {
    // Pages of ROWS: the focus moves down a page, and only a new page redraws the rows (screens::Part).
    let page = |s: usize| (s / ROWS * ROWS).min(n.saturating_sub(ROWS));
    let first = page(sel);
    let row_y = |k: usize| TOP + 6 + (k - first) as i32 * ROW_H;
    match part {
        Part::Focus(prev) if page(prev) == first => {
            for k in [prev, sel] {
                if k < n {
                    c.clear(0, row_y(k) - 3, N, ROW_H);
                    list_row(c, v, item, k, row_y(k), k == sel);
                    c.mark(0, row_y(k) - 3, N, ROW_H);
                }
            }
            bar(c, top, DIM, keys);
            return;
        }
        Part::Tile(rec) => {
            for k in (first..n).take(ROWS) {
                if matches!(item(k), Item::Rec(i) if i == rec) {
                    c.clear(0, row_y(k) - 3, N, ROW_H);
                    list_row(c, v, item, k, row_y(k), k == sel);
                    c.mark(0, row_y(k) - 3, N, ROW_H);
                }
            }
            return;
        }
        _ => {}
    }
    header(c, title, right);
    for k in (first..n).take(ROWS) {
        list_row(c, v, item, k, row_y(k), k == sel);
    }
    if first > 0 {
        c.text(N / 2 - 4, TOP - 8, Face::Small, b"^", FAINT, 8);
    }
    bar(c, top, DIM, keys);
}

/// Row k of a list at y: a record (its picture, name, author and how it fits), or a note.
#[inline(never)]
fn list_row(c: &mut Canvas, v: &dyn View, item: &dyn Fn(usize) -> Item, k: usize, y: i32, on: bool) {
    match item(k) {
        Item::Rec(i) => {
            let r = v.rec(i);
            if on {
                c.shape(4, y - 2, N - 8, ROW_H - 2, 8, rgb(210, 226, 250), 16, 1);
                c.shape(4, y - 2, 4, ROW_H - 2, 2, BLUE, 16, 1);
            }
            // (No shadow: a row stays in its band, so it can be drawn again alone.)
            picture_only(c, 12, y + 1, 36, &r, v.fit(i), v.thumb(i), v.loading(i));
            let room = N - 64;
            let mut cut = [0u8; 64];
            c.text(56, y + 1, Face::Small, fit(Face::Small, r.name, room, &mut cut), INK, 9);
            let mut d = Line::new();
            d.put(r.author);
            let colour = match v.fit(i) {
                Fit::Installed => {
                    d.put(b"  On this FM-1");
                    GREEN
                }
                Fit::NotThisChip => {
                    d.put(b"  Can't save on this FM-1");
                    ORANGE
                }
                Fit::NoRoom => {
                    d.put(b"  Removes the store");
                    ORANGE
                }
                Fit::Ok => DIM,
            };
            let mut cut = [0u8; 64];
            c.text(56, y + 19, Face::Small, fit(Face::Small, d.text(), room, &mut cut), colour, 8);
        }
        Item::Note(t) => {
            c.text(10, y + 8, Face::Small, t, DIM, 8);
        }
    }
}

// ---- a firmware's page ----

/// Words wrapped into at most `lines` lines of `w` pixels from (x, y).
#[inline(never)]
fn wrap(c: &mut Canvas, x: i32, mut y: i32, w: i32, s: &[u8], lines: usize, colour: u16) {
    let mut rest = s;
    for k in 0..lines {
        if rest.is_empty() {
            break;
        }
        // As many words as fit.
        let mut end = 0;
        let mut i = 0;
        while i <= rest.len() {
            if i == rest.len() || rest[i] == b' ' {
                if text_w(Face::Small, &rest[..i], 8) > w {
                    break;
                }
                end = i;
            }
            i += 1;
        }
        if end == 0 {
            end = rest.len().min(30);
        }
        let mut cut = [0u8; 64];
        let line = if k + 1 == lines && end < rest.len() { fit(Face::Small, rest, w, &mut cut) } else { &rest[..end] };
        c.text(x, y, Face::Small, line, colour, 8);
        y += 14;
        rest = &rest[end..];
        while let [b' ', r @ ..] = rest {
            rest = r;
        }
    }
}

/// A firmware's page. info: its credits once fetched. held: how far a hold on Install has gone (0..100). note: what
/// happened, over the bar's top line.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
/// `clean`: a clean start chosen, erasing the saved data of `now` (the installed firmware's name; empty: unknown).
#[allow(clippy::too_many_arguments)]
pub fn detail(c: &mut Canvas, r: &Rec, info: Option<&Info>, f: Fit, thumb: Option<&[u8]>, loading: bool, dry: bool, held: u32, note: &[u8], note_colour: u16,
    clean: bool, now: &[u8], scroll: usize) {
    c.mark(0, 0, N, N);
    c.clear(0, 0, N, BAR_Y);
    picture(c, DETAIL_PICTURE.0 + 4, DETAIL_PICTURE.1 + 4, 100, r, f, thumb, loading);
    let x = 116;
    let mut cut = [0u8; 64];
    c.text(x, 6, Face::Big, fit(Face::Big, r.name, N - x - 6, &mut cut), INK, 9);
    let author = info.map_or(r.author, |i| if i.author.is_empty() { r.author } else { i.author });
    let mut cut = [0u8; 64];
    c.text(x, 26, Face::Small, fit(Face::Small, author, N - x - 6, &mut cut), DIM, 8);
    c.text(x, 42, Face::Small, version_size(r).text(), INK, 8);
    let licence = info.map(|i| i.licence).filter(|l| !l.is_empty());
    if let Some(l) = licence {
        let mut cut = [0u8; 64];
        c.text(x, 55, Face::Small, fit(Face::Small, l, N - x - 6, &mut cut), DIM, 8);
    }
    let mut pop = Line::new();
    if r.rank != 0 {
        pop.put(b"#").number(u32::from(r.rank)).put(b" popular");
    }
    if let Some(i) = info.filter(|i| i.stars != 0) {
        pop.put(if r.rank != 0 { b"  " } else { b"" }).number(i.stars).put(b" stars");
    }
    c.text(x, 68, Face::Small, pop.text(), DIM, 8);
    let mut bx = x;
    bx = badge(c, bx, 82, f);
    if r.flags & STAFF_PICK != 0 {
        bx = pill(c, bx, 82, b"STAFF PICK", ORANGE);
    }
    let _ = bx;
    // What it is: the category and tags, then a few lines about it.
    let mut tags = Line::new();
    if let Some(cat) = CATEGORIES.get(usize::from(r.category).wrapping_sub(1)) {
        tags.put(cat);
    }
    for (t, name) in TAGS.iter().enumerate() {
        let said = crate::dir::contains(tags.text(), name);
        if r.tags >> t & 1 != 0 && !said && tags.text().len() < 80 {
            tags.put(if tags.text().is_empty() { b"" } else { b", " }).put(name);
        }
    }
    let mut cut = [0u8; 64];
    c.text(8, 112, Face::Small, fit(Face::Small, tags.text(), N - 16, &mut cut), BLUE, 8);
    // About it: two lines; KNOB 1 scrolls them.
    match info {
        Some(i) => wrap(c, 8, 127, N - 16, skip_lines(i.description, N - 16, scroll), 2, INK),
        None => {
            c.text(8, 127, Face::Small, b"Getting its details...", FAINT, 8);
        }
    }
    // Clean start, in plain words: what it erases.
    let mut l = Line::new();
    if clean {
        l.put(b"[x] Clean start: erases ").put(if now.is_empty() { b"the old firmware" } else { now }).put(b"'s saved songs");
    } else {
        l.put(b"[ ] Clean start (keeps saved songs)");
    }
    let mut cut = [0u8; 64];
    c.text(8, 157, Face::Small, fit(Face::Small, l.text(), N - 16, &mut cut), if clean { ORANGE } else { DIM }, 8);
    // Install, held: what will happen, in one line.
    let (label, fill): (&[u8], u16) = if dry {
        (b"Test: hold PLAY (nothing is written)", BLUE)
    } else if f == Fit::Installed {
        (b"Hold PLAY to install it again", ORANGE)
    } else {
        (b"Hold PLAY to install (about 20 s)", ORANGE)
    };
    let y = 176;
    c.shape(8, y, N - 16, 20, 9, fill, 16, 1);
    if held != 0 {
        c.shape(8, y, (N - 16) * held.min(100) as i32 / 100, 20, 9, WHITE, 7, 1);
    }
    c.text(8 + (N - 16 - text_w(Face::Small, label, 8)) / 2, y + 3, Face::Small, label, WHITE, 8);
    let (top, colour): (&[u8], u16) = if !note.is_empty() {
        (note, note_colour)
    } else if f == Fit::NotThisChip {
        // The warning, before the hold: it plays, but its settings won't stick on this unit's flash chip.
        (b"It plays, but can't save songs on this FM-1", ORANGE)
    } else if f == Fit::NoRoom && !dry {
        // Before the hold: installing it removes the store; after the hold one clear screen says so (confirm_no_room).
        (b"Installing it removes the store", ORANGE)
    } else if dry {
        (b"", DIM)
    } else {
        (b"Then the FM-1 restarts by itself", DIM)
    };
    bar(c, top, colour, b"Hold PLAY: install   REC: back");
}

/// Where a firmware's page has its picture (with its shadow): x, y, w, h; drawn again alone when it comes.
pub const DETAIL_PICTURE: (i32, i32, i32, i32) = (4, 4, 110, 112);

/// What's left of s after `n` lines wrapped to w (KNOB 1's scroll of a description).
fn skip_lines(mut s: &[u8], w: i32, n: usize) -> &[u8] {
    for _ in 0..n {
        let mut end = 0;
        let mut i = 0;
        while i <= s.len() {
            if i == s.len() || s[i] == b' ' {
                if text_w(Face::Small, &s[..i], 8) > w {
                    break;
                }
                end = i;
            }
            i += 1;
        }
        if end == 0 || end >= s.len() {
            return s;
        }
        s = &s[end..];
        while let [b' ', r @ ..] = s {
            s = r;
        }
    }
    s
}

// ---- work and messages ----

const WORK_X: i32 = 12;
const WORK_Y: i32 = 56;
const WORK_W: i32 = N - 24;

/// Work under way: a title, a line, and a bar done of total (no bar if total is 0).
#[inline(never)]
pub fn work(c: &mut Canvas, title: &[u8], line: &[u8], done: u32, total: u32, colour: u16) {
    header(c, title, b"");
    c.card(WORK_X, WORK_Y, WORK_W, 96, 14, false);
    let mut cut = [0u8; 64];
    c.text(WORK_X + 16, WORK_Y + 14, Face::Small, fit(Face::Small, line, WORK_W - 32, &mut cut), INK, 8);
    if total != 0 {
        let (px, py, pw) = (WORK_X + 16, WORK_Y + 50, WORK_W - 32);
        c.shape(px, py, pw, 8, 4, rgb(222, 230, 240), 16, 1);
        let w = (pw as u32 * done.min(total) / total) as i32;
        if w >= 8 {
            c.shape(px, py, w, 8, 4, colour, 16, 1);
        }
        let mut l = Line::new();
        l.number(done.min(total) * 100 / total).put(b" %");
        c.text(px, py + 16, Face::Small, l.text(), DIM, 8);
    }
    bar(c, b"Please wait...", DIM, b"");
}

/// The welcome, page 0 or 1 (every start; any key goes on): what this is, that nothing changes until an install,
/// and the four controls a beginner needs, drawn.
#[inline(never)]
pub fn welcome(c: &mut Canvas, page: u32) {
    header(c, if page == 0 { b"Welcome" } else { b"How it works" }, b"");
    c.card(WORK_X, TOP + 8, WORK_W, BAR_Y - TOP - 16, 14, false);
    let x = WORK_X + 14;
    if page == 0 {
        c.text(x, TOP + 22, Face::Big, b"Pick a firmware", INK, 9);
        c.text(x, TOP + 42, Face::Big, b"for your FM-1", INK, 9);
        wrap(c, x, TOP + 72, WORK_W - 28, b"Browse, listen, install: sounds and instruments made for the FM-1.", 2, DIM);
        wrap(c, x, TOP + 114, WORK_W - 28, b"Your firmware now stays safe until you install another.", 2, GREEN);
        bar(c, b"", DIM, b"Press any key to go on");
        return;
    }
    // The four controls: two knobs and two buttons, drawn, each with what it does (as home's carousel takes them).
    let rows: [(&[u8], &[u8], u16, bool); 4] = [
        (b"SELECT", b"Turn it: the next firmware", BLUE, true),
        (b"PRESET", b"Turn it: Popular, New, Drums...", BLUE, true),
        (b"PLAY", b"Open; hold to install", GREEN, false),
        (b"REC", b"Go back", RED, false),
    ];
    for (k, (name, what, colour, knob)) in rows.iter().enumerate() {
        let y = TOP + 14 + k as i32 * 38;
        if *knob {
            c.shape(x, y, 30, 30, 15, *colour, 16, 1);
            c.shape(x + 13, y + 3, 4, 11, 2, WHITE, 16, 1);
        } else {
            c.shape(x, y + 4, 30, 22, 6, *colour, 16, 1);
        }
        c.text(x + 42, y - 1, Face::Big, name, INK, 9);
        c.text(x + 42, y + 17, Face::Small, what, DIM, 8);
    }
    bar(c, b"Piano keys: search by name", DIM, b"Press any key to start");
}

/// The networks heard (`net(k)`: its name, security as network.rs counts it (0 WPA2, 1 open, 2 can't be joined) and
/// signal bars 1-4), strongest first, the focused one `sel`: SELECT or -/+ moves, PLAY picks. Row 0 is "Look again".
/// Each row: the name, a lock if it needs a password ("WPA3" if the FM-1 can't join it), the signal as bars.
#[inline(never)]
pub fn networks<'a>(c: &mut Canvas, n: usize, net: &dyn Fn(usize) -> (&'a [u8], u8, u8), sel: usize, note: &[u8]) {
    header(c, b"Pick your WiFi", b"");
    let first = (sel / 4 * 4).min((n + 1).saturating_sub(4));
    for k in (first..n + 1).take(4) {
        let y = TOP + 6 + (k - first) as i32 * ROW_H;
        if k == sel {
            c.shape(4, y - 2, N - 8, ROW_H - 2, 8, rgb(210, 226, 250), 16, 1);
            c.shape(4, y - 2, 4, ROW_H - 2, 2, BLUE, 16, 1);
        }
        let (t, security, bars) = if k == 0 { (&b"Look again"[..], 1, 0) } else { net(k - 1) };
        let mut cut = [0u8; 64];
        c.text(16, y + 9, Face::Big, fit(Face::Big, t, N - 84, &mut cut), if k == 0 { BLUE } else if security == 2 { FAINT } else { INK }, 9);
        // The signal: four bars, as many dark as it has.
        if k != 0 {
            for b in 0..4 {
                let h = 4 + 4 * b;
                c.fill(N - 34 + 6 * b, y + 26 - h, 4, h, if (b as u8) < bars { INK } else { LINE });
            }
        }
        // A lock: its body and its shackle; or why it can't be joined.
        if security == 0 {
            c.shape(N - 58, y + 14, 12, 10, 2, DIM, 16, 1);
            c.shape(N - 56, y + 7, 8, 10, 4, DIM, 16, 1);
            c.shape(N - 54, y + 9, 4, 6, 2, if k == sel { rgb(210, 226, 250) } else { WHITE }, 16, 1);
        } else if security == 2 {
            c.text(N - 70, y + 12, Face::Small, b"WPA3", FAINT, 8);
        }
    }
    bar(c, note, DIM, b"Turn SELECT: move   PLAY: pick   REC: back");
}

/// Settings (GLO): a row each, its name and its value (On / Off, or nothing for an action), the focused one `sel`;
/// `note` under them (why the values can't change, if so).
#[inline(never)]
pub fn settings(c: &mut Canvas, rows: &[(&[u8], &[u8])], sel: usize, note: &[u8]) {
    header(c, b"Settings", b"");
    for (k, (name, value)) in rows.iter().enumerate() {
        let y = TOP + 4 + k as i32 * (ROW_H - 6);
        if k == sel {
            c.shape(4, y - 2, N - 8, ROW_H - 8, 8, rgb(210, 226, 250), 16, 1);
            c.shape(4, y - 2, 4, ROW_H - 8, 2, BLUE, 16, 1);
        }
        let red = name.starts_with(b"Remove");
        c.text(16, y + 6, Face::Big, name, if red { RED } else { INK }, 9);
        if !value.is_empty() {
            let w = text_w(Face::Big, value, 9);
            c.text(N - 16 - w, y + 6, Face::Big, value, if **value == *b"On" { GREEN } else { DIM }, 9);
        }
    }
    bar(c, note, DIM, b"Turn SELECT: move   PLAY: change   REC: back");
}

/// A firmware that needs the memory SloppyLoops is kept in (store policy, picker 0.16): one clear screen, what
/// installing it does and the way back. PLAY installs (the store goes), REC goes back. picker.rs confirm_no_room.
#[inline(never)]
pub fn no_room(c: &mut Canvas, name: &[u8]) {
    message(c, name, b"Installing it removes the store.", b"Back any time: sloppyloops.io/get", ORANGE);
    bar(c, b"", DIM, b"PLAY: install   REC: back");
}

/// A clean start (forced by the firmware's manifest, or chosen on its page) about to erase the current firmware's
/// saved data: said before anything is written (store policy rule 3). PLAY goes on, REC goes back. picker.rs
/// confirm_clean.
#[inline(never)]
pub fn clean_start(c: &mut Canvas, name: &[u8]) {
    message(c, name, b"Needs a clean start. It erases", b"the current firmware's saved data", ORANGE);
    c.text(WORK_X + 32, WORK_Y + 60, Face::Small, b"(samples, presets).", DIM, 8);
    bar(c, b"", DIM, b"PLAY: go on   REC: back");
}

/// Typing the WiFi password on the piano keys: the network, what's typed so far (or dots, hidden: SELECT turns it),
/// the three layers large with the one held lit (none: small letters; OCT- held: capitals; OCT+ held: digits and
/// symbols; both: the rest), the piano with what each key types now, and what to do.
#[inline(never)]
pub fn password(c: &mut Canvas, ssid: &[u8], typed: &[u8], layer: u32, held: u32, shown: bool, note: &[u8]) {
    header(c, b"WiFi password", b"");
    let mut cut = [0u8; 64];
    c.text(12, TOP + 2, Face::Small, fit(Face::Small, ssid, N - 24, &mut cut), DIM, 8);
    c.shape(8, TOP + 18, N - 16, 30, 8, WHITE, 16, 1);
    let mut l = Line::new();
    // The end of it if it's long, and where the next letter goes.
    let shown_part = &typed[typed.len().saturating_sub(18)..];
    if shown {
        l.put(shown_part);
    } else {
        for _ in shown_part {
            l.put(b"*");
        }
    }
    l.put(b"_");
    c.text(16, TOP + 23, Face::Big, l.text(), INK, 9);
    // The layers, large: what the keys type now lit, and how to get the others.
    use kit::textentry::{LOWER, SYMBOLS, UPPER};
    for (k, (name, how, which)) in [(&b"abc"[..], &b"no key"[..], LOWER), (b"ABC", b"hold OCT-", UPPER), (b"123 #", b"hold OCT+", SYMBOLS)].iter().enumerate() {
        let x = 8 + k as i32 * 76;
        let on = layer == *which;
        c.shape(x, TOP + 54, 72, 26, 8, if on { BLUE } else { rgb(232, 238, 246) }, 16, 1);
        let w = text_w(Face::Big, name, 9);
        c.text(x + 36 - w / 2, TOP + 57, Face::Big, name, if on { WHITE } else { INK }, 9);
        let w = text_w(Face::Small, how, 8);
        c.text(x + 36 - w / 2, TOP + 82, Face::Small, how, DIM, 8);
    }
    c.text(12, TOP + 98, Face::Small, b"The top key (G5) deletes", DIM, 8);
    kit::textentry::piano(c, BAR_Y - kit::textentry::PIANO_H - 4, layer, held);
    c.mark(0, 0, N, N);
    bar(c, note, DIM, if shown { b"PLAY: connect   SELECT: hide   REC: back" } else { b"PLAY: connect   SELECT: show   REC: back" });
}

/// Something didn't work (why.rs): what happened, in up to three lines, then what to do, in up to two, and the keys.
#[inline(never)]
pub fn problem(c: &mut Canvas, title: &[u8], said: &[u8], todo: &[u8], note: &[u8], keys: &[u8]) {
    header(c, title, b"");
    c.card(WORK_X, TOP + 8, WORK_W, BAR_Y - TOP - 16, 14, false);
    c.shape(WORK_X + 14, TOP + 22, 8, 8, 4, RED, 16, 1);
    wrap(c, WORK_X + 30, TOP + 18, WORK_W - 42, said, 3, INK);
    wrap(c, WORK_X + 30, TOP + 70, WORK_W - 42, todo, 3, DIM);
    bar(c, note, BLUE, keys);
}

/// Facts, a label and a value a line (GLO: the network, the catalog, this picker).
#[inline(never)]
pub fn facts(c: &mut Canvas, rows: &[(&[u8], &[u8])]) {
    header(c, b"About", b"");
    c.card(WORK_X, TOP + 8, WORK_W, BAR_Y - TOP - 16, 14, false);
    for (k, (label, value)) in rows.iter().enumerate() {
        let y = TOP + 18 + k as i32 * 24;
        c.text(WORK_X + 12, y, Face::Small, label, DIM, 8);
        let mut cut = [0u8; 64];
        c.text(WORK_X + 86, y, Face::Small, fit(Face::Small, value, WORK_W - 98, &mut cut), INK, 8);
    }
    bar(c, b"", DIM, b"Press any key to go back");
}

/// A message, and what a key does next.
#[inline(never)]
pub fn message(c: &mut Canvas, title: &[u8], line: &[u8], line2: &[u8], colour: u16) {
    header(c, title, b"");
    c.card(WORK_X, WORK_Y, WORK_W, 96, 14, false);
    c.shape(WORK_X + 16, WORK_Y + 16, 8, 8, 4, colour, 16, 1);
    let mut cut = [0u8; 64];
    c.text(WORK_X + 32, WORK_Y + 12, Face::Small, fit(Face::Small, line, WORK_W - 48, &mut cut), INK, 8);
    let mut cut = [0u8; 64];
    c.text(WORK_X + 32, WORK_Y + 36, Face::Small, fit(Face::Small, line2, WORK_W - 48, &mut cut), DIM, 8);
    bar(c, b"", DIM, b"Press any key");
}

/// A firmware page's sound, for the strip under its badges (sound_strip).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sound {
    /// None to hear (or not any more).
    None,
    /// Coming: since this many ms (the bar's light runs along it).
    Loading(u32),
    /// Playing: this far through the clip, in percent.
    Playing(u32),
}

/// The sound strip of a firmware's page (right of its picture, under the badges): "Loading sound" with a light
/// running along a bar while the clip comes, then "Playing" with the bar filling as it plays. Drawn alone and marked,
/// so hw::send sends only it.
pub fn sound_strip(c: &mut Canvas, s: Sound) {
    let (x, y, h) = (116, 99, 12);
    let w = N - x - 6;
    c.mark(x, y, w, h);
    c.clear(x, y, w, h);
    let (label, colour): (&[u8], u16) = match s {
        Sound::None => return,
        Sound::Loading(_) => (b"Loading sound", DIM),
        Sound::Playing(_) => (b"Playing sound", GREEN),
    };
    let tw = text_w(Face::Small, label, 8);
    c.text(x, y, Face::Small, label, colour, 8);
    let (bx, by, bh) = (x + tw + 6, y + 4, 4);
    let bw = (x + w - bx).max(8);
    c.fill(bx, by, bw, bh, LINE);
    match s {
        Sound::Loading(ms) => {
            // A light 1/4 of the bar long, there and back every 1.2 s.
            let seg = bw / 4;
            let t = (ms % 1200) as i32;
            let at = if t < 600 { t } else { 1200 - t } * (bw - seg) / 600;
            c.fill(bx + at, by, seg, bh, BLUE);
        }
        Sound::Playing(pct) => c.fill(bx, by, bw * pct.min(100) as i32 / 100, bh, GREEN),
        Sound::None => {}
    }
}
