// SPDX-License-Identifier: MIT
//! The picker's directory: every firmware in the catalog, compact enough for RAM at 300 and more (about 80 bytes
//! each), made from the signed index pages as they come in (catalog.rs: each page checked, then condensed here), for
//! the home carousel's pages, search and the A–Z order. What only the detail page and an install need (the manifest's
//! hash, the full texts) is read again from the entry's page then. No hardware here: it builds on a computer, for the
//! host tests.
//!
//! A record: page, slot (u8 each), tags (u32), rank (u16), added (days, u16), category, flags (u8 each), image KiB
//! (u16), thumbnail bytes (u16), 4 bytes of the thumbnail's SHA-256, 4 of the installed app's, the app's KiB (u16),
//! then id, name, author (24 at most) and version (12 at most), each a length byte and its text: about 68 bytes, so
//! 600 fit in 41 KB.
use crate::catalog::{Entry, FLAG_NOT_UC25HQ80, MEDIA_PREVIEW, MEDIA_THUMB, TAGS};

/// Records at most.
pub const MOST: usize = 640;
const FIXED: usize = 26;

/// Record flags.
pub const NOT_THIS_CHIP: u8 = 1;
pub const HAS_THUMB: u8 = 2;
pub const HAS_PREVIEW: u8 = 4;
pub const STAFF_PICK: u8 = 8;
/// No picker slot is free next to it (or its footprint isn't reviewed): installing it removes the store (one screen says so).
pub const NO_PICKER_ROOM: u8 = 16;
/// Index entry flags bit 1: a staff pick (sloppy_catalog.py / build_full.py set it).
pub const FLAG_STAFF_PICK: u32 = 2;
/// Index entry flags bit 2: no picker slot is free next to it (sloppy_catalog.py picker_slot None).
pub const FLAG_NO_PICKER_ROOM: u32 = 4;
/// Index entry flags bit 3: the store stays beside it (store policy: footprint measured and its user data known clear of
/// the slots and keep sectors, a reviewed table). The picker shows nothing extra for it; its writes still decide.
pub const FLAG_STORE_VERIFIED: u32 = 8;

/// The registry's categories (index rev 5 byte 308), 1 first: for search and a firmware's page.
pub const CATEGORIES: [&[u8]; 7] = [b"Synths", b"Grooveboxes", b"Generative", b"Drums", b"Chords", b"Chiptune", b"Platform"];

pub struct Dir<'a> {
    buf: &'a mut [u8],
    used: usize,
    pub count: usize,
    at: [u16; MOST],
    /// Entries the catalog has that didn't fit (for the log).
    pub left_out: usize,
}

/// One record, read in place.
#[derive(Clone, Copy)]
pub struct Rec<'a> {
    pub page: u8,
    pub slot: u8,
    pub tags: u32,
    pub rank: u16,
    pub added_days: u16,
    pub category: u8,
    pub flags: u8,
    pub image_kib: u16,
    pub thumb_bytes: u16,
    pub thumb_sha: &'a [u8],
    pub app_sha: &'a [u8],
    pub app_bytes: u32,
    pub id: &'a [u8],
    pub name: &'a [u8],
    pub author: &'a [u8],
    pub version: &'a [u8],
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn lower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

/// Whether `hay` holds `needle`, letters in any case.
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w.iter().zip(needle).all(|(&a, &b)| lower(a) == lower(b)))
}

/// Name order: letters in any case, then by length.
fn before(a: &[u8], b: &[u8]) -> bool {
    for (&x, &y) in a.iter().zip(b) {
        if lower(x) != lower(y) {
            return lower(x) < lower(y);
        }
    }
    a.len() < b.len()
}

impl<'a> Dir<'a> {
    pub fn new(buf: &'a mut [u8]) -> Dir<'a> {
        Dir { buf, used: 0, count: 0, at: [0; MOST], left_out: 0 }
    }

    /// Where it is now, to go back to (a page that turns out not to be the one signed).
    pub fn mark(&self) -> (usize, usize, usize) {
        (self.count, self.used, self.left_out)
    }

    pub fn undo(&mut self, m: (usize, usize, usize)) {
        (self.count, self.used, self.left_out) = m;
    }

    /// The entry from page `page`, slot `slot`, added: false if there's no room.
    #[inline(never)]
    pub fn add(&mut self, e: &Entry, page: u8, slot: u8, staff_pick: bool) -> bool {
        let texts = [e.id, e.name, &e.author[..e.author.len().min(24)], &e.version[..e.version.len().min(12)]];
        let n = FIXED + texts.iter().map(|t| 1 + t.len().min(255)).sum::<usize>();
        if self.count == MOST || self.used + n > self.buf.len() || self.used > u16::MAX as usize {
            self.left_out += 1;
            return false;
        }
        let r = &mut self.buf[self.used..self.used + n];
        r[0] = page;
        r[1] = slot;
        r[2..6].copy_from_slice(&e.tags.to_le_bytes());
        r[6..8].copy_from_slice(&e.rank.to_le_bytes());
        r[8..10].copy_from_slice(&((e.added / 86_400).min(u16::MAX as u32) as u16).to_le_bytes());
        r[10] = e.category;
        let mut flags = 0;
        if e.flags & FLAG_NOT_UC25HQ80 != 0 {
            flags |= NOT_THIS_CHIP;
        }
        if e.media & MEDIA_THUMB != 0 && e.thumb_bytes != 0 && e.thumb_bytes <= u32::from(u16::MAX) {
            flags |= HAS_THUMB;
        }
        if e.media & MEDIA_PREVIEW != 0 {
            flags |= HAS_PREVIEW;
        }
        if e.flags & FLAG_NO_PICKER_ROOM != 0 {
            flags |= NO_PICKER_ROOM;
        }
        if staff_pick || e.flags & FLAG_STAFF_PICK != 0 {
            flags |= STAFF_PICK;
        }
        r[11] = flags;
        r[12..14].copy_from_slice(&((e.image_bytes / 1024).min(u16::MAX as u32) as u16).to_le_bytes());
        r[14..16].copy_from_slice(&(e.thumb_bytes.min(u32::from(u16::MAX)) as u16).to_le_bytes());
        r[16..20].copy_from_slice(&e.thumb_sha256[..4]);
        r[20..24].copy_from_slice(&e.app_sha256[..4]);
        // In KiB: the app area is whole sectors (0x8F000 on all so far).
        r[24..26].copy_from_slice(&((e.app_bytes / 1024).min(u16::MAX as u32) as u16).to_le_bytes());
        let mut o = FIXED;
        for t in texts {
            let t = &t[..t.len().min(255)];
            r[o] = t.len() as u8;
            r[o + 1..o + 1 + t.len()].copy_from_slice(t);
            o += 1 + t.len();
        }
        self.at[self.count] = self.used as u16;
        self.count += 1;
        self.used += n;
        true
    }

    pub fn bytes_used(&self) -> usize {
        self.used
    }

    #[inline(never)]
    pub fn get(&self, i: usize) -> Rec<'_> {
        let r = &self.buf[usize::from(self.at[i])..];
        let mut o = FIXED;
        let mut text = || {
            let n = usize::from(r[o]);
            let t = &r[o + 1..o + 1 + n];
            o += 1 + n;
            t
        };
        let (id, name, author, version) = (text(), text(), text(), text());
        Rec {
            page: r[0],
            slot: r[1],
            tags: le32(r, 2),
            rank: le16(r, 6),
            added_days: le16(r, 8),
            category: r[10],
            flags: r[11],
            image_kib: le16(r, 12),
            thumb_bytes: le16(r, 14),
            thumb_sha: &r[16..20],
            app_sha: &r[20..24],
            app_bytes: u32::from(le16(r, 24)) * 1024,
            id,
            name,
            author,
            version,
        }
    }

    /// The record with this id.
    #[inline(never)]
    pub fn find(&self, id: &[u8]) -> Option<usize> {
        (0..self.count).find(|&i| self.get(i).id == id)
    }

    /// Records matching the query (in name, author, a tag's or the category's name), best first: those whose name
    /// starts with it, then the rest, each by popularity. Into out: how many.
    #[inline(never)]
    pub fn search(&self, q: &[u8], out: &mut [u16]) -> usize {
        let q = trim(q);
        let mut n = 0;
        for pass in 0..2 {
            for i in 0..self.count {
                let r = self.get(i);
                let starts = r.name.len() >= q.len() && r.name.iter().zip(q).all(|(&a, &b)| lower(a) == lower(b));
                let hit = r.image_kib != 0
                    && (starts
                    || contains(r.name, q)
                    || contains(r.author, q)
                    || contains(r.id, q)
                    || TAGS.iter().enumerate().any(|(t, name)| r.tags >> t & 1 != 0 && contains(name, q))
                    || (1..=CATEGORIES.len()).any(|c| usize::from(r.category) == c && contains(CATEGORIES[c - 1], q)));
                if hit && (pass == 0) == starts && n < out.len() {
                    out[n] = i as u16;
                    n += 1;
                }
            }
        }
        // Within each pass, by popularity (ranked first).
        let split = (0..n).find(|&k| {
            let r = self.get(usize::from(out[k]));
            !(r.name.len() >= q.len() && r.name.iter().zip(q).all(|(&a, &b)| lower(a) == lower(b)))
        });
        let split = split.unwrap_or(n);
        self.sort_by(&mut out[..split], |r| rank_key(&r));
        self.sort_by(&mut out[split..n], |r| rank_key(&r));
        n
    }

    /// Sorts records by key, smallest first (insertion sort: a few hundred at most, once per screen).
    pub fn sort_by(&self, idx: &mut [u16], key: impl Fn(Rec) -> u32) {
        for j in 1..idx.len() {
            let mut k = j;
            while k > 0 && key(self.get(usize::from(idx[k]))) < key(self.get(usize::from(idx[k - 1]))) {
                idx.swap(k, k - 1);
                k -= 1;
            }
        }
    }

    /// All records by name, A to Z: how many.
    #[inline(never)]
    pub fn a_to_z(&self, out: &mut [u16]) -> usize {
        let n = self.count.min(out.len());
        for (i, o) in out.iter_mut().take(n).enumerate() {
            *o = i as u16;
        }
        for j in 1..n {
            let mut k = j;
            while k > 0 && before(self.get(usize::from(out[k])).name, self.get(usize::from(out[k - 1])).name) {
                out.swap(k, k - 1);
                k -= 1;
            }
        }
        n
    }

    /// In an A–Z list, the first record after `at` (dir 1) or before it (-1) whose name starts with another letter.
    #[inline(never)]
    pub fn letter_jump(&self, az: &[u16], at: usize, dir: i32) -> usize {
        if az.is_empty() {
            return 0;
        }
        let first = |k: usize| self.get(usize::from(az[k])).name.first().map_or(0, |&c| lower(c));
        let here = first(at.min(az.len() - 1));
        if dir > 0 {
            (at + 1..az.len()).find(|&k| first(k) != here).unwrap_or(az.len() - 1)
        } else {
            // Back to the start of the letter before: its first record.
            let mut k = at;
            while k > 0 && first(k - 1) == here {
                k -= 1;
            }
            if k == 0 {
                return 0;
            }
            let prev = first(k - 1);
            k -= 1;
            while k > 0 && first(k - 1) == prev {
                k -= 1;
            }
            k
        }
    }
}

fn rank_key(r: &Rec) -> u32 {
    if r.rank == 0 { u32::MAX } else { u32::from(r.rank) }
}

pub fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' '] = s {
        s = rest;
    }
    s
}

/// A page of the home carousel: what it shows, in its order.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cat {
    /// The most played or starred (the best TOP of them).
    Popular,
    /// The newest TOP.
    New,
    /// All with tag bit n (catalog TAGS), most popular first.
    Tag(u8),
    /// All of them, by name.
    AToZ,
    /// What's on this FM-1 and what was before (picker.rs makes it: it needs the unit).
    Library,
}

/// Popular and New show this many.
pub const TOP: usize = 30;

/// The carousel's pages, in order (PRESET and OCT-/OCT+ go through them, round). The tag pages are the best filled
/// genres of the catalog (serve-full 2026-12-03, 424 firmwares: Synth 272, Sequencer 169, Ambient 129, Groovebox
/// 106, Drums 99, Generative 89; Retro and Experimental are bigger but say little to a beginner).
pub const CATS: [Cat; 10] = [Cat::Popular, Cat::New, Cat::Tag(1), Cat::Tag(0), Cat::Tag(2), Cat::Tag(6), Cat::Tag(7), Cat::Tag(3),
    Cat::AToZ, Cat::Library];

impl Cat {
    pub fn title(self) -> &'static [u8] {
        match self {
            Cat::Popular => b"Popular",
            Cat::New => b"New",
            Cat::Tag(0) => b"Synths",
            Cat::Tag(1) => b"Drums",
            Cat::Tag(2) => b"Grooveboxes",
            Cat::Tag(3) => b"Generative",
            Cat::Tag(6) => b"Sequencers",
            Cat::Tag(t) => TAGS.get(usize::from(t)).copied().unwrap_or(b"Other"),
            Cat::AToZ => b"A-Z",
            Cat::Library => b"My Library",
        }
    }
}

impl Dir<'_> {
    /// A carousel page's records into out, in its order: how many (Library: none, picker.rs makes it).
    #[inline(never)]
    pub fn cat(&self, c: Cat, out: &mut [u16]) -> usize {
        let most = match c {
            Cat::AToZ => return self.a_to_z(out),
            Cat::Library => return 0,
            Cat::Popular | Cat::New => TOP.min(out.len()),
            Cat::Tag(_) => out.len(),
        };
        let key = |r: &Rec| match c {
            Cat::New => u32::from(u16::MAX - r.added_days),
            _ => rank_key(r),
        };
        let mut k = 0;
        // All that belong, the best `most` of them in order (a running top list: the directory comes most popular
        // first, so for the popular orders each one goes in at the end).
        for i in 0..self.count {
            let r = self.get(i);
            let belongs = match c {
                Cat::Popular => r.rank != 0,
                Cat::New => r.added_days != 0,
                Cat::Tag(t) => r.tags >> t & 1 != 0,
                _ => false,
            };
            if !belongs {
                continue;
            }
            let mine = key(&r);
            if k < most {
                out[k] = i as u16;
                k += 1;
            } else if mine < key(&self.get(usize::from(out[most - 1]))) {
                out[most - 1] = i as u16;
            } else {
                continue;
            }
            let mut j = k - 1;
            while j > 0 && key(&self.get(usize::from(out[j]))) < key(&self.get(usize::from(out[j - 1]))) {
                out.swap(j, j - 1);
                j -= 1;
            }
        }
        k
    }
}
