// SPDX-License-Identifier: MIT
//! The trial path on a computer:
//! H1 when a self-installed copy is confirmed, and when a self-update's copy is on trial, with the head's bytes 10/11
//! after each step; H2 whether a boot that starts the firmware (not the picker) counts a try; H3 a power-off during a
//! trial copy's first start, twice. Uses the pinned picker (m-apps 2d683f4, "0.13") modules and a boot model that is
//! fm1-mboot boot-v2 flashapp.rs's load()/present() and boot.rs's ritual (Start::Firmware never calls flashapp::load).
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
#[allow(dead_code)]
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
const SLOTS: [u32; 2] = [relocate::SLOTS[0], relocate::SLOTS[1]];

struct SimFlash {
    mem: Vec<u8>,
}
impl SimFlash {
    fn new(mem: Vec<u8>) -> SimFlash {
        SimFlash { mem }
    }
}
impl install::Nor for SimFlash {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        if at as usize + buf.len() > FLASH {
            return false;
        }
        buf.copy_from_slice(&self.mem[at as usize..at as usize + buf.len()]);
        true
    }
    fn erase(&mut self, at: u32) -> bool {
        if at as usize + SEC > FLASH {
            return false;
        }
        self.mem[at as usize..at as usize + SEC].fill(0xFF);
        true
    }
    fn program(&mut self, at: u32, data: &[u8]) -> bool {
        if data.is_empty() || at as usize / SEC != (at as usize + data.len() - 1) / SEC || at as usize + data.len() > FLASH {
            return false;
        }
        for (m, &d) in self.mem[at as usize..at as usize + data.len()].iter_mut().zip(data) {
            *m &= d;
        }
        true
    }
}

/// A RAM app file: body, APP1, CRC16/XMODEM, board 1, format 1.
fn app_file(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut a: Vec<u8> = (0..n - 8)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    let c = relocate::crc16(0, &a);
    a.extend_from_slice(b"APP1");
    a.extend_from_slice(&c.to_le_bytes());
    a.extend_from_slice(&[1, 1]);
    a
}

/// A copy written into `slot` with this head.
fn store(mem: &mut [u8], slot: usize, head: [u8; 16], app: &[u8]) {
    let b = SLOTS[slot] as usize;
    mem[b..b + 16].copy_from_slice(&head);
    mem[b + 16..b + 16 + app.len()].copy_from_slice(app);
}

/// The published picker image (picker-fm1.bin) and signed body (picker-fm1.sig), as catalog-build makes them.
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

/// The picker keeping itself: `stored` is the slot a copy already checks in (None: a fresh /get, run from RAM), so the
/// Writer is left confirmed for a self-install and is on trial for an update (picker.rs self_install: `.head(gen,
/// stored.is_none())`). Returns the slot.
fn self_install(f: &mut SimFlash, app: &[u8], version: u32, stored: Option<usize>) -> usize {
    let (image, pkg) = package(app, version, 1000);
    let p = selfinstall::Package::parse(&pkg).unwrap();
    let ranges: [(u32, u32); 0] = [];
    let slot = selfinstall::free_slot(&ranges, p.bytes, stored).expect("free slot");
    let record = [0u8; 512];
    let (mut a, mut b, mut c) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
    let g = relocate::next_generation(f);
    let confirmed = stored.is_none();
    let mut w = selfinstall::Writer::new(&p, slot, &record, f, &mut a, &mut b, &mut c, false)
        .expect("writer")
        .head(g, confirmed);
    for chunk in image.chunks(1460) {
        w.feed(f, chunk).expect("feed");
    }
    w.finish(f).expect("finish");
    slot
}

/// The head's bytes 10/11 at a slot: (on trial?, tries used), as flashapp.rs `head` reads them.
fn head(f: &mut SimFlash, slot: usize) -> (u8, u8) {
    let mut h = [0u8; 16];
    assert!(f.read(SLOTS[slot], &mut h));
    (h[10], h[11])
}
fn used(f: &mut SimFlash, slot: usize) -> u32 {
    let (_, b) = head(f, slot);
    u32::from(b & 1 == 0) + u32::from(b & 2 == 0)
}
fn trial(f: &mut SimFlash, slot: usize) -> bool {
    head(f, slot).0 == 0xFF
}
fn failed(f: &mut SimFlash, slot: usize) -> bool {
    trial(f, slot) && used(f, slot) >= relocate::TRIES
}

/// A boot that starts the picker: fm1-mboot boot-v2 flashapp.rs `load(false)`, which counts a try before starting a
/// copy on trial. Returns the slot it starts, if any.
fn boot_picker(f: &mut SimFlash) -> Option<usize> {
    let mut buf = [0u8; SEC];
    let slot = relocate::boot_pick(f, &mut buf)?;
    let s = relocate::stored(f, SLOTS[slot]).unwrap();
    if s.trial {
        let wrote = [if s.used == 0 { 0xFE } else { 0xFC }];
        assert!(f.program(SLOTS[slot] + 11, &wrote));
    }
    Some(slot)
}

/// A boot that starts the firmware: boot.rs boot_main's `Start::Firmware` path. It never calls flashapp::load (only
/// `Start::Picker` does, line 1056); so it reads the heads (`present`, `prefs`) and writes nothing. Returns the head
/// bytes before and after, to show they are equal.
fn boot_firmware(f: &mut SimFlash, slot: usize) -> ((u8, u8), (u8, u8)) {
    let before = head(f, slot);
    let mut present = false;
    for i in 0..2 {
        present |= relocate::stored(f, SLOTS[i]).is_some();
    }
    check!(present);
    let after = head(f, slot);
    (before, after)
}

/// The clean start of a different firmware (picker.rs one(): clean = installed != chosen, and install::clean with keep =
/// the running copy's slot): every sector of VM that is not inside `keep` is erased (a firmware's own extents would be
/// left too; siren's are all below 0x93000). This is what can take the copy before an update away.
fn clean_erase_other(f: &mut SimFlash, keep: usize) {
    let kb = SLOTS[keep];
    let mut at = catalog::VM_LO;
    while at < catalog::VM_HI {
        if at < kb || at >= kb + relocate::SLOT_SIZE {
            assert!(f.erase(at));
        }
        at += SEC as u32;
    }
}

fn hb(b: (u8, u8)) -> String {
    format!("byte10=0x{:02X} byte11=0x{:02X}", b.0, b.1)
}

fn main() {
    // ---- H1a: a fresh /get. The picker runs from RAM (no copy kept), sets install=1, so stored = None and the
    // self-install's head is confirmed. No trial is written at all.
    let putty = app_file(50_000, 2);
    let mut f = SimFlash::new(vec![0xFFu8; FLASH]);
    let slot = self_install(&mut f, &putty, 13, None);
    println!("H1a fresh /get self-install into slot {}: {} (confirmed: {})", slot, hb(head(&mut f, slot)), !trial(&mut f, slot));
    check!(!trial(&mut f, slot) && used(&mut f, slot) == 0 && relocate::stored(&mut f, SLOTS[slot]).is_some());

    // H1a continued: a firmware install + reset, then two normal boots into the firmware, then a picker start.
    let (b0, a0) = boot_firmware(&mut f, slot);
    check!(b0 == a0 && a0 == head(&mut f, slot));
    let _ = boot_firmware(&mut f, slot);
    println!("H1a after a firmware install + 2 firmware boots: {} (unchanged)", hb(head(&mut f, slot)));
    check!(!trial(&mut f, slot) && !failed(&mut f, slot));
    check!(boot_picker(&mut f) == Some(slot));
    println!("H1a a picker start (PLAY): {} (no trial, so nothing counted)", hb(head(&mut f, slot)));
    check!(used(&mut f, slot) == 0);

    // ---- H1b: a self-update (an older copy is kept, so stored = Some): the new copy is written on trial, confirmed
    // only once the picker is up with a screen that waits for keys for CONFIRM_MS (picker.rs confirm_tick).
    let old = app_file(40_000, 3);
    let new = app_file(52_000, 4);
    let mut base = vec![0xFFu8; FLASH];
    store(&mut base, 1, relocate::head(old.len() as u32, 1, 12, true), &old);
    let mut f = SimFlash::new(base.clone());
    let slot = self_install(&mut f, &new, 14, Some(1));
    check!(slot == 0);
    println!("H1b self-update into slot {}: {} (on trial: {})", slot, hb(head(&mut f, slot)), trial(&mut f, slot));
    check!(trial(&mut f, slot) && used(&mut f, slot) == 0);
    // The update restarts into it (SLPYNEXT): the bootloader starts it and counts try 1.
    check!(boot_picker(&mut f) == Some(slot));
    println!("H1b first start after the update: {} (try 1 counted)", hb(head(&mut f, slot)));
    check!(trial(&mut f, slot) && used(&mut f, slot) == 1);
    // The picker is up with a screen waiting for keys: after CONFIRM_MS it confirms (byte 10 -> 00).
    check!(relocate::confirm(&mut f, slot));
    println!("H1b after the first screen waits CONFIRM_MS: {} (confirmed, before any install)", hb(head(&mut f, slot)));
    check!(!trial(&mut f, slot));

    // ---- H1c: the update's copy is started once, then the user installs a different firmware (a clean start)
    // BEFORE it confirms (the picker resets into the firmware). keep = the running slot; the clean start erases the
    // copy before it (the fall back).
    let mut f = SimFlash::new(base.clone());
    let slot = self_install(&mut f, &new, 14, Some(1));
    check!(boot_picker(&mut f) == Some(slot)); // try 1, then powered off / reset before confirm
    clean_erase_other(&mut f, slot);
    println!("H1c after an install that resets before confirm + clean start: running {} ; fall back slot {}",
        hb(head(&mut f, slot)), if relocate::stored(&mut f, SLOTS[1 - slot]).is_some() { "still there" } else { "ERASED" });
    check!(trial(&mut f, slot) && used(&mut f, slot) == 1);
    check!(relocate::stored(&mut f, SLOTS[1 - slot]).is_none());
    // H2: normal boots into the firmware while the head is on trial. boot.rs's Start::Firmware never calls
    // flashapp::load, so the head does not move; no number of firmware boots can pass the 2 tries.
    for n in 1..=5 {
        let (before, after) = boot_firmware(&mut f, slot);
        check!(before == after);
        if n == 1 || n == 5 {
            println!("H1c/H2 firmware boot {}: {} (not counted; try count unchanged)", n, hb(after));
        }
    }
    check!(used(&mut f, slot) == 1 && !failed(&mut f, slot));
    // H3: a power-off during the trial copy's first start, twice. Each start is counted before the app runs, so after
    // this start (the second) the head is already a failed trial; the picker would still confirm if it stayed up.
    check!(boot_picker(&mut f) == Some(slot));
    println!("H3 second start (power off before confirm): {} (failed: {})", hb(head(&mut f, slot)), failed(&mut f, slot));
    check!(failed(&mut f, slot));
    // With no fall back, the bootloader still shows the splash (present: a head checks), but PLAY finds no copy it may
    // start: flashapp.rs `present()` is true, `load(false)` skips the failed one -> None -> "BAD SLOPPYLOOPS APP".
    check!(relocate::stored(&mut f, SLOTS[slot]).is_some());
    check!(relocate::boot_pick(&mut f, &mut [0u8; SEC]).is_none());
    println!("H3 no fall back: splash still shown (a head checks) but the picker item starts nothing");

    // ---- H3 with the fall back still there (no clean start between): the copy before it runs, as designed.
    let mut f = SimFlash::new(base.clone());
    let slot = self_install(&mut f, &new, 14, Some(1));
    check!(boot_picker(&mut f) == Some(slot));
    check!(boot_picker(&mut f) == Some(slot));
    println!("H3 with the fall back left: second cut -> {} (failed: {})", hb(head(&mut f, slot)), failed(&mut f, slot));
    check!(failed(&mut f, slot));
    check!(relocate::boot_pick(&mut f, &mut [0u8; SEC]) == Some(1 - slot));
    println!("H3 with the fall back left: the next start is slot {} (the copy before the update)", 1 - slot);

    // ---- The fix (picker.rs confirm_before_install, at the start of a firmware install): the running trial copy is
    // confirmed before the clean start can erase its fall back. Same sequence as H1c, without the power cuts.
    let mut f = SimFlash::new(base.clone());
    let slot = self_install(&mut f, &new, 14, Some(1));
    check!(boot_picker(&mut f) == Some(slot)); // try 1
    // picker.rs one(): confirm_before_install() before any write.
    check!(relocate::confirm(&mut f, slot));
    println!("fix: trial confirmed before the install: {} (on trial: {})", hb(head(&mut f, slot)), trial(&mut f, slot));
    check!(!trial(&mut f, slot));
    clean_erase_other(&mut f, slot);
    check!(relocate::stored(&mut f, SLOTS[1 - slot]).is_none());
    // The install resets, then the firmware is booted twice and the picker started twice: the head stays confirmed
    // and the copy runs (a start on a confirmed copy counts nothing).
    for _ in 0..2 {
        let (before, after) = boot_firmware(&mut f, slot);
        check!(before == after);
    }
    check!(boot_picker(&mut f) == Some(slot) && boot_picker(&mut f) == Some(slot));
    println!("fix: after the clean start, 2 firmware boots and 2 picker starts: {} (still runnable: {})",
        hb(head(&mut f, slot)), relocate::boot_pick(&mut f, &mut [0u8; SEC]) == Some(slot));
    check!(!trial(&mut f, slot) && !failed(&mut f, slot));

    if FAILED.load(Ordering::Relaxed) {
        println!("trial path FAILED");
        std::process::exit(1);
    }
    println!("trial path OK");
}
