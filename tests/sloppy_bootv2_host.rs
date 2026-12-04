// SPDX-License-Identifier: MIT
//! Boot v2 on a computer (fm1-bootloader docs/BOOT-V2.md): the picker's side of the
//! trial start (relocate.rs head, confirm, retire_other; selfinstall.rs Writer::head), against the bootloader's
//! choice as fm1-bootloader flashapp.rs makes it (relocate.rs boot_order/boot_v2_pick, its port, and a model of its
//! counting here); a power cut at every erase and program of an update and of the heal after it; the bootloader's
//! settings in the keep sector; and the staged rollout's decision (rollout.rs).
#[path = "../apps/sloppy/catalog.rs"]
#[allow(dead_code)]
mod catalog;
#[path = "../apps/sloppy/config.rs"]
#[allow(dead_code)]
mod config;
#[path = "../apps/sloppy/history.rs"]
#[allow(dead_code)]
mod history;
#[path = "../apps/sloppy/http.rs"]
#[allow(dead_code)]
mod http;
#[path = "../apps/sloppy/install.rs"]
#[allow(dead_code)]
mod install;
#[path = "../apps/sloppy/relocate.rs"]
#[allow(dead_code)]
mod relocate;
#[path = "../apps/sloppy/rollout.rs"]
mod rollout;
#[path = "../apps/sloppy/selfinstall.rs"]
#[allow(dead_code)]
mod selfinstall;
#[path = "../apps/sloppy/sha256.rs"]
#[allow(dead_code)]
mod sha256;

use install::Nor;
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);
macro_rules! check {
    ($x:expr) => {
        if !($x) {
            println!("{}:{}: {}", file!(), line!(), stringify!($x));
            FAILED.store(true, Ordering::Relaxed);
        }
    };
}

const FLASH: usize = 0x10_0000;
const SEC: usize = catalog::SECTOR;

/// A NOR flash in memory, as tests/sloppy_host.rs's: erase sets a sector to 0xFF, program only clears bits;
/// `cut_after`: the power goes half way through that operation, and nothing works after it.
struct SimFlash {
    mem: Vec<u8>,
    ops: u32,
    cut_after: Option<u32>,
    dead: bool,
}

impl SimFlash {
    fn new(mem: Vec<u8>) -> SimFlash {
        SimFlash { mem, ops: 0, cut_after: None, dead: false }
    }
    fn op(&mut self) -> bool {
        if self.dead {
            return false;
        }
        if self.cut_after == Some(self.ops) {
            self.dead = true;
        }
        self.ops += 1;
        true
    }
    /// Switched off and on.
    fn power(&mut self) {
        self.dead = false;
        self.cut_after = None;
    }
}

impl install::Nor for SimFlash {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        if self.dead || at as usize + buf.len() > FLASH {
            return false;
        }
        buf.copy_from_slice(&self.mem[at as usize..at as usize + buf.len()]);
        true
    }
    fn erase(&mut self, at: u32) -> bool {
        if !self.op() {
            return false;
        }
        let n = if self.dead { SEC / 2 } else { SEC };
        self.mem[at as usize..at as usize + n].fill(0xFF);
        !self.dead
    }
    fn program(&mut self, at: u32, data: &[u8]) -> bool {
        check!(!data.is_empty() && at as usize / SEC == (at as usize + data.len() - 1) / SEC);
        if !self.op() {
            return false;
        }
        let n = if self.dead { data.len() / 2 } else { data.len() };
        for (m, &d) in self.mem[at as usize..at as usize + n].iter_mut().zip(data) {
            *m &= d;
        }
        !self.dead
    }
}

fn crc16x(d: &[u8]) -> u16 {
    relocate::crc16(0, d)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// A RAM app file: body, APP1, CRC16/XMODEM, board 1, format 1.
fn app_file(n: usize, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed);
    let mut a: Vec<u8> = (0..n - 8).map(|_| r.next() as u8).collect();
    let c = crc16x(&a);
    a.extend_from_slice(b"APP1");
    a.extend_from_slice(&c.to_le_bytes());
    a.extend_from_slice(&[1, 1]);
    a
}

/// A copy stored with this head.
fn store(mem: &mut [u8], slot: usize, head: [u8; 16], app: &[u8]) {
    let b = relocate::SLOTS[slot] as usize;
    mem[b..b + 16].copy_from_slice(&head);
    mem[b + 16..b + 16 + app.len()].copy_from_slice(app);
}

/// The boot v2 bootloader at power-on with PLAY held (flashapp.rs load(false)): the copy it starts, its start counted
/// first if it's on trial. None: none (the menu).
fn boot(f: &mut SimFlash) -> Option<usize> {
    let mut buf = [0u8; SEC];
    let slot = relocate::boot_pick(f, &mut buf)?;
    let s = relocate::stored(f, relocate::SLOTS[slot]).unwrap();
    if s.trial {
        check!(f.program(relocate::SLOTS[slot] + 11, &[if s.used == 0 { 0xFE } else { 0xFC }]));
    }
    Some(slot)
}

fn app_in(f: &SimFlash, slot: usize, n: usize) -> &[u8] {
    let b = relocate::SLOTS[slot] as usize + 16;
    &f.mem[b..b + n]
}

/// The picker's published slot image (picker-fm1.bin) and its signed description (picker-fm1.sig's body).
fn package(app: &[u8], version: u32, record_at: usize) -> (Vec<u8>, Vec<u8>) {
    let mut image = relocate::head(app.len() as u32, 0, version as u16, true).to_vec();
    image.extend_from_slice(app);
    let mut pkg = b"SLPYPKR1".to_vec();
    pkg.extend_from_slice(&1u16.to_le_bytes());
    pkg.extend_from_slice(&0u16.to_le_bytes());
    for v in [version, image.len() as u32, 16 + record_at as u32] {
        pkg.extend_from_slice(&v.to_le_bytes());
    }
    pkg.extend_from_slice(&sha256::sha256(&image));
    (image, pkg)
}

fn heads() {
    // The head the bootloader reads (flashapp.rs): SLP2, size, generation, state, tries, version, CRC.
    let h = relocate::head(60_000, 7, 13, false);
    check!(&h[..4] == b"SLP2" && u32::from_le_bytes([h[4], h[5], h[6], h[7]]) == 60_000);
    check!(u16::from_le_bytes([h[8], h[9]]) == 7 && h[10] == 0xFF && h[11] == 0xFF && u16::from_le_bytes([h[12], h[13]]) == 13);
    check!(h[14..16] == relocate::crc16(relocate::crc16(0, &h[..10]), &h[12..14]).to_le_bytes());
    let mut mem = vec![0xFFu8; FLASH];
    store(&mut mem, 0, relocate::head(1000, 1, 12, true), &app_file(1000, 1));
    store(&mut mem, 1, h, &app_file(1000, 2));
    let mut f = SimFlash::new(mem);
    let a = relocate::stored(&mut f, relocate::SLOTS[0]).unwrap();
    check!(a.generation == 1 && a.version == 12 && !a.trial && !a.failed());
    let b = relocate::stored(&mut f, relocate::SLOTS[1]).unwrap();
    check!(b.generation == 7 && b.trial && b.used == 0 && b.size == 60_000);
    check!(relocate::next_generation(&mut f) == 8);
    // No other head is one: an SLP1 head (an earlier format) or a damaged CRC.
    let mut old = relocate::head(1000, 1, 12, true);
    old[3] = b'1';
    let mut mem = vec![0xFFu8; FLASH];
    store(&mut mem, 0, old, &app_file(1000, 1));
    let mut bad = relocate::head(1000, 1, 12, true);
    bad[9] ^= 1;
    store(&mut mem, 1, bad, &app_file(1000, 1));
    let mut f = SimFlash::new(mem);
    check!(relocate::stored(&mut f, relocate::SLOTS[0]).is_none() && relocate::stored(&mut f, relocate::SLOTS[1]).is_none());
    println!("boot v2 heads OK");
}

fn trial() {
    let (old, new) = (app_file(30_000, 3), app_file(31_000, 4));
    let mut base = vec![0xFFu8; FLASH];
    store(&mut base, 0, relocate::head(old.len() as u32, 1, 12, true), &old);
    store(&mut base, 1, relocate::head(new.len() as u32, 2, 13, false), &new);
    // Never confirmed: started twice (counted), then the copy before it, which stays; the failed one is found.
    let mut f = SimFlash::new(base.clone());
    check!(boot(&mut f) == Some(1) && boot(&mut f) == Some(1));
    check!(boot(&mut f) == Some(0) && boot(&mut f) == Some(0));
    check!(app_in(&f, 0, old.len()) == &old[..]);
    check!(relocate::failed_update(&mut f) == Some((1, 13)));
    // The old copy, running again, clears the failed one away (it's older? no: failed) and heals over it.
    let mut buf = [0u8; SEC];
    check!(relocate::retire_other(&mut f, 0, &mut buf) && relocate::stored(&mut f, relocate::SLOTS[1]).is_none());
    // Confirmed on its first start: it runs from then on; the old copy goes once it's confirmed, not before.
    let mut f = SimFlash::new(base.clone());
    check!(!relocate::retire_other(&mut f, 1, &mut buf));
    check!(boot(&mut f) == Some(1) && relocate::confirm(&mut f, 1));
    for _ in 0..4 {
        check!(boot(&mut f) == Some(1));
    }
    check!(relocate::failed_update(&mut f).is_none());
    check!(relocate::retire_other(&mut f, 1, &mut buf) && relocate::stored(&mut f, relocate::SLOTS[0]).is_none());
    check!(boot(&mut f) == Some(1));
    // Never the newer copy that's still on trial from the older one's side, nor one of the same generation.
    let mut f = SimFlash::new(base.clone());
    check!(!relocate::retire_other(&mut f, 0, &mut buf) && relocate::stored(&mut f, relocate::SLOTS[1]).is_some());
    println!("boot v2 trial OK: two counted starts, then the copy before it; confirmed, it stays");
}

/// An update into the other slot with Writer::trial, a power cut at every erase and program; then the confirmation and
/// the heal after it (the old copy retired, the new one mirrored), a power cut at each of those too.
fn power_cuts() {
    let old = app_file(60_000, 5);
    let mut new = app_file(62_000, 6);
    let record_at = 1000;
    new[record_at..record_at + 8].copy_from_slice(b"SLPYSLOT");
    new[record_at + 8..record_at + 512].fill(0);
    let n = new.len();
    let c = crc16x(&new[..n - 8]);
    new[n - 4..n - 2].copy_from_slice(&c.to_le_bytes());
    let (image, pkg) = package(&new, 20, record_at);
    let p = selfinstall::Package::parse(&pkg).unwrap();
    let record = [0u8; 512];
    let mut base = vec![0xFFu8; FLASH];
    store(&mut base, 0, relocate::head(old.len() as u32, 1, 12, true), &old);
    let write = |f: &mut SimFlash| -> Result<u32, selfinstall::Error> {
        let (mut a, mut b, mut c) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
        let g = relocate::next_generation(f);
        let mut w = selfinstall::Writer::new(&p, 1, &record, f, &mut a, &mut b, &mut c, false)?.head(g, false);
        for chunk in image.chunks(1460) {
            w.feed(f, chunk)?;
        }
        w.finish(f)
    };
    let (mut cuts, mut old_runs) = (0, 0);
    let mut whole = None;
    for cut in 0.. {
        let mut f = SimFlash::new(base.clone());
        f.cut_after = Some(cut);
        let r = write(&mut f);
        f.power();
        let started = boot(&mut f);
        check!(started.is_some());
        if r.is_err() {
            check!(started == Some(0) && app_in(&f, 0, old.len()) == &old[..]);
            cuts += 1;
            old_runs += 1;
        } else {
            check!(started == Some(1));
            whole = Some(f);
            break;
        }
    }
    println!("boot v2 update: a power cut at each of {cuts} flash operations: the old copy started every time ({old_runs})");
    let mut f = whole.unwrap();
    let s = relocate::stored(&mut f, relocate::SLOTS[1]).unwrap();
    check!(s.generation == 2 && s.version == 20 && s.trial && s.used == 1);
    // Its app as signed, with the running picker's settings in the record (the CRC made again).
    check!(app_in(&f, 1, n)[..record_at] == new[..record_at] && app_in(&f, 1, n)[record_at + 512..n - 8] == new[record_at + 512..n - 8]);
    check!(relocate::confirm(&mut f, 1));
    // The heal after it: the old copy retired, then the new one mirrored into its slot (relocate::heal), a cut at each.
    let confirmed = f.mem.clone();
    let mut hcuts = 0;
    for cut in 0.. {
        let mut g = SimFlash::new(confirmed.clone());
        g.cut_after = Some(cut);
        let mut buf = [0u8; SEC];
        let done = relocate::retire_other(&mut g, 1, &mut buf) && relocate::heal(&mut g, &[], &mut buf) == relocate::Heal::Mirrored(0);
        g.power();
        let started = boot(&mut g);
        check!(started.is_some_and(|s| app_in(&g, s, n) == app_in(&f, 1, n)));
        if done {
            check!(started == Some(0) && relocate::stored(&mut g, relocate::SLOTS[0]).is_some_and(|s| s.generation == 2 && !s.trial));
            break;
        }
        hcuts += 1;
    }
    println!("boot v2 heal: a power cut at each of {hcuts} flash operations: the new copy started every time");
    check!(cuts > 20 && hcuts > 20);
}

fn prefs() {
    let p = relocate::Prefs { splash: false, early: true, failed: 21, credit_len: 12, ..relocate::Prefs::DEFAULT };
    let mut p = p;
    p.credit[..12].copy_from_slice(b"FELUCCA BY X");
    let r = p.record();
    check!(relocate::Prefs::parse(&r) == Some(p));
    // As flashapp.rs `prefs` reads it: "SLPB", bit 0 of byte 4 = no splash, the credit's length and bytes, CRC of 0..30.
    check!(&r[..4] == b"SLPB" && r[4] & 1 == 1 && r[5] == 12 && &r[6..18] == b"FELUCCA BY X");
    check!(r[30..32] == relocate::crc16(0, &r[..30]).to_le_bytes());
    let mut bad = r;
    bad[7] ^= 1;
    check!(relocate::Prefs::parse(&bad).is_none());
    // At the keep sector + 3072, kept through a keep sector rewrite.
    check!(relocate::KEEP_BOOT == 3072);
    let app = app_file(40_000, 7);
    let mut mem = vec![0xFFu8; FLASH];
    store(&mut mem, 1, relocate::head(app.len() as u32, 1, 13, true), &app);
    let mut f = SimFlash::new(mem);
    let (base, size) = (relocate::SLOTS[1], app.len() as u32);
    let mut img = [0xFFu8; SEC];
    img[relocate::KEEP_BOOT..relocate::KEEP_BOOT + relocate::BOOT_PREFS].copy_from_slice(&r);
    check!(relocate::write_keep(&mut f, base, size, &img));
    let at = relocate::keep_at(base, size).unwrap() as usize + 3072;
    check!(f.mem[at..at + 32] == r);
    check!(relocate::keep_ours(&mut f, base, size));
    let mut out = [0u8; SEC];
    let _ = relocate::read_keep(&mut f, base, size, &mut out);
    check!(out[relocate::KEEP_BOOT..relocate::KEEP_BOOT + 32] == r);
    println!("boot v2 settings record OK (keep sector + 3072)");
}

fn rollout() {
    use rollout::{Rollout, Wait, bucket, decide};
    let r = Rollout { version: 21, permille: 50, stopped: false, stable: false, min_from: 15 };
    check!(Rollout::parse(&r.body()) == Some(r));
    check!(Rollout::parse(&r.body()[..23]).is_none());
    let mut b = r.body();
    b[12..14].copy_from_slice(&1001u16.to_le_bytes());
    check!(Rollout::parse(&b).is_none());
    // Buckets: even, and drawn again per release.
    let mut counts = [0u32; 10];
    let mut same = 0;
    let mut rng = Rng(99);
    for _ in 0..20_000 {
        let id = rng.next().to_le_bytes();
        let k = bucket(&id, 21);
        check!(k < 1000);
        counts[usize::from(k / 100)] += 1;
        same += u32::from((k < 50) == (bucket(&id, 22) < 50) && k < 50);
    }
    check!(counts.iter().all(|&c| (1700..2300).contains(&c)));
    check!(same < 200);
    let first = Rng(5).next().to_le_bytes();
    let k = bucket(&first, 21);
    let fits = k < 50;
    check!(decide(20, 21, Some(&r), k, false, true, None) == if fits { Ok(()) } else { Err(Wait::NotYet) });
    check!(decide(20, 21, Some(&r), 10, false, true, None) == Ok(()));
    check!(decide(20, 21, Some(&r), 700, true, true, None) == Ok(()));
    check!(decide(21, 21, Some(&r), 10, false, true, None) == Err(Wait::Current));
    check!(decide(20, 21, None, 10, false, true, None) == Err(Wait::NotStaged));
    check!(decide(20, 21, Some(&Rollout { version: 20, ..r }), 10, false, true, None) == Err(Wait::NotStaged));
    check!(decide(20, 21, Some(&Rollout { stopped: true, ..r }), 10, true, true, None) == Err(Wait::Stopped));
    check!(decide(14, 21, Some(&r), 10, false, true, None) == Err(Wait::TooOld));
    check!(decide(20, 21, Some(&r), 10, false, false, None) == Err(Wait::NoFallback));
    check!(decide(20, 21, Some(&Rollout { stable: true, ..r }), 10, false, false, None) == Ok(()));
    check!(decide(20, 21, Some(&Rollout { permille: 1000, ..r }), 999, false, true, Some(21)) == Err(Wait::FailedHere));
    println!("boot v2 rollout OK: buckets even ({counts:?}), stop, oldest, no fall back, failed here");
}

fn main() {
    heads();
    trial();
    power_cuts();
    prefs();
    rollout();
    if FAILED.load(Ordering::Relaxed) {
        println!("boot v2 FAILED");
        std::process::exit(1);
    }
    println!("boot v2 OK");
}
