// SPDX-License-Identifier: MIT
//! The picker itself: its settings, joining, the catalog, the screens and their keys, installing. Everything it does
//! with hardware goes through `crate::hw` (main.rs for the unit; tests/sloppy_demo_host.rs simulates one, keys from a
//! script, so the demo recording runs this very code).
use crate::catalog::{self, Index, Info, Manifest, SECTOR};
use crate::dir::{self, Dir};
use crate::hw::{self, Unit, hal_delay_us, log, ms};
use crate::install::{self, Install, Nor, Stats};
use crate::netstack::{Lease, Net, Storage};
use crate::why::{self, Heard, Why};
use crate::wire;
use crate::screens::{self, Fit, Line, View};
use crate::lights::{self, Screen};
use crate::{config, history, relocate, rollout, selfinstall, sha256, sig, DRY};
use crate::preview;
use kit::canvas::{BLUE, Canvas, DIM, GREEN, ORANGE, RED};
use kit::keys::{self, Keys};
use kit::log::Hex;
use kit::textentry;

const MANIFEST_MOST: usize = 8 * 1024;
const POLL_US: u32 = 10_000;
const HOLD_MS: u32 = 1000;
/// While a preview plays, the page's loop comes round this often (a half buffer is 14.5 ms).
const PLAYING_POLL_US: u32 = 2_000;

/// The manifest and an install's three sectors; an index page while the catalog loads or an install finds its entry;
/// while browsing, thumbnails.
const ARENA: usize = MANIFEST_MOST + 3 * SECTOR;
/// A thumbnail's slot (sloppy_catalog.py keeps them under it).
pub const THUMB_MOST: usize = 4096;
const ARENA_THUMBS: usize = ARENA / THUMB_MOST;
/// More thumbnail slots in the high rows, past the directory (a preview leaves them: a page's own picture moves there).
pub const HIGH_THUMBS: usize = 2;
const THUMBS: usize = ARENA_THUMBS + HIGH_THUMBS;
const INFO_MOST: usize = 1024;

pub struct Bufs {
    pub record: [u8; config::SIZE],
    /// The record came in RAM (a loader's, the web installer's): it wins over the kept network.
    pub from_ram: bool,
    arena: [u8; ARENA],
    fits: [Fit; dir::MOST],
    /// A firmware's signed credits (`<id>.inf`), for its page.
    info: [u8; INFO_MOST],
    info_len: usize,
}

/// Which record each thumbnail slot holds (u16::MAX: none), its length, and when it was last wanted.
#[derive(Clone, Copy)]
struct Slot {
    rec: u16,
    len: u16,
    used: u32,
}

const NO_SLOT: Slot = Slot { rec: u16::MAX, len: 0, used: 0 };
/// This picker's version, for the About screen.
const VERSION: &[u8] = b"SloppyLoops picker 0.16";
const VERSION_SHORT: &[u8] = b"0.16";
/// This picker's version as the catalog's picker-fm1.sig counts them (0.9: 9): a higher one there is an update.
pub const VERSION_NUM: u32 = 16;
/// A test build that never confirms itself: after its first screen it restarts as a crash would leave the unit to be
/// switched on again (SLOPPY_NOCONFIRM=1: the trial start's fall back tested on a unit with nobody at it).
const NOCONFIRM: bool = cfg!(sloppy_noconfirm);
/// A test build (SLOPPY_TESTKEYS=1: installs for real, takes a key script).
const TESTKEYS: bool = cfg!(sloppy_testkeys);
/// KNOB 1 (kit::keys numbers the FM-1's encoders SELECT, ALGO, K1..K4, PRESET).
const ENC_K1: usize = 2;
/// A list's top line while pages are still coming.
const LOADING: &[u8] = b"Loading the rest of the catalog...";
const EMPTY: u16 = u16::MAX - 2;

fn arena_sectors(arena: &mut [u8; ARENA]) -> Option<(&mut [u8], &mut [u8; SECTOR], &mut [u8; SECTOR], &mut [u8; SECTOR])> {
    let (manifest, rest) = arena.split_at_mut(MANIFEST_MOST);
    let (a, rest) = rest.split_at_mut(SECTOR);
    let (b, c) = rest.split_at_mut(SECTOR);
    Some((manifest, a.try_into().ok()?, b.try_into().ok()?, c.try_into().ok()?))
}


/// Where thumbnail slot k is: the arena's first, then the high rows'.
fn slot_bytes(b: &mut Bufs, k: usize) -> &mut [u8] {
    if k < ARENA_THUMBS {
        &mut b.arena[k * THUMB_MOST..(k + 1) * THUMB_MOST]
    } else {
        let at = hw::high_thumbs() + (k - ARENA_THUMBS) * THUMB_MOST;
        // Safety: the high rows past the directory, THUMB_MOST each, the picker's alone (it never returns).
        unsafe { core::slice::from_raw_parts_mut(at as *mut u8, THUMB_MOST) }
    }
}

fn slot_view(b: &Bufs, k: usize, len: usize) -> &[u8] {
    if k < ARENA_THUMBS {
        &b.arena[k * THUMB_MOST..k * THUMB_MOST + len]
    } else {
        // Safety: as slot_bytes.
        unsafe { core::slice::from_raw_parts((hw::high_thumbs() + (k - ARENA_THUMBS) * THUMB_MOST) as *const u8, len) }
    }
}


// ---- the picker ----

struct Picker<'a> {
    canvas: &'static mut Canvas,
    keys: Keys,
    net: Net<'a>,
    link: hw::Link,
    b: &'static mut Bufs,
    dir: Dir<'static>,
    /// The index URL up to its last `/`: where the pages, manifests, credits, thumbnails and images are.
    base: Line,
    /// The index's own name (index.sig): read whole when there are no pages.
    index_url: Line,
    /// Pages the catalog came in (0: one whole index).
    pages: u16,
    /// Pages in the directory so far: page 0 before the home screen, the rest between frames.
    loaded: u16,
    /// Rev 6: the signed head's SHA-256 of each page (`hashed`): pages need no signature check of their own.
    hashed: bool,
    page_sha: [[u8; 32]; catalog::PAGES_MOST],
    /// A page came since the screen's lists were made.
    grew: bool,
    /// HOME pressed somewhere: every screen goes back until home.
    go_home: bool,
    /// A firmware page's description scrolled this many lines (SELECT or KNOB 1).
    scroll: usize,
    /// For the About screen (GLO): the network's name and the address it gave, the catalog's serial.
    ssid: Line,
    ip: u32,
    serial: u32,
    /// A metric kept for the next idle moment (metric(), later).
    pending_metric: Line,
    install_t0: u32,
    /// The history from the keep sector after the kept copy (history.rs: what was installed, newest first; valid =
    /// welcomed), and that copy: its base and size (none kept: nothing remembered).
    hist: [u8; history::BYTES],
    kept: Option<(u32, u32)>,
    /// The settings a copy kept now starts with (the network that works and the catalog), for an update from Settings.
    keep_rec: [u8; config::SIZE],
    /// Started to be kept (install=1: the web installer's settings): not kept yet before a firmware install, it is kept
    /// first (keep_before_install).
    want_keep: bool,
    /// The last install's clean-start erases, and its summary (test builds show it before the restart).
    cleaned: u32,
    summary: Line,
    /// The app area's SHA-256 (find_installed): its first 4 bytes for the lengths seen, and its state every 64 KiB.
    app_hashes: [(u32, [u8; 4]); 8],
    hashes_kept: usize,
    snaps: [sha256::Sha256; 10],
    snapped: usize,
    /// When the last key or turn came (background pages wait for a second without one).
    last_input: u32,
    /// The list last drawn (a hash of its texts and records, its focus), and a thumbnail that came for it since.
    list_drawn: Option<(u32, usize)>,
    thumb_came: Option<usize>,
    jedec: u32,
    chip_key: u16,
    thumbs: [Slot; THUMBS],
    tick: u32,
    /// Thumbnails found held, and fetched.
    thumb_hits: u32,
    thumb_fetches: u32,
    /// When the input being answered came (keys.rs's clock: ms()), for the log's key-to-screen times.
    key_at: Option<u32>,
    /// Clean start chosen on a firmware's page (install.rs `clean`).
    clean: bool,
    /// The page's sound, as its strip shows it, and when the strip was last drawn.
    sound: screens::Sound,
    sound_drawn: u32,
    /// Thumbnails whose download failed (the network: not the file) and when: asked again after THUMB_RETRY_MS, never
    /// in a loop.
    thumb_failed: [(u16, u32); 4],
    thumb_failed_k: usize,
}

/// A thumbnail whose download failed is asked again this long after.
const THUMB_RETRY_MS: u32 = 2000;

/// Why one firmware couldn't be checked or installed: words for the screen, a number for the log.
struct Failed(&'static [u8], u32);

/// The firmware being installed, its texts copied out of its index page (the arena is needed for the rest).
struct Chosen {
    id: Line,
    name: Line,
    version: Line,
    manifest_sha: [u8; 32],
}

fn show(c: &mut Canvas) {
    hw::show(c);
}

/// The buttons that do something on this screen, lit (lights.rs; the key scan shows them).
fn light(s: Screen) {
    kit::leds::show(lights::of(s));
}

/// A body fetched whole into buf: its length.
fn fetch_into(net: &mut Net, link: &mut hw::Link, url: &[u8], buf: &mut [u8]) -> Result<usize, Failed> {
    fetch_into_or_key(net, link, url, buf, false)
}

/// A fetch stopped for a key or a turn (`for_keys`): a thumbnail's, which never keeps the screen from answering.
const STOPPED: u32 = 3009;

fn fetch_into_or_key(net: &mut Net, link: &mut hw::Link, url: &[u8], buf: &mut [u8], for_keys: bool) -> Result<usize, Failed> {
    let t0 = ms();
    let r = fetch_into_timed(net, link, url, buf, for_keys);
    log!("GET ", r.as_ref().map_or(0, |&n| n), " B ", ms().wrapping_sub(t0), " ms", if net.last_reused { " kept" } else { " new" });
    r
}

fn fetch_into_timed(net: &mut Net, link: &mut hw::Link, url: &[u8], buf: &mut [u8], for_keys: bool) -> Result<usize, Failed> {
    let mut n = 0;
    let (mut over, mut key, mut html) = (false, false, false);
    let r = net.get(link, url, &mut |b| {
        if for_keys && hw::pending() {
            key = true;
            return false;
        }
        // A web page where a catalog file should be (none starts with '<'): a WiFi's sign-in page in the way.
        if n == 0 && b.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'<') {
            html = true;
            return false;
        }
        if n + b.len() > buf.len() {
            over = true;
            return false;
        }
        buf[n..n + b.len()].copy_from_slice(b);
        n += b.len();
        true
    });
    match r {
        Ok(_) => Ok(n),
        Err(_) if over => Err(Failed(b"This firmware's files don't match", 3001)),
        Err(_) if key => Err(Failed(b"", STOPPED)),
        Err(_) if html => Err(Failed(b"A web page came instead", why::HTML_CODE)),
        Err(e) => Err(Failed(b"The download stopped", e.code())),
    }
}

/// What the screens read: the directory, how each record fits this unit, the thumbnails held.
struct Viewer<'v> {
    dir: &'v Dir<'static>,
    b: &'v Bufs,
    thumbs: &'v [Slot; THUMBS],
}

impl View for Viewer<'_> {
    fn rec(&self, i: usize) -> dir::Rec<'_> {
        self.dir.get(i)
    }

    fn fit(&self, i: usize) -> Fit {
        self.b.fits[i]
    }

    fn thumb(&self, i: usize) -> Option<&[u8]> {
        let k = self.thumbs.iter().position(|t| usize::from(t.rec) == i)?;
        let len = usize::from(self.thumbs[k].len);
        (len != 0).then(|| slot_view(self.b, k, len))
    }

    fn loading(&self, i: usize) -> bool {
        // (One that came and didn't check is held as none: not coming.)
        self.dir.get(i).flags & dir::HAS_THUMB != 0 && !self.thumbs.iter().any(|t| usize::from(t.rec) == i)
    }
}

/// The steps along a list, from SELECT and OCT-/OCT+ (PREV/NEXT). Every detent counts (several, from a turn during a
/// drawing or a download), and a fast spin (3 or more since the last look) goes twice as far.
fn along(k: &Keys) -> i32 {
    fast(k.turned[keys::ENC_SELECT]) + i32::from(k.buttons_pressed & keys::NEXT != 0) - i32::from(k.buttons_pressed & keys::PREV != 0)
}

fn fast(t: i8) -> i32 {
    if t.abs() >= 3 { 2 * i32::from(t) } else { i32::from(t) }
}

/// What of home to draw, when `now` changed too and `part` was waiting (`dirty`): the least that covers both. A step
/// (Focus) covers its pictures and words; a new page (Page) all but the keys; All all.
fn step_part(part: screens::Part, dirty: bool, now: screens::Part) -> screens::Part {
    use screens::Part::*;
    match (part, now) {
        (_, _) if !dirty => now,
        (All, _) | (_, All) => All,
        (Page, _) | (_, Page) => Page,
        // A step waiting: it draws every picture there is again, and its words from the first focus.
        (Focus(p), _) => Focus(p),
        (Tile(_), Focus(p)) => Focus(p),
        (Tile(a), Tile(b)) if a == b => Tile(a),
        _ => Page,
    }
}

impl Picker<'_> {
    /// The keys, and when the oldest of what they say came.
    fn scan(&mut self) {
        if let Some(t) = hw::scan(&mut self.keys) {
            self.key_at = Some(t);
            self.last_input = ms();
        }
    }

    /// The screen sent: the log says how long since the key it answers.
    fn sent(&mut self, what: &str) {
        hw::send(self.canvas);
        if let Some(t) = self.key_at.take() {
            log!(what, ": key to screen ", ms().wrapping_sub(t), " ms");
        }
    }

    fn url(&self, name: &[u8], ext: &[u8]) -> Line {
        let mut l = Line::new();
        if name.starts_with(b"http://") {
            l.put(name);
        } else {
            l.put(self.base.text()).put(name).put(ext);
        }
        l
    }

    fn page_url(&self, page: u16) -> Line {
        if self.pages == 0 {
            let mut l = Line::new();
            l.put(self.index_url.text());
            return l;
        }
        let mut name = Line::new();
        name.put(b"index-p").number(u32::from(page));
        self.url(name.text(), b".sig")
    }

    // ---- the catalog ----

    /// The catalog's start: its signed head (rev 6: catalog.sig, one signature check for all of it) if it has one, and
    /// page 0 (the most popular) into the directory; the other pages come between frames (load_more). Without a head,
    /// each page's own signature (rev 5), or the one index.
    fn load_catalog(&mut self) -> Result<(), Failed> {
        let t0 = ms();
        self.forget_arena_thumbs();
        let head = self.url(b"catalog", b".sig");
        if let Ok(n) = fetch_into(&mut self.net, &mut self.link, head.text(), &mut self.b.info) {
            let h = catalog::open(&self.b.info[..n], sig::keys(), sig::verify)
                .and_then(catalog::Head::parse)
                .map_err(|e| Failed(b"The firmware list didn't load right", 3210 + e as u32))?;
            self.pages = h.pages;
            for p in 0..h.pages {
                self.page_sha[usize::from(p)].copy_from_slice(h.page_sha256(p));
            }
            self.hashed = true;
            self.serial = h.serial;
            log!("catalog: head, serial ", h.serial, ", ", h.pages, " pages, checked in ", ms().wrapping_sub(t0), " ms");
            self.load_page_hashed(0)?;
        } else {
            // Paged? The first page says how many there are.
            let p0 = self.page_url_n(0);
            self.pages = match fetch_into(&mut self.net, &mut self.link, p0.text(), &mut self.b.arena) {
                Ok(n) => self.add_page(n, 0)?,
                Err(_) => {
                    // Not paged: the one index.
                    let mut u = Line::new();
                    u.put(self.index_url.text());
                    let n = fetch_into(&mut self.net, &mut self.link, u.text(), &mut self.b.arena)?;
                    self.add_page(n, 0)?;
                    0
                }
            };
        }
        self.loaded = 1;
        log!("catalog: page 0 of ", self.pages.max(1), ", ", self.dir.count, " firmwares, in ", ms().wrapping_sub(t0), " ms");
        Ok(())
    }

    /// The next page, if any are left: true if one came (or failed: then no more are asked).
    fn load_more(&mut self) -> bool {
        // Not while someone is browsing: a page takes ~30 ms, and a key meanwhile would wait for it.
        if self.loaded >= self.pages || ms().wrapping_sub(self.last_input) < 1000 {
            return false;
        }
        let (t0, p, from) = (ms(), self.loaded, self.dir.count);
        let r = if self.hashed {
            self.load_page_hashed(p).map(|_| p + 1)
        } else {
            let url = self.page_url(p);
            fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.arena).and_then(|n| self.add_page(n, p))
        };
        match r {
            Ok(_) => {
                self.loaded += 1;
                self.find_installed(from);
                log!("catalog: page ", p, " in ", ms().wrapping_sub(t0), " ms, ", self.dir.count, " firmwares, ", self.dir.left_out,
                    " left out; directory ", self.dir.bytes_used(), " of ", hw::DIR_BYTES, " B");
            }
            Err(Failed(_, code)) => {
                log!("catalog: page ", p, " failed ", code, ": the rest left out");
                self.pages = self.loaded;
            }
        }
        self.grew = true;
        true
    }

    /// Whether pages are still to come.
    fn loading(&self) -> bool {
        self.loaded < self.pages
    }

    fn page_url_n(&self, page: u16) -> Line {
        let mut name = Line::new();
        name.put(b"index-p").number(u32::from(page));
        self.url(name.text(), b".sig")
    }

    /// Page p streamed into the directory an entry at a time (no buffer of its size: the arena keeps its thumbnails),
    /// hashed as it comes; taken back out unless its SHA-256 is the head's and it's the page it says.
    fn load_page_hashed(&mut self, p: u16) -> Result<(), Failed> {
        let url = self.page_url_n(p);
        let mark = self.dir.mark();
        let mut h = sha256::Sha256::new();
        let mut head = [0u8; catalog::SIGNED_HEAD + 32];
        let mut rec = [0u8; catalog::INDEX_ENTRY];
        let (mut seen, mut fill, mut k, mut bad) = (0usize, 0usize, 0usize, false);
        let dir = &mut self.dir;
        let r = self.net.get(&mut self.link, url.text(), &mut |mut b: &[u8]| {
            h.update(b);
            while !b.is_empty() {
                if seen < head.len() {
                    let n = (head.len() - seen).min(b.len());
                    head[seen..seen + n].copy_from_slice(&b[..n]);
                    seen += n;
                    b = &b[n..];
                    continue;
                }
                let n = (rec.len() - fill).min(b.len());
                rec[fill..fill + n].copy_from_slice(&b[..n]);
                (fill, b) = (fill + n, &b[n..]);
                if fill == rec.len() {
                    fill = 0;
                    let e = catalog::entry_of(&rec);
                    bad |= !catalog::id_ok(e.id) || k >= 255;
                    if !bad {
                        dir.add(&e, p as u8, k as u8, false);
                    }
                    k += 1;
                }
            }
            true
        });
        let body = &head[catalog::SIGNED_HEAD..];
        let ok = r.is_ok()
            && h.finish()[..] == self.page_sha[usize::from(p)]
            && !bad
            && fill == 0
            && &head[..8] == catalog::SIGNED_MAGIC
            && &body[..8] == catalog::INDEX_MAGIC
            && usize::from(u16::from_le_bytes([body[10], body[11]])) == k
            && u16::from_le_bytes([body[24], body[25]]) == p;
        if !ok {
            self.dir.undo(mark);
            return Err(Failed(b"The firmware list didn't load right", 3205));
        }
        Ok(())
    }

    /// The page just fetched (n bytes in the arena): checked and added. Its count of pages.
    fn add_page(&mut self, n: usize, expect: u16) -> Result<u16, Failed> {
        let ix = catalog::open(&self.b.arena[..n], sig::keys(), sig::verify)
            .and_then(Index::parse)
            .map_err(|e| Failed(b"The firmware list didn't load right", 3200 + e as u32))?;
        if ix.page != expect {
            return Err(Failed(b"The firmware list didn't load right", 3201));
        }
        for k in 0..ix.count {
            self.dir.add(&ix.entry(k), ix.page as u8, k as u8, false);
        }
        Ok(ix.pages)
    }

    /// What's on the unit: the app area hashed for each length the directory names, matched with each record's hash;
    /// and which records this unit's chip can't take.
    fn find_installed(&mut self, from: usize) {
        for i in from..self.dir.count {
            let r = self.dir.get(i);
            let refused = r.flags & dir::NOT_THIS_CHIP != 0 && self.jedec == catalog::JEDEC_UC25HQ80;
            self.b.fits[i] = fit_of(refused, r.flags);
            let (len, sha) = (r.app_bytes, [r.app_sha[0], r.app_sha[1], r.app_sha[2], r.app_sha[3]]);
            if len == 0 || len > install::APP_END_MOST - install::APP_AT {
                continue;
            }
            if self.app_sha4(len) == Some(sha) {
                self.b.fits[i] = Fit::Installed;
            }
        }
    }

    /// The first 4 bytes of the SHA-256 of `len` bytes of the app area from 0x4000. Each length once (kept), and
    /// from the hash's state kept every 64 KiB (the first length reads up to it, the rest at most 64 KiB more): a
    /// page with another app length cost two whole hashes before (v10 on the unit: pages of 650-800 ms).
    fn app_sha4(&mut self, len: u32) -> Option<[u8; 4]> {
        if let Some(&(_, h)) = self.app_hashes.iter().find(|x| x.0 == len) {
            return Some(h);
        }
        const STEP: u32 = 64 * 1024;
        let k = (len / STEP) as usize;
        let buf = &mut self.b.info;
        // The states up to the one at k * 64 KiB.
        while self.snapped <= k {
            let at = self.snapped as u32 * STEP;
            if self.snapped == 0 {
                self.snaps[0] = sha256::Sha256::new();
            } else {
                let mut h = self.snaps[self.snapped - 1].clone();
                let mut p = at - STEP;
                while p < at {
                    if !Unit.read(install::APP_AT + p, &mut buf[..]) {
                        return None;
                    }
                    h.update(&buf[..]);
                    p += buf.len() as u32;
                    feed();
                }
                self.snaps[self.snapped] = h;
            }
            self.snapped += 1;
        }
        let mut h = self.snaps[k].clone();
        let mut p = k as u32 * STEP;
        while p < len {
            let n = (buf.len() as u32).min(len - p) as usize;
            if !Unit.read(install::APP_AT + p, &mut buf[..n]) {
                return None;
            }
            h.update(&buf[..n]);
            p += n as u32;
            feed();
        }
        let d = h.finish();
        let sha = [d[0], d[1], d[2], d[3]];
        self.app_hashes[self.hashes_kept % self.app_hashes.len()] = (len, sha);
        self.hashes_kept += 1;
        Some(sha)
    }

    // ---- thumbnails ----

    fn forget_arena_thumbs(&mut self) {
        for t in self.thumbs.iter_mut().take(ARENA_THUMBS) {
            *t = NO_SLOT;
        }
    }

    /// Fetches record i's thumbnail into the slot least lately wanted that isn't one of `keep` (the others on screen),
    /// if it has one and it isn't here: true if it came (or came wrong: a file that doesn't check is kept as none, not
    /// asked again while it's held, and drawn as a firmware with no picture). A download that failed (the network)
    /// keeps nothing and is asked again THUMB_RETRY_MS later, so a picture on screen still loading always comes in the
    /// end. None free: nothing, so the screen's thumbnails never push each other out (2026-12-03: a home screen
    /// wanting more than the slots fetched three of them round and round, and the keys starved).
    fn load_thumb(&mut self, i: usize, keep: &[u16]) -> bool {
        self.tick += 1;
        if let Some(k) = self.thumbs.iter().position(|t| usize::from(t.rec) == i) {
            self.thumbs[k].used = self.tick;
            self.thumb_hits += 1;
            return false;
        }
        let r = self.dir.get(i);
        if r.flags & dir::HAS_THUMB == 0 || usize::from(r.thumb_bytes) > THUMB_MOST {
            return false;
        }
        let (want, sha4) = (usize::from(r.thumb_bytes), {
            let mut s = [0u8; 4];
            s.copy_from_slice(r.thumb_sha);
            s
        });
        if self.thumb_failed.iter().any(|&(f, t)| usize::from(f) == i && ms().wrapping_sub(t) < THUMB_RETRY_MS) {
            return false;
        }
        let url = self.url(r.id, b".qoi");
        let Some(k) = (0..THUMBS).filter(|&k| !keep.contains(&self.thumbs[k].rec)).min_by_key(|&k| self.thumbs[k].used) else {
            return false;
        };
        self.thumb_fetches += 1;
        // Finished even if a key comes meanwhile (4 KB: ~10 ms), so the connection is kept: stopping one closed it,
        // and the next request paid a new connection (v9 on the unit: "GET 0 B 11 ms new" after every key).
        let t0 = ms();
        let got = fetch_into_or_key(&mut self.net, &mut self.link, url.text(), slot_bytes(self.b, k), false);
        if got.as_ref().is_err_and(|f| f.1 == STOPPED) {
            // Stopped for a key: asked again later (the slot's old picture is gone: partly written over).
            self.thumbs[k] = NO_SLOT;
            return false;
        }
        if got.as_ref().is_err_and(|f| f.1 != 3001) {
            // The download failed: nothing kept, asked again in a while.
            self.thumbs[k] = NO_SLOT;
            self.thumb_failed[self.thumb_failed_k % self.thumb_failed.len()] = (i as u16, ms());
            self.thumb_failed_k += 1;
            log!("thumbnail ", r.id, ": failed, again in ", THUMB_RETRY_MS, " ms");
            return false;
        }
        // Kept only whole and as the index signed it (its hash's first 4 bytes: a picture, the decoder bounds-checked);
        // otherwise "none", not asked again.
        let ok = got.as_ref().is_ok_and(|&n| n == want && sha256::sha256(&slot_view(self.b, k, n))[..4] == sha4);
        self.thumbs[k] = Slot { rec: i as u16, len: if ok { want as u16 } else { 0 }, used: self.tick };
        log!("thumb ", r.id, ": ", if ok { "came" } else { "doesn't check" }, " in ", ms().wrapping_sub(t0), " ms");
        true
    }

    /// The next thumbnail wanted of these (in order: the focused ones first), fetched: true if one was. At most as many
    /// as the slots hold (the rest are drawn as placeholders), each kept while wanted. Never while input waits: a fetch
    /// stops for a key or a turn, and the next isn't started.
    fn prefetch(&mut self, wanted: &[u16]) -> Option<usize> {
        let wanted = &wanted[..wanted.len().min(THUMBS)];
        for k in 0..self.thumbs.len() {
            if wanted.contains(&self.thumbs[k].rec) {
                self.thumbs[k].used = self.tick;
            }
        }
        wanted.iter().map(|&i| usize::from(i)).find(|&i| !hw::waiting() && self.load_thumb(i, wanted))
    }

    // ---- home ----

    /// Carousel page c's records into out, in its order: how many. My Library: what's on this FM-1 now (from the app
    /// area's hash), then what was on it before (history.rs, newest first).
    fn cat_list(&self, c: dir::Cat, out: &mut [u16]) -> usize {
        let mut n = 0;
        if c == dir::Cat::Library {
            for i in 0..self.dir.count {
                if self.b.fits[i] == Fit::Installed && n < out.len() {
                    out[n] = i as u16;
                    n += 1;
                }
            }
            for k in 1..history::count(&self.hist) {
                let (id, _) = history::entry(&self.hist, k);
                if let Some(i) = self.dir.find(id).filter(|&i| self.b.fits[i] != Fit::Installed && n < out.len() && !out[..n].contains(&(i as u16))) {
                    out[n] = i as u16;
                    n += 1;
                }
            }
        } else {
            n = self.dir.cat(c, out);
        }
        // Identify-only records (no package: image_bytes 0) are never listed or offered.
        let mut k = 0;
        for j in 0..n {
            if self.dir.get(usize::from(out[j])).image_kib != 0 {
                out[k] = out[j];
                k += 1;
            }
        }
        k
    }

    /// The store's home: one big carousel. SELECT moves along the page's firmwares, PRESET (or OCT-/OCT+)
    /// goes through the pages (dir::CATS, round), each remembering its place; PLAY opens the focused one, REC leaves
    /// the picker; piano keys or SEQ search, ALGO the A-Z page and its letters, HOME the first page's first.
    fn home(&mut self) {
        let mut items = [0u16; dir::MOST];
        let (mut n, mut cat, mut sel) = (0usize, 0usize, 0usize);
        // Each page's focused record, to come back to it.
        let mut at = [u16::MAX; dir::CATS.len()];
        let mut dirty = true;
        // What changed since the screen was drawn (screens::Part).
        let mut part = screens::Part::All;
        let t_first = ms();
        let mut first_paint = true;
        // The page's list is made again: a page came, or another carousel page was chosen.
        let mut remake = true;
        self.grew = false;
        // For the log (2026-12-03: on a unit pictures stayed loading until a key): when the last picture came,
        // and every 2 s while any on screen is still loading, how the loop went (its rounds, how often input waited,
        // how often only other input did: KNOB 1-4).
        let mut came: Option<(usize, u32)> = None;
        let (mut rounds, mut held_back, mut other_input, mut since) = (0u32, 0u32, 0u32, ms());
        loop {
            if self.go_home {
                // HOME (here or from another screen): the first page's first.
                self.go_home = false;
                at[0] = u16::MAX;
                if cat != 0 {
                    (cat, remake) = (0, true);
                    part = step_part(part, dirty, screens::Part::Page);
                } else if sel != 0 {
                    part = step_part(part, dirty, screens::Part::Focus(sel));
                    sel = 0;
                }
                dirty = true;
            }
            if self.grew || remake {
                // What's on screen (the focused record and its neighbours): drawn again only if a page changed it.
                let view = |items: &[u16], n: usize, sel: usize| -> [u16; 3] {
                    let get = |k: Option<usize>| k.filter(|&k| k < n).map_or(u16::MAX, |k| items[k]);
                    [get(sel.checked_sub(1)), get(Some(sel)), get(Some(sel + 1))]
                };
                let before = view(&items, n, sel);
                n = self.cat_list(dir::CATS[cat], &mut items);
                sel = items[..n].iter().position(|&r| r == at[cat]).unwrap_or(if remake { 0 } else { sel.min(n.saturating_sub(1)) });
                if remake || n == 0 || view(&items, n, sel) != before {
                    part = step_part(part, dirty, screens::Part::Page);
                    dirty = true;
                }
                (self.grew, remake) = (false, false);
            }
            if let Some(&r) = items[..n].get(sel) {
                at[cat] = r;
            }
            // Drawn when no input waits: what came during the last drawing or download is taken first, all of it.
            light(Screen::Home);
            if dirty && !hw::waiting() {
                let t0 = ms();
                let pages = dir::CATS.len();
                let h = screens::Home {
                    title: dir::CATS[cat].title(),
                    before: dir::CATS[(cat + pages - 1) % pages].title(),
                    after: dir::CATS[(cat + 1) % pages].title(),
                    page: cat,
                    pages,
                    items: &items[..n],
                    sel,
                    empty: if dir::CATS[cat] == dir::Cat::Library {
                        b"Nothing here yet: what you install shows up here."
                    } else if self.loading() {
                        LOADING
                    } else {
                        b"Nothing here yet."
                    },
                    dry: DRY,
                };
                let v = Viewer { dir: &self.dir, b: self.b, thumbs: &self.thumbs };
                screens::home(self.canvas, &v, &h, if first_paint { screens::Part::All } else { part });
                let t_draw = ms().wrapping_sub(t0);
                self.sent("home");
                if let Some((i, t)) = came.take() {
                    log!("home: picture ", self.dir.get(i).id, " on screen ", ms().wrapping_sub(t), " ms after it came");
                }
                part = screens::Part::All;
                let t = ms().wrapping_sub(t0);
                log!("home: drawn ", t_draw, " ms, sent ", t - t_draw, " ms");
                if first_paint {
                    log!("home: first paint ", ms().wrapping_sub(t_first), " ms after page 0");
                    first_paint = false;
                } else {
                    log!("home: step drawn in ", t, " ms");
                }
                waiting();
                dirty = false;
            }
            feed();
            self.scan();
            let k = self.keys;
            if k.buttons_pressed & keys::REC != 0 {
                return;
            }
            // HOME (here, or from any screen): the first page's first.
            if k.buttons_pressed & keys::HOME != 0 {
                self.go_home = true;
                continue;
            }
            // Search by playing: a piano key starts it with that letter; SEQ too, empty.
            if k.piano_pressed != 0 || k.buttons_pressed & keys::SEQ != 0 {
                self.search(k.piano_pressed);
                (dirty, part, remake) = (true, screens::Part::All, true);
                continue;
            }
            if k.buttons_pressed & keys::GLO != 0 {
                self.settings();
                (dirty, part) = (true, screens::Part::All);
                continue;
            }
            // Another page: PRESET, OCT- / OCT+ (round); ALGO: the A-Z page, then a letter at a time.
            let across = fast(k.turned[keys::ENC_PRESET]) + i32::from(k.buttons_pressed & keys::NEXT != 0)
                - i32::from(k.buttons_pressed & keys::PREV != 0);
            let az = dir::CATS.iter().position(|&c| c == dir::Cat::AToZ).unwrap_or(0);
            let jump = i32::from(k.turned[keys::ENC_ALGO]).signum();
            let to = if across != 0 {
                Some((cat as i32 + across).rem_euclid(dir::CATS.len() as i32) as usize)
            } else if jump != 0 && cat != az {
                Some(az)
            } else {
                None
            };
            if let Some(to) = to {
                if to != cat {
                    part = step_part(part, dirty, screens::Part::Page);
                    (cat, remake, dirty) = (to, true, true);
                }
                continue;
            }
            // Along the page: SELECT (every detent; a fast spin twice as far), or ALGO's letters on A-Z.
            let to = if jump != 0 { self.dir.letter_jump(&items[..n], sel, jump) } else { (sel as i32 + fast(k.turned[keys::ENC_SELECT])).clamp(0, n.max(1) as i32 - 1) as usize };
            if to != sel {
                // Only the focused picture, the edges and the words, unless more changed.
                part = step_part(part, dirty, screens::Part::Focus(sel));
                (sel, dirty) = (to, true);
                continue;
            }
            if k.buttons_pressed & (keys::PLAY | keys::EDIT) != 0 && n > 0 {
                self.detail(usize::from(items[sel]));
                (dirty, part, remake) = (true, screens::Part::All, true);
                continue;
            }
            // Idle: the focused one's thumbnail first, then its neighbours' (the next steps), nearest first; at most
            // as many as the slots hold, so none pushes out another wanted.
            let mut wanted = [0u16; THUMBS];
            let mut w = 0;
            for d in 0..THUMBS as i32 {
                // 0, +1, -1, +2, -2, ...
                let k = sel as i32 + if d % 2 == 1 { (d + 1) / 2 } else { -(d / 2) };
                if k >= 0 && (k as usize) < n && w < wanted.len() {
                    wanted[w] = items[k as usize];
                    w += 1;
                }
            }
            rounds += 1;
            held_back += u32::from(hw::waiting());
            other_input += u32::from(hw::pending() && !hw::waiting());
            if ms().wrapping_sub(since) >= 2000 {
                let v = Viewer { dir: &self.dir, b: self.b, thumbs: &self.thumbs };
                let missing = wanted[..w.min(3)].iter().filter(|&&i| v.loading(usize::from(i))).count();
                if missing != 0 {
                    log!("home: ", missing, " on screen still loading; 2 s: ", rounds, " rounds, input waiting in ", held_back,
                        ", other input in ", other_input, ", fetched ", self.thumb_fetches, ", dirty ", u8::from(dirty));
                }
                (rounds, held_back, other_input, since) = (0, 0, 0, ms());
            }
            if let Some(i) = self.prefetch(&wanted[..w]) {
                // A thumbnail came: its picture alone (if it's on screen), unless more changed.
                part = step_part(part, dirty, screens::Part::Tile(i));
                dirty = true;
                came = Some((i, ms()));
            } else if !hw::waiting() && self.load_more() {
                // A page: the list made again at the top.
            } else if !hw::waiting() && self.send_metric() {
                // A metric went, in an idle moment.
            } else {
                // Idle only with nothing left to fetch: pages held back for a quiet second still are (2026-12-03: a
                // script's `wait idle` went on with only page 0 in, and searched a part of the catalog).
                if !self.loading() {
                    idle();
                }
                self.net.service(&mut self.link);
                hal_delay_us(POLL_US);
            }
        }
    }

    // ---- lists ----

    /// A list of records (ids into the directory; EMPTY a note saying `empty`): PLAY opens one, REC
    /// goes back. Thumbnails come in for those on screen.
    #[allow(clippy::too_many_arguments)]
    fn draw_list(&mut self, title: &[u8], right: &[u8], ids: &[u16], empty: &'static [u8], sel: usize, top: &[u8], keys_line: &[u8]) {
        let v = Viewer { dir: &self.dir, b: self.b, thumbs: &self.thumbs };
        let item = |k: usize| match ids.get(k).copied().unwrap_or(EMPTY) {
            EMPTY => screens::Item::Note(empty),
            i => screens::Item::Rec(usize::from(i)),
        };
        // The same list as last drawn (its texts and records)? Then only what changed: the focus, or a thumbnail's row.
        let mut h = 2166136261u32;
        for b in title.iter().chain(right).chain(top).chain(keys_line) {
            h = (h ^ u32::from(*b)).wrapping_mul(16777619);
        }
        for &i in ids {
            h = (h ^ u32::from(i)).wrapping_mul(16777619);
        }
        let part = match self.list_drawn {
            Some((was, at)) if was == h && at != sel => screens::Part::Focus(at),
            Some((was, at)) if was == h && at == sel => self.thumb_came.map_or(screens::Part::All, screens::Part::Tile),
            _ => screens::Part::All,
        };
        self.thumb_came = None;
        let t0 = ms();
        screens::list(self.canvas, &v, title, right, ids.len().max(1), &item, sel, top, keys_line, part);
        let t_draw = ms().wrapping_sub(t0);
        self.sent("list");
        log!("list: drawn ", t_draw, " ms, sent ", ms().wrapping_sub(t0) - t_draw, " ms");
        self.list_drawn = Some((h, sel));
    }

    /// Waits for a key or a turn, fetching the thumbnails of the rows on screen meanwhile: true if one arrived first
    /// (then the list is drawn again and this called again).
    fn list_idle(&mut self, ids: &[u16], sel: usize) -> bool {
        loop {
            feed();
            self.scan();
            let k = self.keys;
            if k.buttons_pressed != 0 || k.piano_pressed != 0 || k.turned.iter().any(|&t| t != 0) {
                return false;
            }
            // The rows on screen (screens::list's page of four), then the next two.
            let mut w = [0u16; 6];
            let mut wn = 0;
            let first = (sel / 4 * 4).min(ids.len().saturating_sub(4));
            for &i in ids.iter().skip(first).take(6) {
                if i < EMPTY {
                    w[wn] = i;
                    wn += 1;
                }
            }
            if let Some(i) = self.prefetch(&w[..wn]) {
                self.thumb_came = Some(i);
                return true;
            }
            if !hw::waiting() && self.load_more() {
                return true;
            }
            if !self.loading() {
                idle();
            }
            self.net.service(&mut self.link);
            hal_delay_us(POLL_US);
        }
    }

    /// Search by playing: the piano keys type (kit/textentry.rs: F3..E5 a..z, G5 deletes, + held for digits), the
    /// results follow each key, across the whole catalog (the directory holds all its pages). REC clears the query,
    /// or with none goes back.
    fn search(&mut self, first_keys: u32) {
        let mut q = [0u8; 25];
        if first_keys != 0 {
            textentry::type_keys(&mut q, 24, first_keys, textentry::LOWER);
        }
        let mut found = [0u16; dir::MOST];
        let (mut sel, mut changed, mut n, mut t_key) = (0, true, 0, ms());
        let (top, keys_line): (&[u8], &[u8]) = (b"Play the piano keys to type a name", b"Turn SELECT: move  PLAY: open  REC: back");
        loop {
            let ql = q.iter().position(|&c| c == 0).unwrap_or(q.len());
            if changed {
                n = self.dir.search(&q[..ql], &mut found);
                sel = 0;
            }
            let mut right = Line::new();
            right.put(b"\"").put(&q[..ql]).put(b"_\"");
            loop {
                let top = if self.loading() { LOADING } else { top };
                light(Screen::Search);
                self.draw_list(b"Search", right.text(), &found[..n], b"Nothing found: the top key (G5) deletes", sel, top, keys_line);
                if changed {
                    log!("search \"", &q[..ql], "\": ", n, " found, ", ms().wrapping_sub(t_key), " ms key to screen");
                    changed = false;
                }
                if !self.list_idle(&found[..n], sel) {
                    break;
                }
                if self.grew {
                    self.grew = false;
                    n = self.dir.search(&q[..ql], &mut found);
                    sel = sel.min(n.saturating_sub(1));
                }
            }
            let k = self.keys;
            t_key = ms();
            if k.buttons_pressed & keys::HOME != 0 {
                self.go_home = true;
            }
            if self.go_home {
                return;
            }
            if k.buttons_pressed & keys::GLO != 0 {
                self.settings();
                continue;
            }
            if k.piano_pressed != 0 {
                changed = textentry::type_keys(&mut q, 24, k.piano_pressed, textentry::layer(k.buttons));
                continue;
            }
            if k.buttons_pressed & keys::REC != 0 {
                if ql == 0 {
                    return;
                }
                q = [0; 25];
                changed = true;
                continue;
            }
            let along = along(&k);
            if along != 0 && n > 0 {
                sel = (sel as i32 + along).clamp(0, n as i32 - 1) as usize;
            } else if k.buttons_pressed & (keys::PLAY | keys::EDIT) != 0 && n > 0 {
                self.detail(usize::from(found[sel]));
                if self.go_home {
                    return;
                }
            }
        }
    }

    // ---- a firmware's page ----

    /// Its credits (`<id>.inf`, signed), into the info buffer: whether they came.
    fn fetch_info(&mut self, i: usize) -> bool {
        self.b.info_len = 0;
        let r = self.dir.get(i);
        let url = self.url(r.id, b".inf");
        let Ok(n) = fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.info) else { return false };
        let ok = catalog::open(&self.b.info[..n], sig::keys(), sig::verify).and_then(Info::parse).is_ok_and(|inf| inf.id == r.id);
        if ok {
            self.b.info_len = n;
        }
        ok
    }

    fn draw_detail(&mut self, i: usize, held: u32, note: &[u8], colour: u16) {
        self.draw_detail_of(i, held, note, colour, false);
    }

    /// The page drawn; `picture_only`: all of it drawn again as it is, but only its picture sent (it came).
    fn draw_detail_of(&mut self, i: usize, held: u32, note: &[u8], colour: u16, picture_only: bool) {
        let r = self.dir.get(i);
        let info = (self.b.info_len != 0)
            .then(|| catalog::body(&self.b.info[..self.b.info_len]).ok().and_then(|b| Info::parse(b).ok()))
            .flatten();
        let now = self.installed().map_or(&b""[..], |j| self.dir.get(j).name);
        let v = Viewer { dir: &self.dir, b: self.b, thumbs: &self.thumbs };
        screens::detail(self.canvas, &r, info.as_ref(), self.b.fits[i], v.thumb(i), v.loading(i), DRY, held, note, colour, self.clean, now, self.scroll);
        if crate::AUDIO {
            screens::sound_strip(self.canvas, self.sound);
        }
        if picture_only {
            self.canvas.forget();
            self.canvas.mark(screens::DETAIL_PICTURE.0, screens::DETAIL_PICTURE.1, screens::DETAIL_PICTURE.2, screens::DETAIL_PICTURE.3);
        }
        hw::send(self.canvas);
    }

    /// The record of the firmware on the unit, if the catalog has it.
    fn installed(&self) -> Option<usize> {
        self.b.fits[..self.dir.count].iter().position(|&f| f == Fit::Installed)
    }

    /// A firmware's page: Install held, -/+ (or SELECT) clean start, REC back.
    fn detail(&mut self, i: usize) {
        // Another screen: the list under it is drawn whole when it comes back.
        self.list_drawn = None;
        self.b.info_len = 0;
        self.scroll = 0;
        // Clean start off by default (store policy rule 3: never write into a firmware's data unasked): on only when
        // chosen here or forced by the manifest (one()), and then asked first (confirm_clean).
        self.clean = false;
        log!("open ", self.dir.get(i).id);
        self.load_thumb(i, &[]);
        // Its sound first, as the page opens (a key stops it; once a visit), then its credits (they hold the clip's
        // size and hash), then the page drawn whole and the sound started.
        // (Only in an audio build: SLOPPY_AUDIO=1, off for the launch.)
        let has_sound = crate::AUDIO && self.dir.get(i).flags & dir::HAS_PREVIEW != 0;
        self.sound = if has_sound { screens::Sound::Loading(0) } else { screens::Sound::None };
        light(Screen::Detail);
        self.draw_detail(i, 0, b"", 0);
        let mut clip = if has_sound { self.preview_fetch(i) } else { None };
        let t_info = ms();
        self.fetch_info(i);
        let t_info = ms().wrapping_sub(t_info);
        let mut note: (&[u8], u16) = (b"", 0);
        loop {
            light(Screen::Detail);
            self.draw_detail(i, 0, note.0, note.1);
            let shown = note;
            note = (b"", 0);
            if let Some((n, t_fetch)) = clip.take() {
                self.preview_play(i, n, t_fetch, t_info);
            }
            loop {
                feed();
                self.scan();
                let k = self.keys;
                if k.buttons_pressed != 0 || k.piano_pressed != 0 || k.turned.iter().any(|&t| t != 0) {
                    break;
                }
                // Its picture still coming (its download failed before): asked again, and drawn alone when it comes.
                // Not while the sound plays (its clip is in the arena's thumbnail slots).
                let v = Viewer { dir: &self.dir, b: self.b, thumbs: &self.thumbs };
                if v.loading(i) && !preview::playing() && !hw::waiting() {
                    if self.load_thumb(i, &[]) {
                        self.draw_detail_of(i, 0, shown.0, shown.1, true);
                    }
                    self.net.service(&mut self.link);
                    hal_delay_us(POLL_US);
                    continue;
                }
                self.preview_tick();
                // Its credits and picture are here: nothing more to fetch (a key script's `wait idle` ends).
                idle();
                self.net.service(&mut self.link);
                preview::pump();
                hal_delay_us(if preview::playing() { PLAYING_POLL_US } else { POLL_US });
            }
            self.preview_stop();
            self.sound = screens::Sound::None;
            let k = self.keys;
            if k.buttons_pressed & keys::REC != 0 || self.shortcut(&k) {
                return;
            }
            // OCT- / OCT+: clean start off and on. SELECT or KNOB 1: the description up and down.
            if k.buttons_pressed & (keys::PREV | keys::NEXT) != 0 {
                self.clean = !self.clean;
            }
            let turn = i32::from(k.turned[keys::ENC_SELECT]) + i32::from(k.turned[ENC_K1]);
            self.scroll = (self.scroll as i32 + turn).clamp(0, 12) as usize;
            if k.piano_pressed != 0 {
                self.search(k.piano_pressed);
                if self.go_home {
                    return;
                }
            }
            if k.buttons_pressed & keys::PLAY != 0 && self.hold(i) {
                note = self.install(i);
            }
        }
    }

    /// Self-install and update (selfinstall.rs): what's kept on this FM-1 now, against the catalog's picker.
    /// - Not kept (started from a page or run-ram): offered (`now`: done without asking, the page's install=1), the
    ///   copy written confirmed.
    /// - Kept and the catalog's is newer: an update, by itself when the rollout says so (rollout.rs; `manual`: Settings'
    ///   "Check for updates", first in line), after a 3 s countdown REC stops: the new copy written on trial into the
    ///   other slot (the old one kept to fall back on), then a restart into it (SLPYNEXT): the bootloader starts it and
    ///   counts the start; it confirms itself once up.
    /// `keep`: the settings the new copy starts with. Whether a copy was kept now (the network with it).
    fn offer_self(&mut self, keep: &[u8; config::SIZE], now: bool, manual: bool) -> bool {
        let stored = match arena_sectors(&mut self.b.arena) {
            Some((_, scratch, _, _)) => kept_copy(scratch).and_then(|(base, _)| relocate::SLOTS.iter().position(|&b| b == base)),
            None => return false,
        };
        self.forget_arena_thumbs();
        let url = self.url(b"picker-fm1", b".sig");
        let Ok(n) = fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.info) else {
            log!("picker: no picker-fm1.sig in this catalog");
            if stored.is_none() {
                self.metric(b"selfinstall", b"", b"nosig", None, true);
            }
            return false;
        };
        let Some(p) = catalog::open(&self.b.info[..n], sig::keys(), sig::verify).ok().and_then(selfinstall::Package::parse) else {
            log!("picker: picker-fm1.sig doesn't check");
            if stored.is_none() {
                self.metric(b"selfinstall", b"", b"sig", None, true);
            }
            return false;
        };
        let mut sha = [0u8; 32];
        sha.copy_from_slice(p.sha256);
        let (version, bytes, record_at) = (p.version, p.bytes, p.record_at);
        log!("picker: kept ", if stored.is_some() { "yes" } else { "no" }, ", this ", VERSION_NUM, ", catalog's ", version);
        // Started from RAM (/get, run-ram, a page) over a copy of ours: that copy is the cache to refill, not this
        // picker. Older than the catalog's: kept again as a first keep is (confirmed, no restart), over it if no other
        // slot is blank or ours. Else nothing (never the rollout, which measures against this picker's version).
        let old = stored.filter(|_| from_slot().is_none()).map(|i| relocate::stored(&mut Unit, relocate::SLOTS[i]).map_or(0, |s| u32::from(s.version)));
        if old.is_some_and(|o| version <= o) {
            log!("picker: from RAM, the kept copy is ", old.unwrap_or(0));
            return false;
        }
        let update = stored.is_some() && old.is_none();
        if update {
            if let Err(w) = self.rollout(version, bytes, stored, manual) {
                log!("update: not now: ", rollout_word(w));
                if manual {
                    let (line, line2): (&[u8], &[u8]) = match w {
                        rollout::Wait::Current => (b"This is the newest SloppyLoops.", b""),
                        rollout::Wait::Stopped | rollout::Wait::FailedHere => (b"No update for this FM-1 right now.", b"It keeps the one it has."),
                        _ => (b"An update is on its way.", b"It comes by itself soon."),
                    };
                    screens::message(self.canvas, b"Updates", line, line2, BLUE);
                    show(self.canvas);
                    light(Screen::AnyKey);
                    any_key(8_000);
                }
                return false;
            }
            // A countdown: REC stops it (an update later, by itself).
            light(Screen::Confirm);
            for left in (1..=3u32).rev() {
                let mut l = Line::new();
                l.put(b"Starting in ").number(left).put(b" s. Don't switch off.");
                screens::message(self.canvas, b"Updating SloppyLoops", b"A new SloppyLoops (about 5 s).", l.text(), BLUE);
                self.canvas.bar(b"REC: later", BLUE, b"");
                show(self.canvas);
                screen_up();
                let t0 = ms();
                let mut k = Keys::default();
                hw::scan(&mut k);
                while ms().wrapping_sub(t0) < 1000 {
                    feed();
                    hw::scan(&mut k);
                    if k.buttons_pressed & keys::REC != 0 {
                        log!("update: later (REC)");
                        self.metric(b"update-later", b"", b"", None, true);
                        self.list_drawn = None;
                        return false;
                    }
                    hal_delay_us(POLL_US);
                }
            }
        } else if !now {
            screens::message(self.canvas, b"Keep SloppyLoops?", b"Keep this picker on your FM-1:", b"then it starts without a computer.", BLUE);
            self.canvas.bar(b"Hold PLAY: yes (about 10 s)   REC: not now", BLUE, b"");
            show(self.canvas);
            light(Screen::Confirm);
            if !self.held_yes() {
                return false;
            }
        }
        let p = selfinstall::Package { version, bytes, record_at, sha256: &sha };
        let t0 = ms();
        let kept = self.self_install(&p, stored, keep);
        match kept {
            Ok(slot) => {
                log!("picker: kept in ", Hex(relocate::SLOTS[slot], 5), " in ", ms().wrapping_sub(t0), " ms", if update { " (on trial)" } else { "" });
                self.metric(if update { b"update" } else { b"selfinstall" }, b"", b"", Some(ms().wrapping_sub(t0) / 1000), false);
                if update && !DRY {
                    screens::message(self.canvas, b"Updating SloppyLoops", b"Restarting into the new one...", b"", GREEN);
                    show(self.canvas);
                    hw::radio_off(&mut self.link);
                    // Safety: written once at the start, read here; the picker is single-threaded.
                    hw::restart_picker(Some(unsafe { &*(&raw const TEST_RECORD) }));
                }
                let (title, line, line2): (&[u8], &[u8], &[u8]) = if DRY {
                    (b"Test done", b"It would be kept on this FM-1;", b"nothing was written.")
                } else {
                    (b"SloppyLoops is kept", b"To start it: hold PLAY while", b"switching on.")
                };
                screens::message(self.canvas, title, line, line2, GREEN);
                light(Screen::AnyKey);
            }
            Err(Failed(words, code)) => {
                log!("picker: not kept: ", code);
                light(Screen::Failed);
                self.metric(if update { b"update" } else { b"selfinstall" }, b"", keep_why(code), None, true);
                screens::message(self.canvas, b"Not kept", words, if code == 3311 { BACK } else { b"Your FM-1 is as it was." }, RED);
            }
        }
        show(self.canvas);
        any_key(8_000);
        self.list_drawn = None;
        kept.is_ok()
    }

    /// Whether to update to `version` (`bytes` its image) now (rollout.rs decide): the signed picker-fm1.roll, this
    /// unit's place in line, the "early updates" setting (or `manual`), whether the old copy can stay to fall back on,
    /// and a version that failed its trial here.
    fn rollout(&mut self, version: u32, bytes: u32, stored: Option<usize>, manual: bool) -> Result<(), rollout::Wait> {
        if version <= VERSION_NUM {
            return Err(rollout::Wait::Current);
        }
        let prefs = self.prefs();
        let url = self.url(b"picker-fm1", b".roll");
        let roll = fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.info)
            .ok()
            .and_then(|n| catalog::open(&self.b.info[..n], sig::keys(), sig::verify).ok().and_then(rollout::Rollout::parse));
        let mut writes = [(0u32, 0u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1];
        let fallback = self.firmware_writes(&mut writes)
            .is_ok_and(|nw| selfinstall::free_slot_where(&writes[..nw], bytes, stored, |i| relocate::takes(&mut Unit, i)).is_some());
        let place = rollout::bucket(&hw::unit_id(), version);
        log!("update: ", version, " roll ", if let Some(r) = roll { u32::from(r.permille) } else { 9999 }, " place ", u32::from(place),
            " early ", u32::from(prefs.early || manual), " fallback ", u32::from(fallback));
        rollout::decide(VERSION_NUM, version, roll.as_ref(), place, prefs.early || manual, fallback, (prefs.failed != 0).then_some(prefs.failed))
    }

    /// The boot settings beside the kept copy (read_prefs).
    fn prefs(&mut self) -> relocate::Prefs {
        let Some((_, scratch, _, _)) = arena_sectors(&mut self.b.arena) else { return relocate::Prefs::DEFAULT };
        read_prefs(scratch)
    }

    /// The boot settings kept (write_prefs): whether it took.
    fn save_prefs(&mut self, p: &relocate::Prefs) -> bool {
        self.forget_arena_thumbs();
        let Some((_, scratch, _, _)) = arena_sectors(&mut self.b.arena) else { return false };
        write_prefs(p, scratch)
    }

    /// Settings (GLO, settings_menu): with the catalog, also "Check for updates" and About.
    fn settings(&mut self) {
        self.list_drawn = None;
        let mut sel = 0;
        loop {
            match settings_menu(self.canvas, true, &mut sel) {
                Some(SET_CHECK) => {
                    let keep = self.keep_rec;
                    self.offer_self(&keep, false, true);
                }
                Some(SET_ABOUT) => self.about(),
                Some(SET_REMOVE) => {
                    if let Some(ok) = remove_copies(self.canvas) {
                        self.metric(b"remove", b"", if ok { b"" } else { b"fail" }, None, false);
                        removed(self.canvas, ok, Some(&mut self.link));
                    }
                }
                _ => return,
            }
        }
    }

    /// Where the firmware on the unit keeps its data (its manifest's writes; unknown: all of VM), into out.
    fn firmware_writes(&mut self, out: &mut [(u32, u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1]) -> Result<usize, Failed> {
        out[0] = (catalog::VM_LO, catalog::VM_HI - catalog::VM_LO);
        let Some(i) = self.installed() else { return Ok(1) };
        let e = self.chosen(i)?;
        let n = self.manifest(&e)?;
        let m = catalog::open(&self.b.arena[..n], sig::keys(), sig::verify)
            .and_then(Manifest::parse)
            .map_err(|_| Failed(b"The firmware's files don't match", 3301))?;
        Ok(m.writes(out))
    }

    /// After the start: the confirmation's metric, and an update that failed its trial (its tries used, this older copy
    /// started instead): the `update-fallback` metric, and its version kept as failed here (rollout.rs FailedHere).
    fn after_trial(&mut self) {
        if CONFIRMED_NOW.load(Relaxed) {
            self.metric(b"update-confirm", b"", b"", None, true);
        }
        let Some((slot, version)) = relocate::failed_update(&mut Unit) else { return };
        if from_slot() == Some(slot) {
            return;
        }
        let p = self.prefs();
        log!("boot: version ", u32::from(version), " in ", Hex(relocate::SLOTS[slot], 5), " failed its trial; this copy runs instead");
        if p.failed != u32::from(version) {
            let mut l = Line::new();
            l.put(b"picker-").number(u32::from(version));
            self.metric(b"update-fallback", l.text(), b"trial", None, false);
            let _ = self.save_prefs(&relocate::Prefs { failed: u32::from(version), ..p });
        }
    }

    /// A network chosen on the unit, kept: into the keep sector after the stored copy in its slot, beside its history
    /// (relocate::keep_at; none stored: the self-install takes it). Read back.
    /// The stored copies put right for the firmware on the unit (relocate::heal): a second one where it doesn't write,
    /// none where it does; then the keep sector follows the copy the bootloader runs.
    fn heal(&mut self) {
        if DRY || hw::flash().is_none() || ON_TRIAL.load(Relaxed) {
            return;
        }
        // Not while another copy is on trial (an update not yet decided): that is the bootloader's to settle.
        if (0..relocate::SLOTS.len()).any(|i| Some(i) != from_slot()
            && relocate::stored(&mut Unit, relocate::SLOTS[i]).is_some_and(|s| s.trial && !s.failed())) {
            log!("picker: copies: one on trial, left as they are");
            return;
        }
        // From RAM with install=1 (/get, clean start): the copy the bootloader starts is the one kept; an older
        // copy of ours in the other slot goes too (retire_other: only what owned() proves ours), so nothing older starts.
        if let Some((_, scratch, _, _)) = arena_sectors(&mut self.b.arena) {
            let k = from_slot().or_else(|| if self.want_keep { relocate::active(&mut Unit, scratch) } else { None });
            if k.is_some_and(|k| relocate::retire_other(&mut Unit, k, scratch)) {
                log!("picker: the copy before this one (or a failed one) erased");
            }
        }
        let mut writes = [(0u32, 0u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1];
        let Ok(nw) = self.firmware_writes(&mut writes) else { return };
        self.forget_arena_thumbs();
        let Some((_, scratch, _, _)) = arena_sectors(&mut self.b.arena) else { return };
        let t0 = ms();
        let h = relocate::heal(&mut Unit, &writes[..nw], scratch);
        log!("picker: copies: ", heal_word(h), " (", ms().wrapping_sub(t0), " ms)");
        self.kept = kept_copy(scratch).filter(|&(base, n)| relocate::keep_at(base, n).is_some());
        usb().kept_copy = self.kept.is_some();
    }

    /// How it went, as wire.rs's SAVED_* say it.
    fn remember(&mut self, keep: &[u8; config::SIZE]) -> u8 {
        self.forget_arena_thumbs();
        let Some((_, scratch, _, _)) = arena_sectors(&mut self.b.arena) else { return wire::SAVED_FAILED };
        let stored = kept_copy(scratch);
        let at = stored.and_then(|(base, n)| relocate::settings_at(base, n));
        let ok = at.is_some() && (DRY || stored.is_some_and(|k| keep_write(k, None, Some(keep), None, scratch)));
        if stored.is_none() {
            return wire::SAVED_NO_COPY;
        }
        log!("wifi: ", if ok { "kept at " } else { "not kept at " }, Hex(at.unwrap_or(0), 5));
        light(if ok { Screen::AnyKey } else { Screen::Failed });
        screens::message(self.canvas, if ok { b"Saved" } else { b"Not saved" }, if ok { b"Your WiFi is saved" } else { b"The FM-1's memory didn't take it" },
            if ok { b"" } else { b"You'll pick it again next time" }, if ok { GREEN } else { ORANGE });
        show(self.canvas);
        any_key(4_000);
        if !ok {
            wire::SAVED_FAILED
        } else if DRY {
            wire::SAVED_DRY
        } else {
            wire::SAVED_KEPT
        }
    }

    /// PLAY held a second (true), or REC or 60 s (false).
    fn held_yes(&mut self) -> bool {
        loop {
            if !ask(60_000) {
                return false;
            }
            let t0 = ms();
            light(Screen::Holding);
            loop {
                feed();
                self.scan();
                if self.keys.buttons & keys::PLAY == 0 {
                    light(Screen::Confirm);
                    break;
                }
                if ms().wrapping_sub(t0) >= HOLD_MS {
                    return true;
                }
                hal_delay_us(POLL_US / 2);
            }
        }
    }

    /// Started from a page to be kept (install=1) and not kept yet (the keep after the catalog found no
    /// picker-fm1, a damaged download, or no room beside the firmware on the unit; one the catalog doesn't know, or
    /// one on a page not loaded yet, counts as writing all of VM): kept now, before a firmware goes on, beside the
    /// flash THAT firmware writes (its signed manifest; the install keeps the slot, its clean start leaves it alone).
    /// Without it the unit would come back from the install with no stored picker: no splash, no SloppyLoops in the
    /// PLAY menu. Still not kept: said plainly; PLAY tries again, a 3 s hold installs anyway, REC stops (false).
    fn keep_before_install(&mut self, i: usize) -> bool {
        if DRY || !self.want_keep || from_slot().is_some() || self.kept.is_some() {
            return true;
        }
        if arena_sectors(&mut self.b.arena).is_some_and(|(_, scratch, _, _)| kept_copy(scratch).is_some()) {
            return true;
        }
        // Its metrics apart from the keep after the catalog's (why=pre: kept here; pre-<why>: not, once).
        let mut told = false;
        loop {
            let t0 = ms();
            let why = match self.keep_for(i) {
                Ok(slot) => {
                    log!("picker: kept in ", Hex(relocate::SLOTS[slot], 5), " (before the install)");
                    self.metric(b"selfinstall", b"", b"pre", Some(ms().wrapping_sub(t0) / 1000), false);
                    return true;
                }
                Err(Failed(_, code)) => {
                    log!("picker: not kept: ", code);
                    keep_why(code)
                }
            };
            if !told {
                told = true;
                let mut l = Line::new();
                l.put(b"pre-").put(why);
                self.metric(b"selfinstall", b"", l.text(), None, true);
            }
            self.list_drawn = None;
            // 3302: no slot beside the flash THIS firmware writes (a no-room firmware): retrying can't keep it, and it
            // goes on only from the no-room screen (PLAY: install, the store goes; REC: back), never by a hold.
            // 3311: a firmware's data where the store would go: refused (nothing written), said, then the same screen.
            if why == b"foreign" {
                screens::message(self.canvas, b"Not kept", FOREIGN.0, BACK, RED);
                show(self.canvas);
                light(Screen::Failed);
                any_key(8_000);
            }
            if why == b"room" || why == b"foreign" {
                let Ok(e) = self.chosen(i) else { return false };
                if !confirm_no_room(self.canvas, e.name.text()) {
                    return false;
                }
                log!("picker: install without it");
                return true;
            }
            match not_kept_yet(self.canvas, &mut self.keys) {
                NotKept::Again => {}
                NotKept::Anyway => {
                    log!("picker: install without it");
                    return true;
                }
                NotKept::Stop => return false,
            }
        }
    }

    /// The catalog's picker kept beside the flash firmware i writes (keep_before_install): the slot.
    fn keep_for(&mut self, i: usize) -> Result<usize, Failed> {
        if self.keep_rec[..8] != config::MAGIC[..] {
            return Err(Failed(b"No settings to keep it with", 3308));
        }
        let e = self.chosen(i)?;
        let n = self.manifest(&e)?;
        let mut writes = [(0u32, 0u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1];
        let nw = catalog::open(&self.b.arena[..n], sig::keys(), sig::verify)
            .and_then(Manifest::parse)
            .map(|m| m.writes(&mut writes))
            .map_err(|_| Failed(b"The firmware's files don't match", 3301))?;
        let url = self.url(b"picker-fm1", b".sig");
        self.forget_arena_thumbs();
        let n = fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.info).map_err(|_| Failed(b"The download stopped", 3309))?;
        let p = catalog::open(&self.b.info[..n], sig::keys(), sig::verify)
            .ok()
            .and_then(selfinstall::Package::parse)
            .ok_or(Failed(b"The download was damaged", 3310))?;
        let mut sha = [0u8; 32];
        sha.copy_from_slice(p.sha256);
        let (version, bytes, record_at) = (p.version, p.bytes, p.record_at);
        let p = selfinstall::Package { version, bytes, record_at, sha256: &sha };
        let keep = self.keep_rec;
        light(Screen::Busy);
        screens::work(self.canvas, b"Keeping SloppyLoops", b"First, before the firmware...", 0, 0, BLUE);
        show(self.canvas);
        self.self_install_beside(&p, None, &keep, &writes[..nw])
    }

    /// The catalog's picker into a free slot (an update: another than `stored`'s, which stays to fall back on): the slot.
    fn self_install(&mut self, p: &selfinstall::Package, stored: Option<usize>, keep: &[u8; config::SIZE]) -> Result<usize, Failed> {
        // Where the firmware on the unit keeps its data: its manifest's writes (unknown: all of it, and no slot).
        let mut writes = [(0u32, 0u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1];
        light(Screen::Busy);
        screens::work(self.canvas, b"Keeping SloppyLoops", b"Looking for room...", 0, 0, BLUE);
        show(self.canvas);
        let nw = self.firmware_writes(&mut writes)?;
        self.self_install_beside(p, stored, keep, &writes[..nw])
    }

    /// self_install with the flash a firmware writes given (`writes`: the one on the unit, or the one about to go on).
    fn self_install_beside(&mut self, p: &selfinstall::Package, stored: Option<usize>, keep: &[u8; config::SIZE], writes: &[(u32, u32)]) -> Result<usize, Failed> {
        let nw = writes.len();
        // An update into another slot, the old copy kept to fall back on; with none free, a stable release only
        // (rollout.rs NoFallback), into the running copy's own slot.
        // Only a slot whose flash is blank or ours (store policy rule 3); room by the writes but a firmware's data
        // there: refused (3311), nothing written.
        let free = |except, ok: &mut dyn FnMut(usize) -> bool| selfinstall::free_slot_where(&writes[..nw], p.bytes, except, ok);
        let any = free(stored, &mut |_| true).or_else(|| stored.and_then(|_| free(None, &mut |_| true)));
        let slot = free(stored, &mut |i| relocate::takes(&mut Unit, i)).or_else(|| stored.and_then(|_| free(None, &mut |i| relocate::takes(&mut Unit, i))));
        let Some(slot) = slot else {
            return Err(if any.is_some() { FOREIGN } else { Failed(b"No room next to this firmware", 3302) });
        };
        log!("picker: into ", Hex(relocate::SLOTS[slot], 5), if DRY { " (test: nothing written)" } else { "" });
        let url = self.url(b"picker-fm1", b".bin");
        self.thumbs.iter_mut().take(ARENA_THUMBS).for_each(|t| *t = NO_SLOT);
        let Some((_, sector, first, scratch)) = arena_sectors(&mut self.b.arena) else {
            return Err(Failed(b"Out of memory", 3303));
        };
        // An update's copy on trial, one generation newer; a self-install's (this very picker; from RAM also over an older copy) confirmed.
        let generation = relocate::next_generation(&mut Unit);
        let mut w = selfinstall::Writer::new(p, slot, keep, &mut Unit, sector, first, scratch, DRY)
            .map_err(|e| if e == selfinstall::Error::Foreign { FOREIGN } else { Failed(b"The FM-1's memory didn't take it", 3304) })?
            .head(generation, stored.is_none() || from_slot().is_none());
        let mut failed = false;
        let (canvas, total) = (&mut *self.canvas, p.bytes);
        let mut got = 0u32;
        let mut shown = 0u32;
        let r = self.net.get(&mut self.link, url.text(), &mut |b| {
            if w.feed(&mut Unit, b).is_err() {
                failed = true;
                return false;
            }
            got += b.len() as u32;
            if got >= shown + 8192 || got == total {
                shown = got;
                light(Screen::Progress { done: got, total });
                screens::work(canvas, b"Keeping SloppyLoops", b"Don't turn off the FM-1", got, total, BLUE);
                hw::send(canvas);
            }
            true
        });
        if failed || r.is_err() {
            return Err(Failed(b"The download stopped", 3305));
        }
        w.finish(&mut Unit).map_err(|e| match e {
            selfinstall::Error::Image => Failed(b"The download was damaged", 3306),
            selfinstall::Error::Flash => Failed(b"The FM-1's memory didn't take it", 3307),
            selfinstall::Error::Foreign => FOREIGN,
        })?;
        let new = (relocate::SLOTS[slot], p.bytes - relocate::HEAD);
        // An update: the old copy's history, kept network and boot settings beside the new one. Only a
        // convenience: a failure here keeps the update. (Into its own slot: the network is in the new copy's record.)
        if let (Some(old), false, Some((_, _, _, scratch))) = (stored.filter(|&o| o != slot), DRY, arena_sectors(&mut self.b.arena)) {
            let from = (relocate::SLOTS[old], relocate::stored_size(&mut Unit, relocate::SLOTS[old]).unwrap_or(0));
            let carried = relocate::carry_keep(&mut Unit, from, new, scratch);
            log!("picker: history and kept network ", if carried { "carried over" } else { "none to carry" });
        }
        if !DRY {
            self.kept = Some(new);
        }
        Ok(slot)
    }

    /// The shortcuts any screen takes (all optional: SELECT, PLAY and REC do everything): HOME back to home, SEQ
    /// search, GLO settings. True when the screen should go back (HOME).
    fn shortcut(&mut self, k: &Keys) -> bool {
        if k.buttons_pressed & keys::HOME != 0 {
            self.go_home = true;
        } else if k.buttons_pressed & keys::SEQ != 0 {
            self.search(0);
        } else if k.buttons_pressed & keys::GLO != 0 {
            self.settings();
        }
        self.go_home
    }

    /// Until a key or a turn.
    fn wait_key(&mut self) {
        loop {
            feed();
            self.scan();
            let k = self.keys;
            if k.buttons_pressed != 0 || k.piano_pressed != 0 || k.turned.iter().any(|&t| t != 0) {
                return;
            }
            idle();
            self.net.service(&mut self.link);
            hal_delay_us(POLL_US);
        }
    }

    /// GLO: the network, the catalog, this picker, the flash chip, in plain words.
    fn about(&mut self) {
        self.list_drawn = None;
        let mut ip = Line::new();
        for k in 0..4 {
            ip.number(self.ip >> (24 - 8 * k) & 255).put(if k < 3 { b"." } else { b"" });
        }
        // (No count of firmwares: the copy rule.)
        let mut cat = Line::new();
        cat.put(if self.loading() { b"loading, " } else { b"" }).put(b"list ").number(self.serial);
        let chip: &[u8] = if self.jedec == catalog::JEDEC_UC25HQ80 { b"UC25HQ80 (newer FM-1)" } else { b"P25Q80" };
        let rows: [(&[u8], &[u8]); 5] =
            [(b"WiFi", self.ssid.text()), (b"Address", ip.text()), (b"Catalog", cat.text()), (b"Picker", VERSION), (b"Memory", chip)];
        light(Screen::Back);
        screens::facts(self.canvas, &rows);
        show(self.canvas);
        self.wait_key();
    }

    /// A metric, privacy first (docs/WEB-INSTALLER.md section 5): a plain GET of
    /// /pwa/d.txt on the catalog's host, every value a bucket, no id of the unit, its network or its owner; counted
    /// from the server's log. Sent now (an install's, before the restart) or kept for the next idle moment (`later`):
    /// best effort, one try, never in the way of a key. ev: start, install, install-fail, clean; fw only a catalog id.
    fn metric(&mut self, ev: &[u8], fw: &[u8], why: &[u8], secs: Option<u32>, later: bool) {
        let mut l = Line::new();
        // The host: the URL to its first `/` after "http://".
        let base = self.base.text();
        let host_end = base.iter().skip(7).position(|&c| c == b'/').map_or(base.len(), |k| k + 7);
        l.put(&base[..host_end]).put(b"/pwa/d.txt?ev=").put(ev);
        if !fw.is_empty() {
            l.put(b"&fw=").put(fw);
        }
        l.put(b"&v=").put(VERSION_SHORT).put(b"&chip=").put(if self.jedec == catalog::JEDEC_UC25HQ80 { b"new" } else { b"old" });
        if !why.is_empty() {
            l.put(b"&why=").put(why);
        }
        if let Some(t) = secs {
            l.put(b"&t=").put(match t {
                0..=9 => b"lt10",
                10..=19 => b"10-20",
                20..=29 => b"20-30",
                30..=59 => b"30-60",
                _ => b"gt60",
            });
        }
        if DRY {
            l.put(b"&dry=1");
        }
        if later {
            self.pending_metric = l;
            return;
        }
        // One kept for an idle moment that never came (an install right away): it goes first.
        self.send_metric();
        let r = self.net.get(&mut self.link, l.text(), &mut |_| true);
        log!("metric ", ev, if r.is_ok() { " sent" } else { " not sent" });
    }

    /// The kept metric, if any, now (an idle moment): true if one went.
    fn send_metric(&mut self) -> bool {
        if self.pending_metric.text().is_empty() {
            return false;
        }
        let l = core::mem::replace(&mut self.pending_metric, Line::new());
        let r = self.net.get(&mut self.link, l.text(), &mut |_| true);
        log!("metric sent: ", r.is_ok() as u32);
        true
    }

    /// Held long enough: confirmed.
    fn hold(&mut self, i: usize) -> bool {
        light(Screen::Holding);
        let t0 = ms();
        let mut shown = 0;
        loop {
            let held = ms().wrapping_sub(t0);
            if held >= HOLD_MS {
                return true;
            }
            feed();
            self.scan();
            if self.keys.buttons & keys::PLAY == 0 {
                return false;
            }
            let percent = held * 100 / HOLD_MS + 1;
            if percent >= shown + 10 {
                shown = percent;
                self.draw_detail(i, percent, b"", 0);
            }
            hal_delay_us(POLL_US / 2);
        }
    }

    /// Checks (dry run) or installs record i, then restarts into it (install): a note for its page if it didn't.
    fn install(&mut self, i: usize) -> (&'static [u8], u16) {
        self.list_drawn = None;
        if !self.keep_before_install(i) {
            return (b"Not installed: nothing changed", RED);
        }
        self.cleaned = 0;
        self.install_t0 = ms();
        match self.one(i) {
            Ok(s) if DRY => {
                let mut l = Line::new();
                l.number(s.same).put(b" same, ").number(s.changed).put(b" would change");
                log!("dry run: ", l.text());
                (b"Dry run done: nothing written", GREEN)
            }
            Ok(st) => {
                let mut name = Line::new();
                name.put(self.dir.get(i).name);
                // The summary: on the screen, in the log, and (test builds) left in RAM for a later logread.
                let mut sum = Line::new();
                sum.put(self.dir.get(i).id).put(b": ").number(st.written).put(b" written, ").number(st.same).put(b" same, clean ")
                    .number(self.cleaned).put(b", ").number(ms().wrapping_sub(self.install_t0) / 1000).put(b" s");
                log!("installed ", sum.text());
                // Remembered: what was on it before (if the history doesn't know yet), then this one, newest first.
                if let (Some(kept), false) = (self.kept, DRY) {
                    let mut was = [0u8; history::BYTES];
                    let mut out = [0u8; history::BYTES];
                    was.copy_from_slice(&self.hist);
                    if history::count(&was) == 0 {
                        if let Some(j) = self.installed() {
                            let r = self.dir.get(j);
                            history::push(&self.hist, r.id, r.version, &mut was);
                        }
                    }
                    let r = self.dir.get(i);
                    history::push(&was, r.id, r.version, &mut out);
                    self.forget_arena_thumbs();
                    let ok = arena_sectors(&mut self.b.arena).is_some_and(|(_, scratch, _, _)| keep_write(kept, Some(&out), None, None, scratch));
                    log!("history: ", history::count(&out), if ok { " kept" } else { " not kept" });
                }
                hw::keep_summary(sum.text());
                self.summary = sum;
                let mut id = Line::new();
                id.put(self.dir.get(i).id);
                let secs = ms().wrapping_sub(self.install_t0) / 1000;
                self.metric(b"install", id.text(), b"", Some(secs), false);
                if self.clean {
                    self.metric(b"clean", id.text(), b"", None, false);
                }
                self.restart(name.text())
            }
            Err(Failed(words, code)) => {
                log!(self.dir.get(i).id, ": failed ", code);
                let why: &[u8] = match code {
                    3022 | 3030 => b"user",
                    3021 | 3023 => b"space",
                    2004 | 2005 | 3031 => b"flash",
                    2001..=2003 | 2006 | 2007 | 3002..=3199 | 3202..=3206 => b"hash",
                    _ => b"net",
                };
                let mut id = Line::new();
                id.put(self.dir.get(i).id);
                self.metric(b"install-fail", id.text(), why, None, true);
                self.forget_arena_thumbs();
                if code != 3022 && code != 3030 {
                    // What happened, and what to do, on a screen of its own.
                    light(Screen::Failed);
                    screens::message(self.canvas, b"Not installed", words, if DRY { b"" } else { b"Check the WiFi, then hold PLAY again" }, RED);
                    show(self.canvas);
                    self.wait_key();
                }
                (words, RED)
            }
        }
    }

    fn chosen(&mut self, i: usize) -> Result<Chosen, Failed> {
        let r = self.dir.get(i);
        let (page, slot) = (u16::from(r.page), usize::from(r.slot));
        let url = self.page_url(page);
        self.forget_arena_thumbs();
        let n = fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.arena)?;
        let file = &self.b.arena[..n];
        let checked = if self.hashed {
            if sha256::sha256(file)[..] != self.page_sha[usize::from(page)] {
                return Err(Failed(b"The firmware list changed: start again", 3206));
            }
            catalog::body(file)
        } else {
            catalog::open(file, sig::keys(), sig::verify)
        };
        let ix = checked.and_then(Index::parse).map_err(|_| Failed(b"The firmware list didn't load right", 3202))?;
        if slot >= ix.count {
            return Err(Failed(b"The firmware list changed: start again", 3203));
        }
        let e = ix.entry(slot);
        if e.id != self.dir.get(i).id {
            return Err(Failed(b"The firmware list changed: start again", 3204));
        }
        let mut c = Chosen { id: Line::new(), name: Line::new(), version: Line::new(), manifest_sha: [0; 32] };
        c.id.put(e.id);
        c.name.put(e.name);
        c.version.put(e.version);
        c.manifest_sha.copy_from_slice(e.manifest_sha256);
        Ok(c)
    }

    /// The firmware's manifest, fetched, matched to its index entry, its signature checked, and whether this unit
    /// may take it. Into the arena's first MANIFEST_MOST bytes: its length.
    fn manifest(&mut self, e: &Chosen) -> Result<usize, Failed> {
        let url = self.url(e.id.text(), b".man");
        self.forget_arena_thumbs();
        let n = fetch_into(&mut self.net, &mut self.link, url.text(), &mut self.b.arena[..MANIFEST_MOST])?;
        let file = &self.b.arena[..n];
        if sha256::sha256(file) != e.manifest_sha {
            return Err(Failed(b"This firmware's files don't match", 3002));
        }
        let m = catalog::open(file, sig::keys(), sig::verify)
            .and_then(Manifest::parse)
            .map_err(|err| Failed(b"This firmware's files don't match", 3100 + err as u32))?;
        if m.id != e.id.text() {
            return Err(Failed(b"This firmware's files don't match", 3003));
        }
        match install::policy(&m, self.jedec, self.chip_key) {
            Ok(install::Takes::Fully) => {}
            Ok(install::Takes::NoSaves) => log!(e.id.text(), ": installs, but can't save on this flash chip"),
            Err(x) => return Err(Failed(x.words(), x.code())),
        }
        Ok(n)
    }

    /// Checks (and in an install build, writes) the firmware of record i: Ok with the counts, or why not.
    fn one(&mut self, i: usize) -> Result<Stats, Failed> {
        let t0 = ms();
        let e = self.chosen(i)?;
        light(Screen::Busy);
        screens::work(self.canvas, e.name.text(), b"Getting it ready...", 0, 0, BLUE);
        show(self.canvas);
        let n = self.manifest(&e)?;
        let mut now = Line::new();
        let known = self.installed().map(|j| now.put(self.dir.get(j).id).text().len()).is_some();
        let Some((manifest, sector, first, scratch)) = arena_sectors(&mut self.b.arena) else {
            return Err(Failed(b"Out of memory", 3008));
        };
        let m = catalog::open(&manifest[..n], sig::keys(), sig::verify)
            .and_then(Manifest::parse)
            .map_err(|_| Failed(b"This firmware's files don't match", 3007))?;
        if !install::allowed(&m) {
            return Err(Failed(install::Error::Range.words(), install::Error::Range.code()));
        }
        // A clean start (chosen on the page, or forced: known to crash on what's installed without it) erases the
        // current firmware's saved data: one screen says so before anything is written. REC: back, nothing written.
        if install::clean_forced(&m, known.then(|| now.text())) {
            self.clean = true;
        }
        if self.clean && !DRY && !confirm_clean(self.canvas, e.name.text()) {
            return Err(Failed(b"Not installed: nothing changed", 3030));
        }
        // Boot v2: a copy on trial that has been up long enough to start an install has started. Confirm it before
        // this install writes and resets: a clean start can take the copy before it (its fall back) away, and a reset
        // must never leave a trial copy behind that then fails with nothing to fall back to (trial_path_host.rs).
        confirm_before_install();
        // The picker's copy in flash, out of this firmware's way first.
        let mut writes = [(0u32, 0u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1];
        let nw = m.writes(&mut writes);
        let plan = relocate::plan(&mut Unit, &writes[..nw], scratch);
        // Where the picker is kept, after this: what a clean start leaves alone.
        let mut keep = None;
        match plan {
            relocate::Plan::NotStored => {}
            relocate::Plan::Stay(s) => keep = Some(relocate::SLOTS[s]),
            relocate::Plan::Move { from, to } => {
                keep = Some(relocate::SLOTS[if DRY { from } else { to }]);
                log!("picker: ", if DRY { "would move " } else { "moving " }, Hex(relocate::SLOTS[from], 5), " -> ",
                    Hex(relocate::SLOTS[to], 5), if m.footprint_known { "" } else { " (footprint unknown: all of VM)" });
                if !DRY {
                    screens::work(self.canvas, e.name.text(), b"Making room...", 0, 0, BLUE);
                    show(self.canvas);
                    relocate::relocate(&mut Unit, from, to, scratch)
                        .map_err(|_| Failed(b"Couldn't make room: nothing changed", 3021))?;
                }
            }
            relocate::Plan::NoRoom(s) => {
                log!("picker: no free slot (in ", Hex(relocate::SLOTS[s], 5), ")");
                keep = None;
                if !DRY {
                    if !confirm_no_room(self.canvas, e.name.text()) {
                        return Err(Failed(b"Not installed: nothing changed", 3022));
                    }
                    relocate::erase_all(&mut Unit).map_err(|_| Failed(b"Couldn't make room for it", 3023))?;
                    log!("picker: its slots erased");
                    // No copy any more: nothing (the history) is written beside where it was (that is the new
                    // firmware's flash now).
                    self.kept = None;
                    usb().kept_copy = false;
                }
            }
        }
        // A second copy where this firmware will write goes now (a clean start would erase it anyway).
        if !DRY && !self.clean && keep.is_some() {
            let h = relocate::heal(&mut Unit, &writes[..nw], scratch);
            log!("picker: copies for ", e.id.text(), ": ", heal_word(h));
        }
        if self.clean {
            screens::work(self.canvas, e.name.text(), b"Clearing the old saved songs...", 0, 0, ORANGE);
            show(self.canvas);
            let n = install::clean(&m, keep.map(|s| (s, relocate::SLOT_SIZE)), &mut Unit, scratch, DRY)
                .map_err(|x| Failed(x.words(), 3031))?;
            self.cleaned = n;
            log!("clean start: ", if DRY { "would erase " } else { "erased " }, n, " sectors");
        }
        let mut inst = Install::new(&m, DRY, sector, first, scratch).map_err(|x| Failed(x.words(), x.code()))?;
        let url = {
            let mut l = Line::new();
            if m.url.starts_with(b"http://") {
                l.put(m.url);
            } else {
                l.put(self.base.text()).put(m.url);
            }
            l
        };
        let title: &[u8] = if DRY { b"Testing" } else { b"Installing: don't turn off" };
        light(Screen::Progress { done: 0, total: m.sectors });
        screens::work(self.canvas, title, e.name.text(), 0, m.sectors, if DRY { BLUE } else { ORANGE });
        show(self.canvas);
        let mut failed = None;
        let mut shown = 0;
        let canvas = &mut *self.canvas;
        let name = e.name.text();
        let got = self.net.get(&mut self.link, url.text(), &mut |b| {
            if let Err(x) = inst.feed(&mut Unit, b) {
                failed = Some(x);
                return false;
            }
            let (done, total) = inst.progress();
            if done >= shown + 8 || done == total {
                shown = done;
                feed();
                light(Screen::Progress { done, total });
                screens::work(canvas, title, name, done, total, if DRY { BLUE } else { ORANGE });
                hw::send(canvas);
            }
            true
        });
        let s = inst.stats;
        log!(e.id.text(), ": fetched in ", ms().wrapping_sub(t0), " ms; sectors checked ", s.checked, ", same ", s.same, ", ",
            if DRY { "would change " } else { "changed " }, s.changed, ", written ", s.written);
        if let Some(x) = failed {
            log!(e.id.text(), ": stopped: ", x.code(), " after ", s.written, " written");
            return Err(Failed(x.words(), x.code()));
        }
        if let Err(x) = got {
            return Err(Failed(b"The download stopped", x.code()));
        }
        let r = inst.finish(&mut Unit).map_err(|x| Failed(x.words(), x.code()))?;
        log!(e.id.text(), ": done in ", ms().wrapping_sub(t0), " ms; same ", r.same, ", ",
            if DRY { "would change " } else { "changed " }, r.changed, ", written ", r.written, ", hash failures 0");
        Ok(r)
    }

    /// After an install: the radio off, and a real reset, so m-bootloader starts the new firmware as at power-on.
    fn restart(&mut self, name: &[u8]) -> ! {
        let second: &[u8] = if TESTKEYS { self.summary.text() } else { b"The FM-1 restarts with it now" };
        screens::message(self.canvas, b"Installed", name, second, GREEN);
        show(self.canvas);
        // A light running once over the piano keys, then dark (hw::reset puts every LED out too).
        for step in 0..=keys::PIANO {
            light(Screen::Sweep { step });
            hal_delay_us(1_000_000 / (keys::PIANO + 1));
        }
        hw::radio_off(&mut self.link);
        hw::reset()
    }

    /// The page's sound, fetched into the arena as the page opens (before its credits: they come after and check
    /// it), the strip's light running meanwhile; a key stops it. Its length and how long it took, if it came whole.
    /// The arena's thumbnails go first (they come back when a screen wants them), the page's own picture kept in a
    /// high slot; the directory, smoltcp's storage and the credits stay as they are.
    fn preview_fetch(&mut self, i: usize) -> Option<(usize, u32)> {
        self.thumb_out_of_arena(i);
        self.forget_arena_thumbs();
        let url = self.url(self.dir.get(i).id, b".mp3");
        let room = preview::CLIP_MOST.min(ARENA);
        let t0 = ms();
        let (mut n, mut over, mut key, mut drawn) = (0usize, false, false, t0);
        let (canvas, arena) = (&mut *self.canvas, &mut self.b.arena);
        let r = self.net.get(&mut self.link, url.text(), &mut |b| {
            if hw::pending() {
                key = true;
                return false;
            }
            if n + b.len() > room {
                over = true;
                return false;
            }
            arena[n..n + b.len()].copy_from_slice(b);
            n += b.len();
            let now = ms();
            if now.wrapping_sub(drawn) >= 80 {
                drawn = now;
                screens::sound_strip(canvas, screens::Sound::Loading(now.wrapping_sub(t0)));
                hw::send(canvas);
            }
            true
        });
        let t = ms().wrapping_sub(t0);
        if r.is_err() || over || key {
            log!("preview: ", if key { "a key came first" } else if over { "more than its room" } else { "not fetched" }, " (", t, " ms)");
            self.sound = screens::Sound::None;
            return None;
        }
        Some((n, t))
    }

    /// The clip fetched (n bytes in the arena), checked against the full SHA-256 its signed credits give, and played;
    /// the log says what the wait for it was made of.
    fn preview_play(&mut self, i: usize, n: usize, t_fetch: u32, t_info: u32) {
        let t0 = ms();
        let ok = self.preview_of(i).is_some_and(|(want, sha)| n == want && sha256::sha256(&self.b.arena[..n]) == sha);
        let t_sha = ms().wrapping_sub(t0);
        let started = ok && preview::start(&self.b.arena[..n]);
        let t_start = ms().wrapping_sub(t0) - t_sha;
        log!("preview: ", n, " B fetched in ", t_fetch, " ms, credits ", t_info, " ms, SHA-256 ", t_sha, " ms, first decode ", t_start,
            " ms", if started { ", playing" } else if ok { ", no sound" } else { ", not as signed" });
        self.sound = if started { screens::Sound::Playing(0) } else { screens::Sound::None };
        screens::sound_strip(self.canvas, self.sound);
        hw::send(self.canvas);
        self.sound_drawn = ms();
    }

    /// While the page waits: the sound's halves filled, and its strip moved on (about 6 times a second), or taken
    /// away when it has played.
    fn preview_tick(&mut self) {
        preview::pump();
        let screens::Sound::Playing(was) = self.sound else { return };
        let now = preview::progress().map_or(screens::Sound::None, screens::Sound::Playing);
        if now == screens::Sound::None || ms().wrapping_sub(self.sound_drawn) >= 150 && now != screens::Sound::Playing(was) {
            self.sound = now;
            self.sound_drawn = ms();
            screens::sound_strip(self.canvas, now);
            hw::send(self.canvas);
        }
    }

    /// Record i's thumbnail, if it's in an arena slot, moved to the high slot least lately wanted (a preview's clip is
    /// about to take the arena; the page shows it again when it's drawn after).
    fn thumb_out_of_arena(&mut self, i: usize) {
        let Some(k) = self.thumbs.iter().position(|t| usize::from(t.rec) == i) else { return };
        if k >= ARENA_THUMBS {
            return;
        }
        let Some(h) = (ARENA_THUMBS..THUMBS).min_by_key(|&h| self.thumbs[h].used) else { return };
        let len = usize::from(self.thumbs[k].len);
        let from = slot_view(self.b, k, len).as_ptr();
        // Safety: from is len bytes in the arena; the high slot is THUMB_MOST (>= len) bytes apart from it.
        unsafe { core::ptr::copy_nonoverlapping(from, slot_bytes(self.b, h).as_mut_ptr(), len) };
        self.thumbs[h] = self.thumbs[k];
        self.thumbs[k] = NO_SLOT;
    }

    /// The preview's size and full SHA-256, from the signed credits.
    fn preview_of(&self, i: usize) -> Option<(usize, [u8; 32])> {
        let inf = catalog::body(&self.b.info[..self.b.info_len]).ok().and_then(|b| Info::parse(b).ok())?;
        if inf.id != self.dir.get(i).id || inf.preview_bytes == 0 {
            return None;
        }
        let mut sha = [0u8; 32];
        sha.copy_from_slice(inf.preview_sha256);
        Some((inf.preview_bytes as usize, sha))
    }

    /// The preview stopped, if one plays (a key, the page left): it isn't started again on this visit.
    fn preview_stop(&mut self) {
        if let Some(halves) = preview::stop() {
            log!("preview stopped after ", halves, " halves");
        }
    }

    /// Without keys (dry-run builds): the firmware named, or all, checked one after another, all in the log.
    #[cfg(sloppy_dry)]
    fn auto(&mut self, which: &[u8]) -> i32 {
        let (mut ok, mut bad) = (0, 0);
        for i in 0..self.dir.count {
            if which != b"all" && which != self.dir.get(i).id {
                continue;
            }
            match self.one(i) {
                Ok(_) => ok += 1,
                Err(Failed(words, code)) => {
                    log!(self.dir.get(i).id, ": failed ", code, ": ", words);
                    bad += 1;
                }
            }
        }
        log!("auto: ", ok, " checked, ", bad, " failed");
        if ok + bad == 0 {
            log!("auto: no firmware ", which);
            return 6;
        }
        if bad != 0 { 7 } else { 0 }
    }
}

/// How a record stands before the app area is matched: refused by this unit's chip first, then no picker room.
fn fit_of(refused: bool, flags: u8) -> Fit {
    if refused {
        Fit::NotThisChip
    } else if flags & dir::NO_PICKER_ROOM != 0 {
        Fit::NoRoom
    } else {
        Fit::Ok
    }
}

/// The firmware needs the picker's space (relocate::Plan::NoRoom): one clear screen (store policy, picker 0.16),
/// "Installing it removes the store. Back any time: sloppyloops.io/get". PLAY installs (true); REC, or a minute with
/// no key, goes back (false): nothing written. A fresh press only: PLAY still held from the Install hold isn't one.
fn confirm_no_room(c: &mut Canvas, name: &[u8]) -> bool {
    screens::no_room(c, name);
    confirmed(c)
}

/// A clean start (install.rs `clean`) about to erase the current firmware's saved data (store policy rule 3): PLAY
/// goes on, REC (or a minute with no key) back, nothing written.
fn confirm_clean(c: &mut Canvas, name: &[u8]) -> bool {
    screens::clean_start(c, name);
    confirmed(c)
}

fn confirmed(c: &mut Canvas) -> bool {
    show(c);
    light(Screen::Confirm);
    ask(60_000)
}

/// A keep refused (store policy rule 3): a firmware's data where the store would go; nothing written.
const FOREIGN: Failed = Failed(b"This firmware's data is there.", 3311);
/// The way back, always.
const BACK: &[u8] = b"Back any time: sloppyloops.io/get";

/// Why SloppyLoops wasn't kept, for the selfinstall metric's why.
fn keep_why(code: u32) -> &'static [u8] {
    match code {
        3302 => b"room",
        3305 | 3309 => b"net",
        3306 | 3310 => b"image",
        3304 | 3307 => b"flash",
        3303 => b"mem",
        3308 => b"rec",
        3311 => b"foreign",
        _ => b"other",
    }
}

/// What to do with SloppyLoops not kept before an install (not_kept_yet).
enum NotKept {
    Again,
    Anyway,
    Stop,
}

/// SloppyLoops isn't kept on the unit yet and a firmware is about to go on: said plainly. PLAY: keep it again; PLAY held
/// 3 s: install anyway (the FM-1 then starts without SloppyLoops; /get brings it back); REC: stop, nothing changed.
fn not_kept_yet(c: &mut Canvas, k: &mut Keys) -> NotKept {
    screens::message(c, b"Not kept yet", b"SloppyLoops isn't kept yet.", b"An install now leaves it off.", ORANGE);
    screens::ask_bar(c, b"PLAY: keep it first   REC: stop", ORANGE, b"Hold PLAY 3 s: install without it");
    show(c);
    light(Screen::Confirm);
    loop {
        hal_delay_us(POLL_US);
        feed();
        hw::scan(k);
        if k.buttons_pressed & keys::REC != 0 {
            return NotKept::Stop;
        }
        if k.buttons_pressed & keys::PLAY != 0 {
            let t0 = ms();
            light(Screen::Holding);
            while k.buttons & keys::PLAY != 0 {
                if ms().wrapping_sub(t0) >= 3 * HOLD_MS {
                    return NotKept::Anyway;
                }
                hal_delay_us(POLL_US);
                feed();
                hw::scan(k);
            }
            return NotKept::Again;
        }
    }
}

/// What heal did, for the log.
fn heal_word(h: relocate::Heal) -> &'static [u8] {
    match h {
        relocate::Heal::NotStored => b"none stored",
        relocate::Heal::Fine => b"as they should be",
        relocate::Heal::Mirrored(0) => b"a second copy made in slot A",
        relocate::Heal::Mirrored(_) => b"a second copy made in slot B",
        relocate::Heal::Evicted(0) => b"the copy in slot A erased (the firmware writes there)",
        relocate::Heal::Evicted(_) => b"the copy in slot B erased (the firmware writes there)",
        relocate::Heal::Moved(..) => b"moved out of the firmware's way",
        relocate::Heal::AtRisk(_) => b"AT RISK: the only copy is where the firmware writes, no free slot",
        relocate::Heal::Failed => b"failed (what checked still checks)",
    }
}

/// The copy kept in a slot now: the one running (the bootloader said which), else the one it would start.
fn kept_copy(buf: &mut [u8; SECTOR]) -> Option<(u32, u32)> {
    let k = match from_slot() {
        Some(k) => k,
        None => relocate::active(&mut Unit, buf)?,
    };
    Some((relocate::SLOTS[k], relocate::stored_size(&mut Unit, relocate::SLOTS[k])?))
}

// ---- where this picker came from, and its confirmation (fm1-bootloader: the trial start) ----

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

/// The slot the bootloader started this from (an index of relocate::SLOTS; u32::MAX: not from a slot, as from a page
/// or run-ram).
static FROM_SLOT: AtomicU32 = AtomicU32::new(u32::MAX);
/// On trial and not confirmed yet; a screen that waits for keys has been shown; when it started (ms()).
static ON_TRIAL: AtomicBool = AtomicBool::new(false);
static SCREEN_UP: AtomicBool = AtomicBool::new(false);
static STARTED_MS: AtomicU32 = AtomicU32::new(0);
/// Confirmed in this run (for the `update-confirm` metric once the network's there).
static CONFIRMED_NOW: AtomicBool = AtomicBool::new(false);
/// How long it must be up, a screen waiting for keys among it, before it confirms itself.
const CONFIRM_MS: u32 = 5000;
/// A test build's settings, left for the next picker when this one restarts (hw::restart_picker).
static mut TEST_RECORD: [u8; config::SIZE] = [0; config::SIZE];

fn from_slot() -> Option<usize> {
    let k = FROM_SLOT.load(Relaxed) as usize;
    (k < relocate::SLOTS.len()).then_some(k)
}

/// At the start: where this came from (hw::boot_from), whether it's on trial, and the log's line.
fn boot_start() {
    STARTED_MS.store(ms(), Relaxed);
    // The flash interface up first (main hasn't yet): the head is read below.
    if hw::flash().is_none() {
        log!("boot: no flash");
    }
    let Some(base) = hw::boot_from() else {
        log!("boot: not from a slot");
        return;
    };
    let Some(k) = relocate::SLOTS.iter().position(|&b| b == base) else {
        log!("boot: from an unknown place ", Hex(base, 5));
        return;
    };
    FROM_SLOT.store(k as u32, Relaxed);
    match relocate::stored(&mut Unit, base) {
        Some(s) => {
            ON_TRIAL.store(s.trial, Relaxed);
            if s.trial {
                log!("boot: from slot ", Hex(base, 5), ", generation ", u32::from(s.generation), ", version ", u32::from(s.version),
                    ", ON TRIAL, start ", s.used, " of ", relocate::TRIES);
            } else {
                log!("boot: from slot ", Hex(base, 5), ", generation ", u32::from(s.generation), ", version ", u32::from(s.version), ", confirmed");
            }
        }
        None => log!("boot: from slot ", Hex(base, 5), ", its head doesn't check now"),
    }
}

/// A screen waiting for keys is up.
fn screen_up() {
    SCREEN_UP.store(true, Relaxed);
}

/// What the rollout said, for the log.
fn rollout_word(w: rollout::Wait) -> &'static [u8] {
    match w {
        rollout::Wait::Current => b"newest",
        rollout::Wait::FailedHere => b"failed here",
        rollout::Wait::NotStaged => b"no .roll",
        rollout::Wait::Stopped => b"stopped",
        rollout::Wait::TooOld => b"too old",
        rollout::Wait::NoFallback => b"no fall back",
        rollout::Wait::NotYet => b"not yet",
    }
}

/// A screen waiting for keys is up (and, for a key script, the home screen's gate: hw::home_painted).
fn waiting() {
    hw::home_painted();
    SCREEN_UP.store(true, Relaxed);
    confirm_tick();
}

/// The watchdog fed and the keys polled (hw::feed), and the confirmation when it's due.
fn feed() {
    hw::feed();
    confirm_tick();
}

/// On trial, up CONFIRM_MS with a screen waiting for keys: confirmed (relocate::confirm, its head's byte 10).
fn confirm_tick() {
    if !ON_TRIAL.load(Relaxed) || !SCREEN_UP.load(Relaxed) || ms().wrapping_sub(STARTED_MS.load(Relaxed)) < CONFIRM_MS {
        return;
    }
    ON_TRIAL.store(false, Relaxed);
    let Some(k) = from_slot() else { return };
    if NOCONFIRM {
        log!("boot: NOCONFIRM: restart");
        // Safety: written once at the start, read here; the picker is single-threaded.
        hw::restart_picker(Some(unsafe { &*(&raw const TEST_RECORD) }));
    }
    if DRY {
        log!("boot: would confirm slot ", Hex(relocate::SLOTS[k], 5), " (dry run)");
        return;
    }
    let ok = relocate::confirm(&mut Unit, k);
    CONFIRMED_NOW.store(ok, Relaxed);
    log!("boot: confirmed: ", if ok { "yes" } else { "NO (the flash didn't take it)" }, " after ", ms().wrapping_sub(STARTED_MS.load(Relaxed)), " ms");
}

/// The running copy, confirmed before a firmware install writes and resets. A copy on trial that got as far as an
/// install has started up; confirming it here means a reset can't leave it on trial, and the install's clean start
/// (which can take the copy before it, the fall back, away) can't leave a trial copy with nothing to fall back to.
fn confirm_before_install() {
    if DRY || hw::flash().is_none() {
        return;
    }
    let Some(k) = from_slot() else { return };
    if !relocate::stored(&mut Unit, relocate::SLOTS[k]).is_some_and(|s| s.trial) {
        return;
    }
    ON_TRIAL.store(false, Relaxed);
    let ok = relocate::confirm(&mut Unit, k);
    CONFIRMED_NOW.store(ok, Relaxed);
    log!("boot: on trial, confirmed before the install: ", if ok { "yes" } else { "NO (the flash didn't take it)" });
}

/// The settings without `then=` (a test's restart into the kept copy happens once).
fn without_then(rec: &[u8; config::SIZE], out: &mut [u8; config::SIZE]) {
    let n = usize::from(u16::from_le_bytes([rec[8], rec[9]])).min(config::TEXT_MOST);
    let mut text = [0u8; config::TEXT_MOST];
    let mut m = 0;
    for line in rec[16..16 + n].split(|&b| b == b'\n') {
        if line.is_empty() || line.starts_with(b"then=") {
            continue;
        }
        text[m..m + line.len()].copy_from_slice(line);
        text[m + line.len()] = b'\n';
        m += line.len() + 1;
    }
    if config::build(&text[..m], out).is_none() {
        out.copy_from_slice(rec);
    }
}

/// The keep sector beside `kept` (base, size) written with its history, its settings and/or its boot settings
/// replaced, the rest as it was: whether it took. `buf`: a sector's room.
fn keep_write(kept: (u32, u32), hist: Option<&[u8; history::BYTES]>, settings: Option<&[u8; config::SIZE]>, prefs: Option<&relocate::Prefs>,
    buf: &mut [u8; SECTOR]) -> bool {
    relocate::read_keep(&mut Unit, kept.0, kept.1, buf);
    if let Some(h) = hist {
        buf[..history::BYTES].copy_from_slice(h);
    }
    if let Some(s) = settings {
        relocate::put_settings(buf, s);
    }
    if let Some(p) = prefs {
        buf[relocate::KEEP_BOOT..relocate::KEEP_BOOT + relocate::BOOT_PREFS].copy_from_slice(&p.record());
    }
    // A second copy of the same picker gets the same keep sector (it runs if the first is lost).
    for &base in &relocate::SLOTS {
        if base != kept.0 && relocate::stored_size(&mut Unit, base) == Some(kept.1) && relocate::keep_ours(&mut Unit, base, kept.1)
            && !relocate::write_keep(&mut Unit, base, kept.1, buf)
        {
            log!("keep: the second copy's not written");
        }
    }
    relocate::write_keep(&mut Unit, kept.0, kept.1, buf)
}

/// The boot settings beside the kept copy (relocate::Prefs; none kept, or none written yet: the defaults).
fn read_prefs(scratch: &mut [u8; SECTOR]) -> relocate::Prefs {
    let Some((base, n)) = kept_copy(scratch) else { return relocate::Prefs::DEFAULT };
    let Some(at) = relocate::keep_at(base, n) else { return relocate::Prefs::DEFAULT };
    let mut r = [0u8; relocate::BOOT_PREFS];
    if !Unit.read(at + relocate::KEEP_BOOT as u32, &mut r) {
        return relocate::Prefs::DEFAULT;
    }
    relocate::Prefs::parse(&r).unwrap_or(relocate::Prefs::DEFAULT)
}

/// The boot settings kept beside the kept copy (and its second copy): whether it took.
fn write_prefs(p: &relocate::Prefs, scratch: &mut [u8; SECTOR]) -> bool {
    if DRY {
        log!("prefs: not written (dry run)");
        return true;
    }
    let ok = kept_copy(scratch).is_some_and(|k| keep_write(k, None, None, Some(p), scratch));
    log!("prefs: splash ", u32::from(p.splash), ", early ", u32::from(p.early), ", failed ", p.failed, if ok { ", kept" } else { ", NOT kept" });
    ok
}

/// PLAY held HOLD_MS (true), or REC or a minute (false).
fn held_play() -> bool {
    loop {
        if !ask(60_000) {
            return false;
        }
        let t0 = ms();
        light(Screen::Holding);
        let mut k = Keys::default();
        loop {
            feed();
            hw::scan(&mut k);
            if k.buttons & keys::PLAY == 0 {
                light(Screen::Confirm);
                break;
            }
            if ms().wrapping_sub(t0) >= HOLD_MS {
                return true;
            }
            hal_delay_us(POLL_US / 2);
        }
    }
}

/// "Remove SloppyLoops?" (hold PLAY): its copies and keep sectors erased (relocate::erase_all). None: not confirmed;
/// else whether it worked.
fn remove_copies(c: &mut Canvas) -> Option<bool> {
    screens::message(c, b"Remove SloppyLoops?", b"Your firmware and its sounds stay.", b"Put it back any time at sloppyloops.io/get", ORANGE);
    c.bar(b"Hold PLAY: remove   REC: keep it", ORANGE, b"");
    show(c);
    light(Screen::Confirm);
    if !held_play() {
        return None;
    }
    let ok = DRY || relocate::erase_all(&mut Unit).is_ok();
    log!("remove: ", if ok { "done" } else { "FAILED" }, if DRY { " (dry run: nothing erased)" } else { "" });
    Some(ok)
}

/// After remove_copies: what happened; when removed, a reset into the firmware.
fn removed(c: &mut Canvas, ok: bool, link: Option<&mut hw::Link>) {
    screens::message(c, if ok { b"SloppyLoops removed" } else { b"Not removed" },
        if ok { b"Your FM-1 now starts your firmware." } else { b"The FM-1's memory didn't take it." }, b"", if ok { GREEN } else { RED });
    show(c);
    any_key(8_000);
    if ok && !DRY {
        if let Some(l) = link {
            hw::radio_off(l);
        }
        hw::reset();
    }
}

/// Settings' actions the caller does (settings_menu).
const SET_CHECK: usize = 2;
const SET_ABOUT: usize = 3;
const SET_REMOVE: usize = 4;

/// Settings without the catalog (GLO on a WiFi problem or stop screen): settings_menu, Remove done here.
fn offline_settings(c: &mut Canvas) {
    let mut sel = 0;
    while settings_menu(c, false, &mut sel) == Some(SET_REMOVE) {
        if let Some(ok) = remove_copies(c) {
            removed(c, ok, None);
        }
    }
}

/// Settings (GLO): Splash at start, Early updates, then (`online`, the catalog there) Check for updates and About, and
/// Remove SloppyLoops (hold PLAY: the copies erased, a reset into the firmware). SELECT or OCT-/+ moves, PLAY changes
/// or opens, REC back (None). The toggles are done here; Check, About and Remove are returned (SET_*). Without the
/// catalog (a WiFi problem screen, a stop screen: GLO there) too, so broken WiFi never keeps SloppyLoops on a unit.
fn settings_menu(c: &mut Canvas, online: bool, sel: &mut usize) -> Option<usize> {
    let mut scratch = [0u8; SECTOR];
    loop {
        let p = read_prefs(&mut scratch);
        let kept = kept_copy(&mut scratch).is_some();
        let on_off = |b: bool| -> &'static [u8] { if b { b"On" } else { b"Off" } };
        let all: [(&[u8], &[u8]); 5] = [
            (b"Splash at start", if kept { on_off(p.splash) } else { b"-" }),
            (b"Early updates", if kept { on_off(p.early) } else { b"-" }),
            (b"Check for updates", b""),
            (b"About this FM-1", b""),
            (b"Remove SloppyLoops", b""),
        ];
        // Offline: rows 0, 1, 4.
        let map: &[usize] = if online { &[0, 1, 2, 3, 4] } else { &[0, 1, 4] };
        let mut rows: [(&[u8], &[u8]); 5] = [(b"", b""); 5];
        for (r, &i) in rows.iter_mut().zip(map) {
            *r = all[i];
        }
        let n = map.len();
        screens::settings(c, &rows[..n], *sel, if kept { b"" } else { b"Keep SloppyLoops on the FM-1 to change these" });
        show(c);
        light(Screen::Networks);
        screen_up();
        let mut k = Keys::default();
        hw::scan(&mut k);
        let chosen = loop {
            feed();
            hw::scan(&mut k);
            let d = along(&k);
            if d != 0 {
                *sel = (*sel as i32 + d).rem_euclid(n as i32) as usize;
                break None;
            }
            if k.buttons_pressed & keys::REC != 0 {
                return None;
            }
            if k.buttons_pressed & keys::PLAY != 0 {
                break Some(map[*sel]);
            }
            idle();
            hal_delay_us(POLL_US);
        };
        match chosen {
            Some(0) if kept => {
                write_prefs(&relocate::Prefs { splash: !p.splash, ..p }, &mut scratch);
            }
            Some(1) if kept => {
                write_prefs(&relocate::Prefs { early: !p.early, ..p }, &mut scratch);
            }
            Some(a @ (SET_CHECK | SET_ABOUT | SET_REMOVE)) => return Some(a),
            _ => {}
        }
    }
}

/// Stopped: what happened and what to do, in plain words (the code only in the log), until a key or 30 s.
fn fail(c: &mut Canvas, title: &[u8], line: &[u8], todo: &[u8], code: u32) -> i32 {
    log!("stopped: ", line, " (", code, ")");
    loop {
        screens::message(c, title, line, todo, RED);
        c.bar(b"GLO: settings", DIM, b"");
        show(c);
        light(Screen::Failed);
        // Any key goes on, GLO opens Settings (Remove SloppyLoops among them), at most 30 s.
        screen_up();
        let (mut k, t0) = (Keys::default(), ms());
        hw::scan(&mut k);
        let mut settings = false;
        while ms().wrapping_sub(t0) < 30_000 {
            feed();
            hw::scan(&mut k);
            if k.buttons_pressed & keys::GLO != 0 {
                settings = true;
                break;
            }
            if k.buttons_pressed != 0 || k.piano_pressed != 0 {
                break;
            }
            hal_delay_us(POLL_US);
        }
        if !settings {
            return code as i32;
        }
        offline_settings(c);
    }
}

/// The networks heard (net.rs's scan: strongest first, hidden ones left out), for the list and the page.
struct Nets {
    n: usize,
    names: [[u8; 32]; wire::SCAN_MOST],
    lens: [u8; wire::SCAN_MOST],
    security: [u8; wire::SCAN_MOST],
    rssi: [i8; wire::SCAN_MOST],
    channel: [u8; wire::SCAN_MOST],
}

impl Nets {
    /// A scan (~2 s), answered to the page too if it asked for one (wire.rs SCAN).
    fn heard() -> Nets {
        let mut l = Nets { n: 0, names: [[0; 32]; wire::SCAN_MOST], lens: [0; wire::SCAN_MOST], security: [0; wire::SCAN_MOST],
            rssi: [0; wire::SCAN_MOST], channel: [0; wire::SCAN_MOST] };
        hw::scan_networks(&mut |name: &[u8], security: u8, rssi: i8, channel: u8| {
            let n = l.n;
            if n < wire::SCAN_MOST && !name.is_empty() {
                let k = name.len().min(32);
                l.names[n][..k].copy_from_slice(&name[..k]);
                (l.lens[n], l.security[n], l.rssi[n], l.channel[n]) = (k as u8, security, rssi, channel);
                l.n += 1;
            }
        });
        log!("wifi: ", l.n, " networks heard");
        if core::mem::take(&mut usb().scan_asked) {
            let mut b = [0u8; wire::BODY_OUT_MOST];
            (b[0], b[1]) = (wire::ACCEPTED, l.n as u8);
            let mut at = 2;
            for j in 0..l.n {
                at = wire::scan_entry(&mut b, at, l.name(j), l.security[j], l.rssi[j], why::bars(l.rssi[j]), l.channel[j]);
            }
            usb_send(wire::SCAN, &b[..at]);
        }
        l
    }

    fn name(&self, j: usize) -> &[u8] {
        &self.names[j][..usize::from(self.lens[j])]
    }
}

/// WiFi set up on the unit: the networks heard (strongest first), one picked, its password typed on the piano keys
/// (kit/textentry.rs, all symbols), into ssid and pass: false if REC left it. The page's JOIN and SCAN are taken here
/// too (wire.rs).
fn setup_wifi(c: &mut Canvas, ssid: &mut Line, pass: &mut Line) -> bool {
    let mut k = Keys::default();
    'scan: loop {
        light(Screen::Busy);
        screens::work(c, b"Pick your WiFi", b"Listening for networks...", 0, 0, BLUE);
        show(c);
        let nets = Nets::heard();
        let n = nets.n;
        let mut sel = usize::from(n > 0);
        let note: &[u8] = if n == 0 { b"None heard: is the router on?" } else { b"Network missing? The FM-1 only sees 2.4 GHz" };
        loop {
            light(Screen::Networks);
            screens::networks(c, n, &|j| (nets.name(j), nets.security[j], why::bars(nets.rssi[j])), sel, note);
            show(c);
            // A screen waiting for keys: a test's key script starts here too (as at the first home screen).
            waiting();
            loop {
                feed();
                hw::scan(&mut k);
                if k.buttons_pressed != 0 || k.turned.iter().any(|&t| t != 0) {
                    break;
                }
                match usb_serve(true, ssid, pass) {
                    Some(Ask::Join) => return true,
                    Some(Ask::Scan) => continue 'scan,
                    None => {}
                }
                hal_delay_us(POLL_US);
            }
            if k.buttons_pressed & keys::REC != 0 {
                return false;
            }
            let along = along(&k);
            if along != 0 {
                sel = (sel as i32 + along).clamp(0, n as i32) as usize;
                continue;
            }
            if k.buttons_pressed & keys::PLAY == 0 {
                continue;
            }
            if sel == 0 {
                continue 'scan;
            }
            let j = sel - 1;
            *ssid = Line::new();
            ssid.put(nets.name(j));
            *pass = Line::new();
            if nets.security[j] == crate::network::OPEN {
                return true;
            }
            // The password, on the piano keys (REC: back to the list).
            if type_password(c, &mut k, ssid, pass) {
                return true;
            }
        }
    }
}

/// The password of `ssid` typed on the piano keys (kit/textentry.rs, all symbols) into pass: false if REC left it.
/// The page's JOIN is taken here too (its network then in ssid and pass: true), and its SCAN answered.
fn type_password(c: &mut Canvas, k: &mut Keys, ssid: &mut Line, pass: &mut Line) -> bool {
    kit::textentry::all_symbols(true);
    let mut typed = [0u8; 64];
    let mut note: &[u8] = b"";
    // Shown as typed (a beginner sees what the keys did); SELECT hides it.
    let mut shown = true;
    loop {
        let tl = typed.iter().position(|&b| b == 0).unwrap_or(63);
        light(Screen::Password);
        let drawn = kit::textentry::layer(k.buttons);
        screens::password(c, ssid.text(), &typed[..tl], drawn, k.piano, shown, note);
        show(c);
        loop {
            feed();
            hw::scan(k);
            if k.turned[keys::ENC_SELECT] != 0 {
                shown = !shown;
                break;
            }
            // A key, or OCT- / OCT+ held or let go: the layer's chip lights as it changes, before any key is typed.
            if k.buttons_pressed != 0 || k.piano_pressed != 0 || kit::textentry::layer(k.buttons) != drawn {
                break;
            }
            match usb_serve(true, ssid, pass) {
                Some(Ask::Join) => return true,
                Some(Ask::Scan) => {
                    Nets::heard();
                }
                None => {}
            }
            hal_delay_us(POLL_US);
        }
        if k.buttons_pressed & keys::REC != 0 {
            return false;
        }
        if k.buttons_pressed & keys::PLAY != 0 {
            if (8..=63).contains(&tl) {
                *pass = Line::new();
                pass.put(&typed[..tl]);
                return true;
            }
            note = b"A WiFi password has 8 or more";
            continue;
        }
        note = b"";
        kit::textentry::type_keys(&mut typed, 63, k.piano_pressed, kit::textentry::layer(k.buttons));
    }
}

/// Where the WiFi screens go next (connect).
#[derive(Clone, Copy, PartialEq)]
enum Next {
    /// The list of networks heard.
    Pick,
    /// The password of the network named, typed again.
    Password,
    /// Joining the network named.
    Join,
}

/// The network named in ssid and pass joined, or another chosen on the unit, until one works (`next`: where to
/// begin): the link, the lease and smoltcp's seed; None if REC left the list (the picker stops). `chosen_here`: the
/// network or its password came from the unit's screens (it's kept once the catalog comes).
/// `fallback`: another network to try once, at once, if this one doesn't join (the one kept before it). Three failed
/// joins in a row to one network, and the next waits BACKOFF_S first (routers that block a station after repeated
/// failures don't lock the FM-1 out), saying so (and the page: STEP_BACKOFF).
fn connect(c: &mut Canvas, ssid: &mut Line, pass: &mut Line, chosen_here: &mut bool, mut next: Next, fallback: &mut Option<(Line, Line)>)
    -> Option<(hw::Link, Lease, u64, Heard)> {
    let mut fails = 0u32;
    let mut failed_on = Line::new();
    if next != Next::Join {
        usb().keep = None;
    }
    loop {
        usb().state = wire::STATE_CHOOSING;
        // Chosen on the unit, or sent by the page (wire.rs JOIN: its own say whether to keep it).
        match next {
            Next::Pick => {
                if !setup_wifi(c, ssid, pass) {
                    return None;
                }
                *chosen_here = usb().keep.unwrap_or(true);
            }
            Next::Password => {
                let mut k = Keys::default();
                hw::scan(&mut k);
                if !type_password(c, &mut k, ssid, pass) {
                    next = Next::Pick;
                    continue;
                }
                *chosen_here = usb().keep.unwrap_or(true);
            }
            Next::Join => {
                if let Some(keep) = usb().keep {
                    *chosen_here = keep;
                }
            }
        }
        usb().keep = None;
        if failed_on.text() != ssid.text() {
            fails = 0;
        }
        if fails >= 3 {
            backoff(c);
            fails = 2;
        }
        light(Screen::Busy);
        screens::work(c, b"Connecting to WiFi", ssid.text(), 0, 0, BLUE);
        show(c);
        let u = usb();
        u.state = wire::STATE_JOINING;
        let n = ssid.text().len().min(32);
        u.ssid[..n].copy_from_slice(&ssid.text()[..n]);
        u.ssid_n = n as u8;
        let (r, heard) = hw::join(ssid.text(), pass.text(), &mut |step| usb_send(wire::STEP, &[step]));
        match r {
            Ok((link, lease, seed)) => return Some((link, lease, seed, heard)),
            Err(w) => {
                log!("failed: WiFi, why ", w as u32, " at ", i32::from(heard.rssi), " dBm (3)");
                usb_result(w, &heard, 0);
                fails += 1;
                failed_on = Line::new();
                failed_on.put(ssid.text());
                if let Some((fs, fp)) = fallback.take() {
                    log!("wifi: trying the network kept before");
                    (*ssid, *pass, next) = (fs, fp, Next::Join);
                    continue;
                }
                next = match problem(c, w, ssid, pass, false) {
                    1 if why::password_cure(w) => Next::Password,
                    1 | 3 => Next::Join,
                    _ => Next::Pick,
                };
            }
        }
    }
}

/// After failed joins in a row to one network, the next waits this long.
const BACKOFF_S: u32 = 15;

/// A wait before trying again (connect), said on the screen with its progress; the page's HELLO is answered meanwhile.
fn backoff(c: &mut Canvas) {
    log!("wifi: 3 tries in a row: waiting ", BACKOFF_S, " s");
    usb_send(wire::STEP, &[wire::STEP_BACKOFF, BACKOFF_S as u8]);
    light(Screen::Busy);
    let t0 = ms();
    let mut shown = u32::MAX;
    loop {
        let gone = ms().wrapping_sub(t0) / 1000;
        if gone >= BACKOFF_S {
            return;
        }
        if gone != shown {
            shown = gone;
            screens::work(c, b"Waiting a moment", b"Many tries: so the router won't block it", gone, BACKOFF_S, BLUE);
            show(c);
        }
        feed();
        if hw::usb_waiting() {
            let (mut a, mut b) = (Line::new(), Line::new());
            usb_serve(false, &mut a, &mut b);
        }
        hal_delay_us(POLL_US);
    }
}

// ---- WiFi setup over USB with the web installer (wire.rs; docs/WEB-INSTALLER.md section 7) ----

/// What the page is told about the picker (HELLO), and what its last JOIN asked.
struct UsbState {
    state: u8,
    last: u8,
    rssi: i8,
    channel: u8,
    ip: u32,
    kept_copy: bool,
    ssid: [u8; 32],
    ssid_n: u8,
    /// The last JOIN's say on keeping the network (None: none came from the page).
    keep: Option<bool>,
    /// A SCAN waits for its answer (the next scan of the networks sends it).
    scan_asked: bool,
}

static USB: kit::Global<UsbState> = kit::Global::new(UsbState {
    state: wire::STATE_STARTING,
    last: 0xFF,
    rssi: 0,
    channel: 0,
    ip: 0,
    kept_copy: false,
    ssid: [0; 32],
    ssid_n: 0,
    keep: None,
    scan_asked: false,
});

fn usb() -> &'static mut UsbState {
    // Safety: the picker is one thread; nothing here holds it across a call that takes it again.
    unsafe { USB.get() }
}

/// A message to the page (nothing if no host is there).
fn usb_send(cmd: u8, body: &[u8]) {
    let mut raw = [0u8; wire::RAW_OUT_MOST];
    let n = wire::frame(cmd, body, &mut raw);
    hw::usb_send(&raw[..n]);
}

/// How a join ended, to the page: the code (why.rs: Ok once the catalog came, or why not), and what the join heard.
fn usb_result(w: Why, heard: &Heard, ip: u32) {
    let u = usb();
    (u.last, u.rssi, u.channel, u.ip) = (w as u8, heard.rssi, heard.channel, ip);
    let mut b = [0u8; 11];
    let n = wire::result(&mut b, w as u8, heard.step, heard.rssi, heard.channel, heard.refused, ip);
    usb_send(wire::RESULT, &b[..n]);
}

/// What the page asks of the WiFi screens.
enum Ask {
    /// The networks heard (usb().scan_asked: the next scan answers).
    Scan,
    /// Join the network now in ssid and pass.
    Join,
}

/// A request from the page, if one waits: HELLO answered here; SCAN and JOIN given back when `choosing` (on a WiFi
/// screen: a JOIN's network into ssid and pass, accepted), else answered BUSY; anything else refused as MIDI mode does.
fn usb_serve(choosing: bool, ssid: &mut Line, pass: &mut Line) -> Option<Ask> {
    let mut raw = [0u8; wire::RAW_IN_MOST];
    let n = hw::usb_take(&mut raw);
    if n == 0 {
        return None;
    }
    let mut body = [0u8; wire::BODY_IN_MOST];
    let Some((cmd, len)) = wire::parse(&raw[..n], &mut body) else {
        log!("usb: a message that isn't ours, ", n, " B");
        return None;
    };
    let u = usb();
    match cmd {
        wire::HELLO => {
            let mut out = [0u8; 64];
            let st = wire::Status { version: VERSION_NUM, state: u.state, last: u.last, dry: DRY, kept_copy: u.kept_copy, rssi: u.rssi,
                channel: u.channel, ip: u.ip, ssid: &u.ssid[..usize::from(u.ssid_n)] };
            let k = wire::status(&st, &mut out);
            usb_send(wire::HELLO, &out[..k]);
            None
        }
        wire::SCAN | wire::JOIN if !choosing => {
            usb_send(cmd, &[wire::BUSY]);
            None
        }
        wire::SCAN => {
            u.scan_asked = true;
            Some(Ask::Scan)
        }
        wire::JOIN => match wire::parse_join(&body[..len]) {
            None => {
                usb_send(wire::JOIN, &[wire::BAD]);
                None
            }
            Some(j) => {
                *ssid = Line::new();
                ssid.put(j.ssid);
                *pass = Line::new();
                pass.put(j.password);
                u.keep = Some(j.keep);
                log!("usb: join asked, ", j.ssid.len(), " B name, keep ", u8::from(j.keep));
                usb_send(wire::JOIN, &[wire::ACCEPTED]);
                Some(Ask::Join)
            }
        },
        _ => {
            usb_send(wire::REFUSED, &[1]);
            None
        }
    }
}

/// Nothing to do in the store: a key script's `wait idle` ends, and the page's HELLO is answered (SCAN, JOIN: busy).
fn idle() {
    hw::idle();
    if hw::usb_waiting() {
        let (mut a, mut b) = (Line::new(), Line::new());
        usb_serve(false, &mut a, &mut b);
    }
}

/// What went wrong (why.rs) on its screen, until PLAY (1: try again, or type the password when that's the cure), a
/// turn of SELECT or -/+ (2: another network) or REC (0: back).
/// The page's JOIN (3: its network now in ssid and pass) is taken here too, and its SCAN: answered here while not
/// `joined`, else (a scan leaves the network) 2, the list, whose scan answers it.
fn problem(c: &mut Canvas, w: Why, ssid: &mut Line, pass: &mut Line, joined: bool) -> u32 {
    let (title, said, todo) = why::words(w);
    let keys: &[u8] =
        if why::password_cure(w) { b"PLAY: type it   SELECT: other WiFi   REC: back" } else { b"PLAY: try again   SELECT: other WiFi   REC: back" };
    // Every WiFi problem names the other way to fix it: the website, over the cable (wire.rs).
    let note: &[u8] = if (w as u8) < Why::NoDns as u8 { b"Or fix it at sloppyloops.io/get, by cable" } else { b"GLO: settings" };
    screens::problem(c, title, said, todo, note, keys);
    show(c);
    light(Screen::Retry { other: true });
    usb().state = wire::STATE_CHOOSING;
    // A screen waiting for keys: a test's key script goes on from here too.
    waiting();
    let mut k = Keys::default();
    let t0 = ms();
    hw::scan(&mut k);
    while ms().wrapping_sub(t0) < 600_000 {
        feed();
        hw::scan(&mut k);
        if k.buttons_pressed & keys::PLAY != 0 {
            return 1;
        }
        if along(&k) != 0 {
            return 2;
        }
        if k.buttons_pressed & keys::REC != 0 {
            return 0;
        }
        if k.buttons_pressed & keys::GLO != 0 {
            // Settings without the catalog, then this screen again.
            offline_settings(c);
            screens::problem(c, title, said, todo, note, keys);
            show(c);
            light(Screen::Retry { other: true });
            hw::scan(&mut k);
            continue;
        }
        match usb_serve(true, ssid, pass) {
            Some(Ask::Join) => return 3,
            Some(Ask::Scan) if joined => return 2,
            Some(Ask::Scan) => {
                Nets::heard();
            }
            None => {}
        }
        hal_delay_us(POLL_US);
    }
    0
}

/// Waits for any key or turn, at most `most_ms`.
fn any_key(most_ms: u32) {
    screen_up();
    let mut k = Keys::default();
    let t0 = ms();
    hw::scan(&mut k);
    while ms().wrapping_sub(t0) < most_ms {
        feed();
        hw::scan(&mut k);
        // A page talking over USB (wire.rs) goes on too: someone is at the computer.
        if k.buttons_pressed != 0 || k.piano_pressed != 0 || k.turned.iter().any(|&t| t != 0) || hw::usb_waiting() {
            return;
        }
        hal_delay_us(POLL_US);
    }
}

/// Waits for PLAY (true) or REC (false) at most `most_ms` (then false).
fn ask(most_ms: u32) -> bool {
    screen_up();
    let mut k = Keys::default();
    let t0 = ms();
    hw::scan(&mut k);
    while ms().wrapping_sub(t0) < most_ms {
        feed();
        hw::scan(&mut k);
        if k.buttons_pressed & keys::PLAY != 0 {
            return true;
        }
        if k.buttons_pressed & keys::REC != 0 {
            return false;
        }
        hal_delay_us(POLL_US);
    }
    false
}

/// The picker, from its settings to the end: the splash, joining the network, the catalog, then the screens until an
/// install restarts the unit (hw::reset) or REC leaves (the code returned). Its hardware is crate::hw's: the unit's
/// in main.rs, a simulated one in tests/sloppy_demo_host.rs.
pub fn run(c: &'static mut Canvas, b: &'static mut Bufs, storage: &'static mut Storage<'static>) -> i32 {
    // Where this came from (the bootloader's word), and whether it's on trial (confirmed once up: confirm_tick).
    boot_start();
    light(Screen::Busy);
    screens::message(c, b"SLOPPYLOOPS", b"Firmware picker", b"", BLUE);
    show(c);
    hal_delay_us(500_000);
    // The record is copied, as the picker borrows the buffers whole. Not given one in RAM (a loader's), and the file's
    // names no network: the network chosen on this unit before, kept beside the stored copy (relocate::settings_at).
    // The kept network (it worked last) wins over the file's, and the one before it (or the file's) is tried if it
    // doesn't join now (relocate::start_settings).
    let (mut record, mut spare) = ([0u8; config::SIZE], [0u8; config::SIZE]);
    let has_spare = {
        let mut scratch = [0u8; SECTOR];
        let have = hw::flash().is_some()
            && kept_copy(&mut scratch).is_some_and(|(base, n)| relocate::read_keep(&mut Unit, base, n, &mut scratch).1);
        relocate::start_settings(&b.record, b.from_ram, have.then_some(&scratch), &mut record, &mut spare)
    };
    let mut fallback = None;
    if let (true, Ok(f)) = (has_spare, config::parse(&spare)) {
        let (mut fs, mut fp) = (Line::new(), Line::new());
        fs.put(f.ssid);
        fp.put(f.password);
        fallback = Some((fs, fp));
    }
    log!("settings: ", if b.from_ram { "from RAM" } else if record != b.record { "the kept network" } else { "the file's" },
        if has_spare { ", another to fall back on" } else { "" });
    let cfg = match config::parse(&record) {
        Ok(cfg) => cfg,
        Err(p) => return fail(c, b"Set up WiFi", b"This picker has no WiFi settings yet", b"Add them with the setup page, then start again", 2 + 100 * p as u32),
    };
    #[cfg(sloppy_dry)]
    let auto = cfg.auto;
    if TESTKEYS || DRY {
        // Safety: written once here, before anything reads it; the picker is single-threaded.
        without_then(&record, unsafe { &mut *(&raw mut TEST_RECORD) });
        // (Its own settings, from RAM or from the file run-ram sent.)
        if cfg.then == b"slot" {
            log!("test: then=slot");
            hw::restart_picker(Some(unsafe { &*(&raw const TEST_RECORD) }));
        }
    }
    #[cfg(sloppy_keys)]
    if !cfg.keys.is_empty() {
        hw::script(cfg.keys);
    }
    // The history after the kept copy (history.rs): what was installed before, and whether the welcome was seen.
    let mut hist = [0u8; history::BYTES];
    let mut kept = None;
    if hw::flash().is_some() {
        let mut scratch = [0u8; SECTOR];
        kept = kept_copy(&mut scratch).filter(|&(base, n)| relocate::keep_at(base, n).is_some());
        if let Some((base, n)) = kept {
            if relocate::read_keep(&mut Unit, base, n, &mut scratch).0 {
                hist.copy_from_slice(&scratch[..history::BYTES]);
            }
        }
    }
    let welcomed = history::valid(&hist);
    usb().kept_copy = kept.is_some();
    // The welcome (two pages, any key goes on), unless nobody is at the keys (a test's script, a dry run's auto).
    #[cfg(sloppy_keys)]
    let unattended = !cfg.keys.is_empty() || !cfg.auto.is_empty();
    #[cfg(not(sloppy_keys))]
    let unattended = false;
    if !unattended && !welcomed {
        for page in 0..2 {
            screens::welcome(c, page);
            show(c);
            light(Screen::AnyKey);
            any_key(120_000);
        }
        // Seen: remembered beside the kept copy (an empty history), so it isn't shown again.
        if let (Some(k), false) = (kept, DRY) {
            hist[..8].copy_from_slice(history::MAGIC);
            let mut scratch = [0u8; SECTOR];
            if !keep_write(k, Some(&hist), None, None, &mut scratch) {
                log!("history: not kept");
            }
        }
    }
    let Some((jedec, chip_key)) = hw::flash() else {
        return fail(c, b"Memory", b"The FM-1's memory didn't answer", b"Turn the FM-1 off and on, then try again", 9);
    };
    log!("flash chip ", Hex(jedec, 6), ", chip key ", Hex(u32::from(chip_key), 4), if DRY { ", DRY RUN build" } else { ", install build" });
    // The network: the settings', or chosen here (none named, or it didn't work and another is picked), then kept.
    let (mut ssid, mut pass) = (Line::new(), Line::new());
    ssid.put(cfg.ssid);
    pass.put(cfg.password);
    let mut chosen_here = false;
    let first = if ssid.text().is_empty() { Next::Pick } else { Next::Join };
    let Some((mut link, lease, seed, mut heard)) = connect(c, &mut ssid, &mut pass, &mut chosen_here, first, &mut fallback) else { return 3 };
    let net = Net::new(storage, &mut link, &lease, seed);
    let mut base = Line::new();
    let cut = cfg.url.iter().rposition(|&ch| ch == b'/').map_or(cfg.url.len(), |i| i + 1);
    base.put(&cfg.url[..cut]);
    let mut index_url = Line::new();
    index_url.put(cfg.url);
    let dir_buf = hw::dir_buf();
    let mut p = Picker { canvas: c, keys: Keys::default(), net, link, b, dir: Dir::new(dir_buf), base, index_url, pages: 0, loaded: 0, hashed: false,
        page_sha: [[0; 32]; catalog::PAGES_MOST], grew: false, app_hashes: [(0, [0; 4]); 8], hashes_kept: 0,
        snaps: core::array::from_fn(|_| sha256::Sha256::new()), snapped: 0, last_input: 0, list_drawn: None, thumb_came: None,
        go_home: false, scroll: 0, ssid, ip: lease.ip, serial: 0, pending_metric: Line::new(), install_t0: 0, cleaned: 0, summary: Line::new(), hist, kept, keep_rec: [0; config::SIZE], want_keep: cfg.install == b"1",
        jedec, chip_key, thumbs: [NO_SLOT; THUMBS], tick: 0, thumb_hits: 0, thumb_fetches: 0, key_at: None, clean: false,
        sound: screens::Sound::None, sound_drawn: 0, thumb_failed: [(u16::MAX, 0); 4], thumb_failed_k: 0 };
    let code = 'done: {
        loop {
            light(Screen::Busy);
            screens::work(p.canvas, b"Getting the firmware list", b"Just a moment...", 0, 0, BLUE);
            show(p.canvas);
            usb().state = wire::STATE_CATALOG;
            usb_send(wire::STEP, &[wire::STEP_CATALOG]);
            match p.load_catalog() {
                Ok(()) => {
                    usb_result(Why::Ok, &heard, p.ip);
                    usb().state = wire::STATE_STORE;
                    break;
                }
                Err(Failed(w, code)) => {
                    let why = why::of_catalog(code);
                    log!("failed: ", w, " (", code, "), why ", why as u32);
                    usb_result(why, &heard, 0);
                    p.dir.undo((0, 0, 0));
                    let mut asked = (Line::new(), Line::new());
                    let r = problem(p.canvas, why, &mut asked.0, &mut asked.1, true);
                    if r == 3 {
                        // The page's network: joined at once, kept as it says.
                        (p.ssid, pass) = asked;
                        hw::radio_off(&mut p.link);
                        let Some((link, lease, _, h)) = connect(p.canvas, &mut p.ssid, &mut pass, &mut chosen_here, Next::Join, &mut None) else {
                            break 'done code as i32;
                        };
                        (p.link, heard, p.ip) = (link, h, lease.ip);
                        p.net.renew(&lease);
                    } else if r != 1 {
                        // Another network (or back to the list): this one left, the stack moved to the new one.
                        hw::radio_off(&mut p.link);
                        let Some((link, lease, _, h)) = connect(p.canvas, &mut p.ssid, &mut pass, &mut chosen_here, Next::Pick, &mut None) else {
                            break 'done code as i32;
                        };
                        heard = h;
                        p.link = link;
                        p.net.renew(&lease);
                        p.ip = lease.ip;
                    }
                }
            }
        }
        p.find_installed(0);
        p.metric(b"start", b"", b"", None, true);
        // An update that didn't come up (its tries used, this copy started instead): reported, and its version not
        // taken by itself again.
        p.after_trial();
        // Kept on this FM-1 yet, and the newest? (selfinstall.rs: offered, or done at once with install=1; an update
        // by itself, as the rollout says.)
        let mut keep = [0u8; config::SIZE];
        if config::keep_record(&mut keep, p.ssid.text(), pass.text(), cfg.url) {
            p.keep_rec = keep;
            // A network chosen here: kept in the stored copy's settings (a new copy beside it, then the old head).
            let saved = if chosen_here { p.remember(&keep) } else { wire::SAVED_NO_COPY };
            // Not while on trial: it first has to confirm itself (it does within seconds, before the catalog's in).
            let stored_now = !ON_TRIAL.load(Relaxed) && p.offer_self(&keep, cfg.install == b"1", false);
            // Two copies if there's room, none where the firmware on the unit writes (it may have come by cable); the
            // copy before an update goes once this one is confirmed and has reached the catalog (its updater works).
            p.heal();
            if chosen_here {
                let saved = match (saved, stored_now) {
                    (wire::SAVED_NO_COPY, true) if DRY => wire::SAVED_DRY,
                    (wire::SAVED_NO_COPY, true) => wire::SAVED_WITH_PICKER,
                    (s, _) => s,
                };
                log!("usb: saved ", saved);
                usb_send(wire::SAVED, &[saved]);
            }
        }
        #[cfg(sloppy_dry)]
        if !auto.is_empty() {
            break 'done p.auto(auto);
        }
        // The key that started this, still held, doesn't count.
        hw::scan(&mut p.keys);
        hw::scan(&mut p.keys);
        p.home();
        0
    };
    log!("GETs tried again: ", p.net.retries, "; thumbnails held ", p.thumb_hits, ", fetched ", p.thumb_fetches);
    hw::radio_off(&mut p.link);
    code
}

