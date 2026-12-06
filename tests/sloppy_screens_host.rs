// SPDX-License-Identifier: MIT
//! Draws the picker's screens on a computer, from the same code, into PPM files:
//!   sloppy_screens_host OUT_DIR            a made-up catalog of 40 (the screens, every state, and the encoder test)
//!   sloppy_screens_host OUT_DIR SERVE_DIR  the real catalog in SERVE_DIR (index pages, thumbnails, credits), as the
//!                                          unit would show it, timing each screen's drawing
#[allow(dead_code)]
#[path = "../apps/sloppy/catalog.rs"]
mod catalog;
#[allow(dead_code)]
#[path = "../apps/sloppy/dir.rs"]
mod dir;
#[allow(dead_code)]
#[path = "../apps/sloppy/screens.rs"]
mod screens;
#[allow(dead_code)]
#[path = "../apps/sloppy/sha256.rs"]
mod sha256;
#[allow(dead_code)]
#[path = "../apps/sloppy/thumb.rs"]
mod thumb;

#[path = "../apps/sloppy/why.rs"]
#[allow(dead_code)]
mod why;

#[path = "../apps/wifi/frames.rs"]
#[allow(dead_code)]
mod frames;

#[path = "../apps/wifi/network.rs"]
#[allow(dead_code)]
mod network;

use dir::{Dir, Rec};
use kit::canvas::{self, Canvas, GREEN, RED};
use screens::{Fit, Item, View};
use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

fn save(c: &mut Canvas, dir: &str, name: &str, saved: &mut u32) {
    let mut f = std::fs::File::create(format!("{dir}/{name}.ppm")).unwrap_or_else(|_| std::process::exit(2));
    let mut out = b"P6 240 240 255\n".to_vec();
    for row in &c.fb {
        for &c in row {
            out.extend_from_slice(&[((c >> 11) << 3) as u8, (((c >> 5) & 63) << 2) as u8, ((c & 31) << 3) as u8]);
        }
    }
    f.write_all(&out).unwrap_or_else(|_| std::process::exit(2));
    c.forget();
    *saved += 1;
}

struct V<'a> {
    d: &'a Dir<'a>,
    fits: Vec<Fit>,
    thumbs: HashMap<usize, Vec<u8>>,
}

impl View for V<'_> {
    fn rec(&self, i: usize) -> Rec<'_> {
        self.d.get(i)
    }
    fn fit(&self, i: usize) -> Fit {
        self.fits[i]
    }
    fn thumb(&self, i: usize) -> Option<&[u8]> {
        self.thumbs.get(&i).map(|t| &t[..])
    }
    fn loading(&self, i: usize) -> bool {
        self.d.get(i).flags & dir::HAS_THUMB != 0 && !self.thumbs.contains_key(&i)
    }
}

/// A QOI picture of a fake firmware screen: a dark panel, a coloured bar, rows of "text".
fn fake_screen(hue: u8) -> Vec<u8> {
    let w = 120u32;
    let mut q = b"qoif".to_vec();
    q.extend_from_slice(&w.to_be_bytes());
    q.extend_from_slice(&w.to_be_bytes());
    q.extend_from_slice(&[3, 0]);
    let mut prev = [0u8, 0, 0];
    let mut run = 0u8;
    for i in 0..w * w {
        let (x, y) = (i % w, i / w);
        let px = if y < 20 {
            [hue, 255 - hue, 160]
        } else if (30..110).contains(&y) && (y / 8) % 2 == 0 && (10..10 + (y * 7 % 90)).contains(&x) {
            [230, 230, 230]
        } else {
            [16, 20, 28]
        };
        if px == prev {
            run += 1;
            if run == 62 {
                q.push(0xC0 | (run - 1));
                run = 0;
            }
            continue;
        }
        if run > 0 {
            q.push(0xC0 | (run - 1));
            run = 0;
        }
        q.push(0xFE);
        q.extend_from_slice(&px);
        prev = px;
    }
    if run > 0 {
        q.push(0xC0 | (run - 1));
    }
    q.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    q
}

fn field(s: &[u8], n: usize) -> Vec<u8> {
    let mut f = s.to_vec();
    f.resize(n, 0);
    f
}

/// An index body of these (id, name, author, version, tags, rank, category, flags), as sloppy_catalog.py lays it out.
fn index_body(fws: &[(String, String, String, String, u32, u16, u8, u32)]) -> Vec<u8> {
    let mut body = b"SLPYIDX1".to_vec();
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&(fws.len() as u16).to_le_bytes());
    body.extend_from_slice(&[0u8; 20]);
    for (k, (id, name, author, version, tags, rank, cat, flags)) in fws.iter().enumerate() {
        body.extend(field(id.as_bytes(), 32));
        body.extend(field(name.as_bytes(), 32));
        body.extend(field(b"A line", 64));
        body.extend(field(version.as_bytes(), 16));
        body.extend_from_slice(&585_728u32.to_le_bytes());
        body.extend_from_slice(&4920u32.to_le_bytes());
        body.extend_from_slice(&[0u8; 32]);
        body.extend_from_slice(&0x8f000u32.to_le_bytes());
        body.extend_from_slice(&[k as u8; 32]);
        body.extend_from_slice(&flags.to_le_bytes());
        body.extend(field(author.as_bytes(), 32));
        body.extend_from_slice(&tags.to_le_bytes());
        body.extend_from_slice(&rank.to_le_bytes());
        // Media: a thumbnail, but every eighth has none in the catalog (a generated tile; the others not here are
        // still coming: a skeleton).
        body.extend_from_slice(&u16::from(k % 8 != 7).to_le_bytes());
        body.extend_from_slice(&(1_700_000_000u32 + k as u32 * 86_400).to_le_bytes());
        body.extend_from_slice(&3000u32.to_le_bytes());
        body.extend_from_slice(&[0u8; 32 + 4]);
        body.extend_from_slice(&[*cat, 1, 0, 0]);
        body.extend_from_slice(&[0u8; 8]);
    }
    body
}

/// Every screen, from a directory and its thumbnails: (name, drawing time).
fn draw_all(c: &mut Canvas, v: &V, dir_: &str, tag: &str, info: &dyn Fn(usize) -> Option<Vec<u8>>, saved: &mut u32) -> Vec<(String, u128)> {
    let d = v.d;
    let mut times = vec![];
    let mut shot = |c: &mut Canvas, name: &str, t: Instant, times: &mut Vec<(String, u128)>| {
        times.push((name.to_string(), t.elapsed().as_micros()));
        save(c, dir_, &format!("{tag}-{name}"), saved);
    };
    // Home: the carousel's pages (as picker.rs makes them; My Library: what's installed), at the start and along.
    let hero = (0..d.count).filter(|&i| d.get(i).rank != 0).min_by_key(|&i| d.get(i).rank).unwrap_or(0);
    let lib: Vec<u16> = (0..d.count).filter(|&i| v.fits[i] == Fit::Installed).map(|i| i as u16).collect();
    for (name, cat, sel) in [("home-popular", 0, 0), ("home-popular-3", 0, 3), ("home-new", 1, 0), ("home-drums", 2, 1), ("home-synths", 3, 0),
        ("home-az", 8, 5), ("home-library", 9, 0)]
    {
        let t = Instant::now();
        let items = cat_items(d, dir::CATS[cat], &lib);
        screens::home(c, v, &home_page(cat, &items, sel), screens::Part::All);
        shot(c, name, t, &mut times);
    }
    let t = Instant::now();
    screens::home(c, v, &home_page(9, &[], 0), screens::Part::All);
    shot(c, "home-library-empty", t, &mut times);
    // Placeholders: one with no picture in the catalog (a tile of its own colour, its name), and the thumbnails still
    // coming (a pale skeleton), on the A-Z page.
    let az = cat_items(d, dir::Cat::AToZ, &lib);
    if let Some(k) = az.iter().position(|&i| d.get(usize::from(i)).flags & dir::HAS_THUMB == 0) {
        screens::home(c, v, &home_page(8, &az, k), screens::Part::All);
        shot(c, "home-no-picture", Instant::now(), &mut times);
    }
    let coming = V { d, fits: v.fits.clone(), thumbs: HashMap::new() };
    screens::home(c, &coming, &home_page(0, &cat_items(d, dir::Cat::Popular, &lib), 1), screens::Part::All);
    shot(c, "home-loading", Instant::now(), &mut times);
    // Search.
    let mut found = vec![0u16; dir::MOST];
    for (name, q) in [("search-empty", ""), ("search-d", "d"), ("search-drum", "drum"), ("search-none", "zzzq")] {
        let t = Instant::now();
        let k = d.search(q.as_bytes(), &mut found);
        let items: Vec<Item> = if k == 0 { vec![Item::Note(b"Nothing found: G5 deletes a letter")] } else { found[..k].iter().map(|&i| Item::Rec(usize::from(i))).collect() };
        let right = format!("\"{q}_\"");
        screens::list(c, v, b"Search", right.as_bytes(), items.len(), &|j| items[j], 0, b"Play the piano keys to type a name", b"Turn SELECT: move  PLAY: open  REC: back", screens::Part::All);
        shot(c, name, t, &mut times);
    }
    // A firmware's page: with its credits, while they come, installed, can't save, holding, a note.
    let cant = (0..d.count).find(|&i| v.fits[i] == Fit::NotThisChip).unwrap_or(2);
    let inst = (0..d.count).find(|&i| v.fits[i] == Fit::Installed).unwrap_or(4.min(d.count - 1));
    for (name, i, fit, held, note) in [("detail", hero, v.fits[hero], 0, &b""[..]), ("detail-loading", 1, v.fits[1], 0, &b""[..]),
        ("detail-cant-save", cant, Fit::NotThisChip, 0, &b""[..]), ("detail-removes", hero, Fit::NoRoom, 0, &b""[..]), ("detail-hold", 3, v.fits[3], 60, &b""[..]),
        ("detail-installed", inst, Fit::Installed, 0, &b"Dry run done: nothing written"[..])]
    {
        let t = Instant::now();
        let r = d.get(i);
        let bytes = info(i);
        let inf = bytes.as_ref().and_then(|b| catalog::Info::parse(&b[80..]).ok());
        let shown = if name == "detail-loading" { None } else { inf.as_ref() };
        let now = d.get(inst).name;
        screens::detail(c, &r, shown, fit, v.thumb(i), v.loading(i), false, held, note, GREEN, fit != Fit::Installed, now, 0);
        shot(c, name, t, &mut times);
    }
    for page in 0..2u32 {
        let t = Instant::now();
        screens::welcome(c, page);
        shot(c, &format!("welcome-{page}"), t, &mut times);
    }
    let t = Instant::now();
    screens::facts(c, &[(b"WiFi", b"studio"), (b"Address", b"192.168.4.20"), (b"Catalog", b"list 5"), (b"Picker", b"SloppyLoops picker 0.9"), (b"Memory", b"UC25HQ80 (newer FM-1)")]);
    shot(c, "about", t, &mut times);
    let t = Instant::now();
    screens::work(c, b"Installing", d.get(hero).name, 57, 143, GREEN);
    shot(c, "installing", t, &mut times);
    let t = Instant::now();
    screens::message(c, b"Stopped", b"A sector didn't match its signed hash", b"Run the picker again to finish", RED);
    shot(c, "stopped", t, &mut times);
    let t = Instant::now();
    screens::no_room(c, b"AETHER-FM1");
    shot(c, "no-room", t, &mut times);
    let t = Instant::now();
    screens::clean_start(c, b"CHORALROOT");
    shot(c, "clean-start", t, &mut times);
    // The refused keep (store policy rule 3: a firmware's data where the store would go).
    let t = Instant::now();
    screens::message(c, b"Not kept", b"This firmware's data is there.", b"Back any time: sloppyloops.io/get", RED);
    shot(c, "not-kept-foreign", t, &mut times);
    // Every way the WiFi or the catalog can fail, on its problem screen (why.rs).
    for code in 1..=why::Why::BadList as u8 {
        // Safety: every value up to BadList is a Why (repr(u8)).
        let w: why::Why = unsafe { core::mem::transmute(code) };
        let (title, said, todo) = why::words(w);
        let t = Instant::now();
        let keys: &[u8] = if why::password_cure(w) { b"PLAY: type it   SELECT: other WiFi   REC: back" } else { b"PLAY: try again   SELECT: other WiFi   REC: back" };
        screens::problem(c, title, said, todo, if code < 11 { &b"Or fix it at sloppyloops.io/get, by cable"[..] } else { b"" }, keys);
        shot(c, &format!("problem-{code:02}"), t, &mut times);
    }
    // The WiFi screens: the list (lock, bars, one it can't join), the password shown and hidden, on each layer.
    let nets: [(&[u8], u8, u8); 5] = [(b"studio", 0, 4), (b"Neighbours", 0, 2), (b"Cafe free WiFi", 1, 1), (b"Office", 2, 1), (b"A very long network name here", 0, 3)];
    for sel in [1usize, 4] {
        let t = Instant::now();
        screens::networks(c, nets.len(), &|j| nets[j], sel, b"Network missing? The FM-1 only sees 2.4 GHz");
        shot(c, &format!("networks-{sel}"), t, &mut times);
    }
    for (name, layer, shown) in [("password-abc", 0u32, true), ("password-ABC", 1, true), ("password-123", 2, false)] {
        let t = Instant::now();
        screens::password(c, b"studio", b"secret-Pass1", layer, 0, shown, b"");
        shot(c, name, t, &mut times);
    }
    times
}

fn made_up(out: &str, c: &mut Canvas, saved: &mut u32) {
    let names = ["Felucca", "SLOOP", "Melodee", "DrumLab", "Claire Piano", "x0x", "a22", "Abyss", "Adrift", "Bongo Cat",
        "Chord", "Cinco", "Dub", "Drift", "Emerald YM", "Fantasma", "Gator", "Grimm", "Hera", "j6", "Kidboy", "Loom",
        "Mycelium", "Nerd Pocket", "Operator", "Orbit", "Phreak", "Pigeon", "Revo", "SID", "Synthmaven", "Tidepool",
        "Tonic", "Trireme", "Veffbox", "Winamp FM", "Zen-1", "Mumble", "Radio", "Monk"];
    let fws: Vec<_> = names.iter().enumerate().map(|(k, n)| {
        (n.to_lowercase().replace(' ', "-"), n.to_string(), format!("maker{}", k % 7), format!("1.{k}"), (1u32 << (k % 12)) | 1,
            if k % 3 == 0 { 0 } else { k as u16 }, (k % 7) as u8 + 1, if k % 9 == 2 { 1 } else if k == 0 { 2 } else { 0 })
    }).collect();
    let body = index_body(&fws);
    let ix = catalog::Index::parse(&body).ok().unwrap_or_else(|| std::process::exit(3));
    let buf: &'static mut [u8] = Box::leak(vec![0u8; 24 * 1024].into_boxed_slice());
    let mut d = Dir::new(buf);
    for k in 0..ix.count {
        d.add(&ix.entry(k), 0, k as u8, false);
    }
    let fits: Vec<Fit> = (0..d.count).map(|i| if i == 1 { Fit::Installed } else if d.get(i).flags & dir::NOT_THIS_CHIP != 0 { Fit::NotThisChip } else { Fit::Ok }).collect();
    let thumbs: HashMap<usize, Vec<u8>> = (0..d.count).filter(|i| i % 4 != 3).map(|i| (i, fake_screen((i * 37) as u8))).collect();
    let v = V { d: &d, fits, thumbs };
    partial_tests(c, &v);
    draw_all(c, &v, out, "made-up", &|_| None, saved);
}

fn real(out: &str, serve: &str, c: &mut Canvas, saved: &mut u32) {
    let buf: &'static mut [u8] = Box::leak(vec![0u8; 40 * 1024].into_boxed_slice());
    let mut d = Dir::new(buf);
    let t = Instant::now();
    let mut pages = 1;
    let mut p = 0;
    while p < pages {
        let name = format!("{serve}/index-p{p}.sig");
        let file = std::fs::read(&name).or_else(|_| std::fs::read(format!("{serve}/index.sig"))).unwrap_or_else(|_| std::process::exit(3));
        let ix = catalog::Index::parse(&file[80..]).ok().unwrap_or_else(|| std::process::exit(3));
        pages = usize::from(ix.pages).max(1);
        for k in 0..ix.count {
            d.add(&ix.entry(k), ix.page as u8, k as u8, false);
        }
        p += 1;
    }
    println!("real catalog: {} firmwares from {pages} pages into {} B of directory ({} left out), {} ms on this computer",
        d.count, d.bytes_used(), d.left_out, t.elapsed().as_millis());
    // As on a newer unit (UC25HQ80) with SLOOP on it.
    let fits: Vec<Fit> = (0..d.count).map(|i| {
        let r = d.get(i);
        if r.id == b"sloop" { Fit::Installed } else if r.flags & dir::NOT_THIS_CHIP != 0 { Fit::NotThisChip } else { Fit::Ok }
    }).collect();
    let thumbs: HashMap<usize, Vec<u8>> = (0..d.count)
        .filter_map(|i| std::fs::read(format!("{serve}/{}.qoi", String::from_utf8_lossy(d.get(i).id))).ok().map(|t| (i, t)))
        .collect();
    let hero = (0..d.count).filter(|&i| d.get(i).rank != 0).min_by_key(|&i| d.get(i).rank).unwrap_or(0);
    let _ = hero;
    let v = V { d: &d, fits, thumbs };
    let info = |i: usize| std::fs::read(format!("{serve}/{}.inf", String::from_utf8_lossy(d.get(i).id))).ok();
    let times = draw_all(c, &v, out, "real", &info, saved);
    for (name, us) in times {
        println!("  {name}: drawn in {us} us on this computer");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 && args.len() != 3 {
        std::process::exit(2);
    }
    // Safety: the only use of it.
    let c = unsafe { canvas::claim() };
    let mut saved = 0;
    if args.len() == 3 {
        real(&args[1], &args[2], c, &mut saved);
    } else {
        encoder_tests();
        made_up(&args[1], c, &mut saved);
    }
    println!("sloppy screens OK: {saved} drawn");
}

/// A carousel page's records, as picker.rs makes them (My Library: `lib`).
fn cat_items(d: &Dir, c: dir::Cat, lib: &[u16]) -> Vec<u16> {
    if c == dir::Cat::Library {
        return lib.to_vec();
    }
    let mut out = vec![0u16; dir::MOST];
    let n = d.cat(c, &mut out);
    out.truncate(n);
    out
}

/// Home's page `cat` with these records, `sel` focused.
fn home_page<'a>(cat: usize, items: &'a [u16], sel: usize) -> screens::Home<'a> {
    let n = dir::CATS.len();
    screens::Home {
        title: dir::CATS[cat].title(),
        before: dir::CATS[(cat + n - 1) % n].title(),
        after: dir::CATS[(cat + 1) % n].title(),
        page: cat,
        pages: n,
        items,
        sel,
        empty: b"Nothing here yet: what you install shows up here.",
        dry: false,
    }
}

/// Home drawn in part (a step along the carousel either way, a page after a page, a thumbnail coming for the focused
/// one or a neighbour) is the same, pixel for pixel, as drawn whole; and a step sends at most 55 % of the screen (the
/// focused picture, the slivers and the words; v11's shelf step sent ~35 %).
fn partial_tests(c: &mut Canvas, v: &V) {
    let d = v.d;
    let lib: Vec<u16> = (0..d.count).filter(|&i| v.fits[i] == Fit::Installed).map(|i| i as u16).collect();
    let whole = |c: &mut Canvas, v: &V, cat: usize, items: &[u16], sel: usize| {
        screens::home(c, v, &home_page(cat, items, sel), screens::Part::All);
        c.forget();
        c.fb
    };
    let differs = |what: &str, part: &[[u16; 240]; 240], w: &[[u16; 240]; 240]| {
        if part != w {
            let diff: Vec<(usize, usize)> = (0..240).flat_map(|y| (0..240).map(move |x| (x, y))).filter(|&(x, y)| part[y][x] != w[y][x]).collect();
            let (x0, x1) = (diff.iter().map(|d| d.0).min().unwrap(), diff.iter().map(|d| d.0).max().unwrap());
            let (y0, y1) = (diff.iter().map(|d| d.1).min().unwrap(), diff.iter().map(|d| d.1).max().unwrap());
            println!("home in part differs: {what}: {} px in x {x0}..{x1}, y {y0}..{y1}", diff.len());
            std::process::exit(6);
        }
    };
    let (mut steps, mut most_sent) = (0, 0usize);
    for cat in 0..dir::CATS.len() {
        let items = cat_items(d, dir::CATS[cat], &lib);
        let len = items.len().min(14);
        for (from, to) in (0..len.saturating_sub(1)).map(|k| (k, k + 1)).chain((1..len).rev().map(|k| (k, k - 1))).chain([(0, 3.min(len.saturating_sub(1)))]) {
            if from == to {
                continue;
            }
            whole(c, v, cat, &items, from);
            screens::home(c, v, &home_page(cat, &items, to), screens::Part::Focus(from));
            most_sent = most_sent.max(c.marked_pixels() as usize);
            c.forget();
            let part = c.fb;
            differs(&format!("page {cat}, {from} -> {to}"), &part, &whole(c, v, cat, &items, to));
            steps += 1;
        }
    }
    // A page after another: all but the bar of keys.
    for cat in 0..dir::CATS.len() {
        let (a, b) = (cat_items(d, dir::CATS[cat], &lib), cat_items(d, dir::CATS[(cat + 1) % dir::CATS.len()], &lib));
        whole(c, v, cat, &a, 0);
        screens::home(c, v, &home_page((cat + 1) % dir::CATS.len(), &b, 0), screens::Part::Page);
        c.forget();
        let part = c.fb;
        differs(&format!("page {cat} -> the next"), &part, &whole(c, v, (cat + 1) % dir::CATS.len(), &b, 0));
    }
    // A thumbnail arriving for the focused one and for each neighbour: drawn without it, then its picture alone.
    let items = cat_items(d, dir::Cat::Popular, &lib);
    let mut tiles = 0;
    for sel in [0usize, 1, 2] {
        for k in [sel.wrapping_sub(1), sel, sel + 1] {
            let Some(&i) = items.get(k) else { continue };
            let i = usize::from(i);
            if !v.thumbs.contains_key(&i) {
                continue;
            }
            let mut none = V { d, fits: v.fits.clone(), thumbs: v.thumbs.clone() };
            none.thumbs.remove(&i);
            whole(c, &none, 0, &items, sel);
            screens::home(c, v, &home_page(0, &items, sel), screens::Part::Tile(i));
            c.forget();
            let part = c.fb;
            differs(&format!("thumbnail of {k} with {sel} focused"), &part, &whole(c, v, 0, &items, sel));
            tiles += 1;
        }
    }
    println!("home in part: {steps} steps, {} pages and {tiles} thumbnails, the same as whole; a step sends at most {most_sent} \
        of {} px", dir::CATS.len(), 240 * 240);
    if most_sent * 100 > 240 * 240 * 55 {
        println!("home: a step sends more than 55 % of the screen");
        std::process::exit(6);
    }
    // Search results moved down, then a thumbnail arriving, against whole.
    let mut found = vec![0u16; dir::MOST];
    let n = d.search(b"", &mut found);
    let items: Vec<Item> = found[..n].iter().map(|&i| Item::Rec(usize::from(i))).collect();
    let draw = |c: &mut Canvas, v: &V, sel: usize, part: screens::Part| {
        screens::list(c, v, b"Search", b"", items.len(), &|j| items[j], sel, b"top", b"keys", part);
        c.forget();
        c.fb
    };
    let mut steps = 0;
    for sel in 0..n.min(12) - 1 {
        draw(c, v, sel, screens::Part::All);
        let part = draw(c, v, sel + 1, screens::Part::Focus(sel));
        let w = draw(c, v, sel + 1, screens::Part::All);
        if part != w {
            println!("list in part differs: {sel} -> {}", sel + 1);
            std::process::exit(6);
        }
        steps += 1;
    }
    let i = usize::from(found[1]);
    let mut none = V { d, fits: v.fits.clone(), thumbs: v.thumbs.clone() };
    none.thumbs.remove(&i);
    draw(c, &none, 0, screens::Part::All);
    let part = draw(c, v, 0, screens::Part::Tile(i));
    if part != draw(c, v, 0, screens::Part::All) {
        println!("a list's thumbnail row drawn alone differs");
        std::process::exit(6);
    }
    println!("lists in part: {steps} steps and a row, the same as whole");
}

/// kit/keys.rs's encoder decoding: a detent each way, bounce, a skipped state, half a turn and back.
fn encoder_tests() {
    use kit::keys::Quadrature;
    const G: [(bool, bool); 4] = [(false, false), (true, false), (true, true), (false, true)];
    let turn = |q: &mut Quadrature, states: &[usize]| -> i32 { states.iter().map(|&s| i32::from(q.step(G[s].0, G[s].1))).sum() };
    let mut q = Quadrature::default();
    let cases: [(&[usize], i32); 7] = [
        (&[3, 2, 1, 0], 1),
        (&[1, 2, 3, 0], -1),
        (&[3, 2, 1, 0, 3, 2, 1, 0], 2),
        (&[1, 0, 1, 0, 1, 0], 0),
        (&[1, 2, 1, 0], 0),
        (&[3, 1, 0], 1),
        (&[0, 0, 0], 0),
    ];
    for (k, (states, want)) in cases.iter().enumerate() {
        let got = turn(&mut q, states);
        if got != *want {
            println!("encoder case {k}: {got}, not {want}");
            std::process::exit(5);
        }
    }
    println!("encoder OK");
}
