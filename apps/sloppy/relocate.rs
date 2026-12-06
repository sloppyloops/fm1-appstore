// SPDX-License-Identifier: MIT
//! Slot hopping: the picker kept in flash, in one of the slots m-bootloader's fork looks in (fm1-bootloader,
//! rust/src/flashapp.rs, whose check this ports), moved out of the way of a firmware before that firmware is installed,
//! as each keeps its own data somewhere above its app.
//!
//! A slot: a 16-byte head (see `head`), then the APP1 RAM-app file as it is, in physical flash. The bootloader starts
//! the newest copy that hasn't failed its trial (`boot_order`), so an update keeps the copy before it until the new one
//! has confirmed itself.
//!
//! A move copies the stored picker (from flash, never from RAM, where .data and .bss have changed) to a free slot: its
//! sectors erased, the body programmed with the head's 16 bytes left erased, the head programmed last, all read back and
//! checked as the bootloader checks; only then the old slot's head sector is erased. Cut anywhere, at least one whole
//! copy checks. No hardware here: the flash is install.rs's [`Nor`], an image with power cuts in the host tests.
use crate::catalog::SECTOR;
use crate::install::Nor;

/// The slots, in the bootloader's order (fm1-bootloader's SLOPPY_APP_SLOTS; a build of it with others needs these
/// changed): two of SLOT_SIZE (112 KiB, the stored picker's most with its head: 2026-12-03), apart, ending at 0xD9000,
/// below 0xE0000 (Felucca-family firmware erases from there at every start). The survey: 497 of 513 packages leave
/// one free (502 with three of 92 KiB).
pub const SLOTS: [u32; 2] = [0x9_F000, 0xB_D000];
pub const SLOT_SIZE: u32 = 0x1_C000;
const _: () = assert!(SLOTS[0] + SLOT_SIZE <= SLOTS[1] && SLOTS[1] + SLOT_SIZE <= 0xE_0000);
/// Flash no firmware's picker copy may be in, whatever its footprint says: what Felucca-family firmware erases at
/// every start (update staging) up to BTIF.
pub const OFF_LIMITS: (u32, u32) = (0xE_0000, 0x9000);
pub const HEAD: u32 = 16;
const APP_MAX: u32 = 0x4_FD80;
/// Where a slot's copy must end: BTIF starts here.
pub const SLOT_END: u32 = 0xE_9000;

pub fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// The head of a copy of an app of `size` bytes (flashapp.rs): "SLP2", the size (u32 LE, trailer included), the
/// generation (u16, an update's is one more than the newest stored), the trial state (FF: on trial, as an update writes
/// it; 00 once the picker has confirmed itself), the tries the bootloader counts (FF: none; it clears bit 0, then
/// bit 1, before each start of a copy on trial), the picker's version (u16), CRC16/XMODEM of bytes 0..10 and 12..14.
pub fn head(size: u32, generation: u16, version: u16, confirmed: bool) -> [u8; 16] {
    let mut h = [0u8; 16];
    h[..4].copy_from_slice(b"SLP2");
    h[4..8].copy_from_slice(&size.to_le_bytes());
    h[8..10].copy_from_slice(&generation.to_le_bytes());
    h[10] = if confirmed { 0 } else { 0xFF };
    h[11] = 0xFF;
    h[12..14].copy_from_slice(&version.to_le_bytes());
    let c = crc16(crc16(0, &h[..10]), &h[12..14]);
    h[14..16].copy_from_slice(&c.to_le_bytes());
    h
}

/// The app's size, if a valid head is at `base` (flashapp.rs `head`).
pub fn stored_size(flash: &mut impl Nor, base: u32) -> Option<u32> {
    stored(flash, base).map(|s| s.size)
}

/// The bytes a stored copy of `size` takes, whole sectors.
pub fn span(size: u32) -> u32 {
    (HEAD + size).div_ceil(SECTOR as u32) * SECTOR as u32
}

/// All a stored copy of `size` takes in its slot: its span, then its keep sector (keep_at), if the slot has room.
pub fn footprint(size: u32) -> u32 {
    (span(size) + SECTOR as u32).min(SLOT_SIZE).max(span(size))
}

/// Where the kept settings record is in a keep sector (0.12 on).
pub const KEEP_SETTINGS: usize = 2048;
/// Where the network kept before it is (sloppy-wifi on): the last one that worked, tried when the kept one doesn't.
pub const KEEP_PREVIOUS: usize = KEEP_SETTINGS + crate::config::SIZE;

/// The keep sector of a copy of `size` at `base`, if its slot has room for one: one sector right after the copy, with
/// the library's history at its start (history.rs) and the kept settings (config.rs: the network chosen on the unit,
/// picker.rs remember) at KEEP_SETTINGS, either or both. Both are rewritten together (read, erase, program, read
/// back: write_keep), so a power cut there loses at most the history and the network, never the picker.
pub fn keep_at(base: u32, size: u32) -> Option<u32> {
    (span(size) + SECTOR as u32 <= SLOT_SIZE).then_some(base + span(size))
}

/// The history's place: the keep sector's start.
pub fn history_at(base: u32, size: u32) -> Option<u32> {
    keep_at(base, size)
}

/// The kept settings record's place, in the keep sector.
pub fn settings_at(base: u32, size: u32) -> Option<u32> {
    keep_at(base, size).map(|k| k + KEEP_SETTINGS as u32)
}

/// What the copy of `size` at `base` keeps beside it, as a keep sector's image in `out` (erased bytes where nothing
/// is): the history (if valid) at 0, the settings (if they parse) at KEEP_SETTINGS, the network before them (if it
/// parses) at KEEP_PREVIOUS. (whether a history, whether settings).
pub fn read_keep(flash: &mut impl Nor, base: u32, size: u32, out: &mut [u8; SECTOR]) -> (bool, bool) {
    let Some(at) = keep_at(base, size) else {
        out.fill(0xFF);
        return (false, false);
    };
    if !flash.read(at, out) {
        out.fill(0xFF);
        return (false, false);
    }
    let hist = crate::history::valid(&out[..]);
    if !hist {
        out[..crate::history::BYTES].fill(0xFF);
    }
    let rec = KEEP_SETTINGS..KEEP_SETTINGS + crate::config::SIZE;
    let settings = crate::config::parse(&out[rec.clone()]).is_ok();
    if !settings {
        out[rec].fill(0xFF);
    }
    // The network before it, if it parses.
    let prev = KEEP_PREVIOUS..KEEP_PREVIOUS + crate::config::SIZE;
    if crate::config::parse(&out[prev.clone()]).is_err() {
        out[prev].fill(0xFF);
    }
    // Boot v2's settings for the bootloader, if they check.
    if boot_prefs(&out[KEEP_BOOT..KEEP_BOOT + BOOT_PREFS]).is_none() {
        out[KEEP_BOOT..KEEP_BOOT + BOOT_PREFS].fill(0xFF);
    }
    // Only these: anything else in the sector is left out.
    out[crate::history::BYTES..KEEP_SETTINGS].fill(0xFF);
    out[KEEP_BOOT + BOOT_PREFS..].fill(0xFF);
    (hist, settings)
}

/// A keep sector's image (read_keep's, changed) written beside the copy of `size` at `base`: erased, its settings and
/// history programmed, read back. False if it failed (the sector may then hold neither).
pub fn write_keep(flash: &mut impl Nor, base: u32, size: u32, img: &[u8; SECTOR]) -> bool {
    let Some(at) = keep_at(base, size) else { return false };
    // Only beside a copy of `size` that checks in full, into a sector blank or ours (store policy rule 3): never a
    // keep sector left where a copy was erased (that flash is the firmware's now).
    let i = SLOTS.iter().position(|&b| b == base);
    let own = i.map_or(0, |i| owned(flash, i));
    if stored_size(flash, base) != Some(size) || own == 0 || claimable(flash, at, Some(&img[..]), own) == Claim::Foreign {
        return false;
    }
    if !flash.erase(at) {
        return false;
    }
    // The settings (a CRC of their own), then the history's body, then its magic: cut anywhere, the history reads as
    // whole or as none.
    for r in [KEEP_BOOT..KEEP_BOOT + BOOT_PREFS, KEEP_PREVIOUS..KEEP_PREVIOUS + crate::config::SIZE, KEEP_SETTINGS..KEEP_SETTINGS + crate::config::SIZE, 8..crate::history::BYTES, 0..8] {
        if img[r.clone()].iter().any(|&b| b != 0xFF) && !flash.program(at + r.start as u32, &img[r.clone()]) {
            return false;
        }
    }
    let mut back = [0u8; 256];
    (0..SECTOR).step_by(back.len()).all(|k| flash.read(at + k as u32, &mut back) && back[..] == img[k..k + back.len()])
}

/// A network that has just worked put into a keep sector's image (read_keep's) as its kept settings: the one there
/// before moves to KEEP_PREVIOUS if it's another network (same name: the new password replaces it, the previous stays).
/// Only a network that joined and reached the catalog comes here (picker.rs remember), so a wrong password never
/// replaces a good one.
pub fn put_settings(img: &mut [u8; SECTOR], new: &[u8; crate::config::SIZE]) {
    let (cur, prev) = (KEEP_SETTINGS..KEEP_PREVIOUS, KEEP_PREVIOUS..KEEP_PREVIOUS + crate::config::SIZE);
    let other = match (crate::config::parse(&img[cur.clone()]), crate::config::parse(new)) {
        (Ok(old), Ok(n)) => old.ssid != n.ssid && !old.ssid.is_empty(),
        _ => false,
    };
    if other {
        img.copy_within(cur.clone(), prev.start);
    }
    img[cur].copy_from_slice(new);
}

/// The settings a start uses, into `out`, and a network to fall back on if its own doesn't join, into `fallback`
/// (whether there is one). `file`: the record the picker came with (in RAM from a loader or the web installer, then
/// `from_ram`: it wins, alone; else the file's own). `keep`: the keep sector's image (read_keep), if any: its network
/// wins over the file's (it was chosen later, and worked), and the one before it, or else the file's, is the fallback.
pub fn start_settings(file: &[u8; crate::config::SIZE], from_ram: bool, keep: Option<&[u8; SECTOR]>, out: &mut [u8; crate::config::SIZE],
    fallback: &mut [u8; crate::config::SIZE]) -> bool {
    use crate::config::{SIZE, parse};
    out.copy_from_slice(file);
    let named = |r: &[u8]| parse(r).is_ok_and(|c| !c.ssid.is_empty());
    let Some(k) = keep.filter(|_| !from_ram) else { return false };
    if named(&k[KEEP_SETTINGS..KEEP_PREVIOUS]) || !named(file) && parse(&k[KEEP_SETTINGS..KEEP_PREVIOUS]).is_ok() {
        out.copy_from_slice(&k[KEEP_SETTINGS..KEEP_PREVIOUS]);
    }
    let main = parse(&out[..]).map(|c| c.ssid).unwrap_or(&[]);
    for cand in [&k[KEEP_PREVIOUS..KEEP_PREVIOUS + SIZE], &file[..]] {
        if named(cand) && parse(cand).is_ok_and(|c| c.ssid != main) {
            fallback.copy_from_slice(cand);
            return true;
        }
    }
    false
}

/// The keep sector of one copy carried to another's (a move or an update): true if there was something and it was
/// written. `buf`: a sector's room.
pub fn carry_keep(flash: &mut impl Nor, from: (u32, u32), to: (u32, u32), buf: &mut [u8; SECTOR]) -> bool {
    let (h, s) = read_keep(flash, from.0, from.1, buf);
    (h || s) && write_keep(flash, to.0, to.1, buf)
}

/// Whether the slot at `base` holds an app that the bootloader would run: head and app check (flashapp.rs
/// `load_from`: APP1, board 0 or 1, format 1, CRC16 over the WHOLE body before the trailer), read 256 B at a time
/// (`_buf` is not needed). The only proof a copy is the picker's: a head alone proves nothing (Felucca report step 2).
pub fn valid(flash: &mut impl Nor, base: u32, _buf: &mut [u8; SECTOR]) -> bool {
    checks(flash, base)
}

fn checks(flash: &mut impl Nor, base: u32) -> bool {
    let Some(n) = stored_size(flash, base) else { return false };
    if span(n) > SLOT_SIZE {
        return false;
    }
    let (mut crc, mut at) = (0u16, 0u32);
    let body = n - 8;
    let mut buf = [0u8; 256];
    while at < body {
        let k = (buf.len() as u32).min(body - at) as usize;
        if !flash.read(base + HEAD + at, &mut buf[..k]) {
            return false;
        }
        crc = crc16(crc, &buf[..k]);
        at += k as u32;
    }
    let mut t = [0u8; 8];
    if !flash.read(base + HEAD + body, &mut t) {
        return false;
    }
    t[..4] == *b"APP1" && (t[6] == 0 || t[6] == 1) && t[7] == 1 && u16::from_le_bytes([t[4], t[5]]) == crc
}

/// The slot the bootloader starts by itself now (boot_pick).
pub fn active(flash: &mut impl Nor, buf: &mut [u8; SECTOR]) -> Option<usize> {
    boot_pick(flash, buf)
}

/// Whether [a, a + n) meets any of the ranges.
pub fn overlaps(a: u32, n: u32, ranges: &[(u32, u32)]) -> bool {
    ranges.iter().any(|&(b, m)| a < b + m && b < a + n)
}

/// What to do about the picker before installing a firmware that writes `ranges` (its extents and its footprint).
#[derive(Clone, Copy, PartialEq)]
pub enum Plan {
    /// No copy in flash (started over USB or from a card): nothing to do.
    NotStored,
    /// The active copy is out of the firmware's way.
    Stay(usize),
    /// Move from the active slot to a free one.
    Move { from: usize, to: usize },
    /// No slot is free of the firmware (or the free one holds a firmware's data): the picker's own copies are erased
    /// first (only after PLAY on the no-room screen), so the firmware finds blank flash, as on a fresh unit; the
    /// store comes back at sloppyloops.io/get.
    NoRoom(usize),
}

pub fn plan(flash: &mut impl Nor, ranges: &[(u32, u32)], buf: &mut [u8; SECTOR]) -> Plan {
    let Some(from) = active(flash, buf) else { return Plan::NotStored };
    let size = stored_size(flash, SLOTS[from]).unwrap_or(0);
    let n = footprint(size);
    let fits = |i: usize| n <= SLOT_SIZE && !overlaps(SLOTS[i], n, ranges) && !overlaps(SLOTS[i], n, &[OFF_LIMITS]);
    if fits(from) {
        return Plan::Stay(from);
    }
    // Another slot: free of the firmware, and not over the copy being moved.
    match (0..SLOTS.len()).find(|&i| i != from && fits(i) && !overlaps(SLOTS[i], n, &[(SLOTS[from], n)])) {
        // ...and blank or ours (a firmware's data there: no room, never written).
        Some(to) if !foreign(flash, from, to, buf) => Plan::Move { from, to },
        _ => Plan::NoRoom(from),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Error {
    /// The source copy doesn't check (any more).
    Source,
    /// Erase, program or read failed, or the new copy doesn't check: the old one is left as it was.
    Flash,
    /// The target holds what isn't ours (a firmware's data): nothing written.
    Foreign,
}

/// Moves the stored picker from slot `from` to slot `to` (Plan::Move), as the module says. buf: a sector's room.
pub fn relocate(flash: &mut impl Nor, from: usize, to: usize, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
    copy(flash, from, to, buf)?;
    // Only now the old copy goes: its head sector.
    if !flash.erase(SLOTS[from]) {
        return Err(Error::Flash);
    }
    Ok(())
}

/// The stored picker in slot `from` copied to slot `to`, its keep sector with it, as relocate says (the head last,
/// the copy checked as the bootloader checks it); the source left as it is (a second copy: heal).
pub fn copy(flash: &mut impl Nor, from: usize, to: usize, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
    if !valid(flash, SLOTS[from], buf) {
        return Err(Error::Source);
    }
    let size = stored_size(flash, SLOTS[from]).ok_or(Error::Source)?;
    let (src, dst, n) = (SLOTS[from], SLOTS[to], span(size));
    if footprint(size) > SLOT_SIZE || overlaps(dst, footprint(size), &[(src, footprint(size))]) {
        return Err(Error::Flash);
    }
    // Every sector of the destination blank or ours, before anything is written (store policy rule 3).
    if foreign(flash, from, to, buf) {
        return Err(Error::Foreign);
    }
    let used = HEAD + size;
    let mut at = 0;
    while at < n {
        if !flash.erase(dst + at) {
            return Err(Error::Flash);
        }
        let k = (SECTOR as u32).min(used.saturating_sub(at)) as usize;
        if k > 0 {
            if !flash.read(src + at, &mut buf[..k]) {
                return Err(Error::Flash);
            }
            // The head stays erased until the rest is there.
            let from_byte = if at == 0 { HEAD as usize } else { 0 };
            if from_byte < k && !flash.program(dst + at + from_byte as u32, &buf[from_byte..k]) {
                return Err(Error::Flash);
            }
        }
        at += SECTOR as u32;
    }
    // The body as the source has it, read back (the head excepted, still erased)...
    let mut at = HEAD;
    let mut other = [0u8; 256];
    while at < used {
        let k = (other.len() as u32).min(used - at) as usize;
        if !flash.read(src + at, &mut buf[..k]) || !flash.read(dst + at, &mut other[..k]) || buf[..k] != other[..k] {
            return Err(Error::Flash);
        }
        at += k as u32;
    }
    // ...then the head, last, and the new copy checked as the bootloader checks it. The source's generation goes with
    // it, confirmed (only a picker that came up copies itself).
    let Some(s) = stored(flash, src) else { return Err(Error::Source) };
    let h = head(size, s.generation, s.version, true);
    if !flash.program(dst, &h) || !valid(flash, dst, buf) {
        return Err(Error::Flash);
    }
    // The keep sector (the library's history and the network chosen on the unit), beside the copy that now checks:
    // only a convenience, so a failure here doesn't stop the move.
    let _ = carry_keep(flash, (src, size), (dst, size), buf);
    Ok(())
}

// ---- two copies: a firmware installed by cable (not through the picker) may keep its saves where a copy is ----
//
// The bootloader runs the first slot whose head and app check (fm1-bootloader flashapp.rs `load`): a copy a firmware wrote
// over is passed over for the next. So the picker keeps a second copy in the other slot when that slot is free, and
// on every start (heal) puts things right for the firmware now on the unit: a copy where that firmware writes goes
// (if another copy is safe), and a missing or damaged copy is made again where it doesn't write. Flash that isn't
// blank and isn't the picker's (a firmware's saves) is never written or erased.

/// Whether slot `to` holds anything that isn't ours, measured against the good copy in slot `from` (its footprint):
/// each sector [`claimable`], counting the good copy's own bytes as ours (a copy of it, or one a power cut left half
/// written). A firmware's saves fail it at once.
pub fn foreign(flash: &mut impl Nor, from: usize, to: usize, buf: &mut [u8; SECTOR]) -> bool {
    let Some(size) = stored_size(flash, SLOTS[from]) else { return true };
    let own = owned(flash, to);
    let mut at = 0;
    while at < footprint(size) {
        if !flash.read(SLOTS[from] + at, buf) || claimable(flash, SLOTS[to] + at, Some(&buf[..]), own) == Claim::Foreign {
            return true;
        }
        at += SECTOR as u32;
    }
    false
}

/// What a sector is to the picker (store policy rule 3: it never writes into a firmware's data).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Claim {
    /// Every byte erased.
    Blank,
    /// The picker's own: inside what [`owned`] proved for its slot, or each byte erased or `like`'s (the bytes about
    /// to be written there: a copy a power cut left half written).
    Ours,
    /// Anything else: never erased nor programmed.
    Foreign,
}

/// THE check before every erase or program of a slot or keep sector (keep, self-update, move, second copy, clean-up of
/// an older copy, Remove, erase_all, write_keep): the sector at `at`. `own`: [`owned`] of its slot, taken before the
/// operation wrote anything.
pub fn claimable(flash: &mut impl Nor, at: u32, like: Option<&[u8]>, own: u32) -> Claim {
    let mut b = [0u8; 256];
    let (mut blank, mut same, mut c) = (true, like.is_some(), 0u16);
    for k in (0..SECTOR).step_by(b.len()) {
        if !flash.read(at + k as u32, &mut b) {
            return Claim::Foreign;
        }
        blank &= b.iter().all(|&x| x == 0xFF);
        if let Some(l) = like {
            same &= b.iter().zip(&l[k..k + b.len()]).all(|(&x, &y)| x == 0xFF || x == y);
        }
        if k < SECTOR - 256 || SLOTS.iter().all(|&s| at != s + LEDGER - (SECTOR as u32 - 256)) {
            c = crc16(c, &b);
        }
    }
    if blank {
        Claim::Blank
    } else if same || SLOTS.iter().any(|&s| at >= s && at - s < own) || in_ledger(flash, at, c, &mut b) {
        Claim::Ours
    } else {
        Claim::Foreign
    }
}

// ---- the ledger: a keep over our own copy, cut by the power, stays ours ----
//
// A keep into a slot holding an older copy of ours erases that copy's head first; cut there, the rest of it no longer
// checked, so it wasn't provably ours and every later keep refused the slot for good. So before that first erase (and
// before a retire), the copy's ledger is programmed into its erased tail (no erase: its last sector's last 256 bytes,
// after its trailer): "SLPL", the CRC16 of each of its sectors 1..=LAST (the last without those 256 bytes), CRC16 of
// those 56 bytes. A sector whose bytes still give their CRC is ours. Rewriting the last sector, or a whole retire, takes
// the ledger with it.
const LAST: u32 = SLOT_SIZE / SECTOR as u32 - 2;
/// The ledger's place in a slot.
pub const LEDGER: u32 = (LAST + 1) * SECTOR as u32 - 256;

/// Whether the sector at `at` (its CRC `c`) is one the ledger of its slot vouches for.
fn in_ledger(flash: &mut impl Nor, at: u32, c: u16, l: &mut [u8; 256]) -> bool {
    SLOTS.iter().any(|&s| {
        let k = at.wrapping_sub(s) / SECTOR as u32;
        (1..=LAST).contains(&k) && at >= s && flash.read(s + LEDGER, l) && l[..4] == *b"SLPL"
            && u16::from_le_bytes([l[56], l[57]]) == crc16(0, &l[..56])
            && u16::from_le_bytes([l[2 + 2 * k as usize], l[3 + 2 * k as usize]]) == c
    })
}

/// The ledger of the copy at `base` (`own`: what owned() proved), programmed if it reaches the ledger's sector and that
/// place is erased. A convenience for a cut later: false writes nothing.
pub fn ledger(flash: &mut impl Nor, base: u32, own: u32, buf: &mut [u8; SECTOR]) -> bool {
    let mut l = [0xFFu8; 256];
    l[..4].copy_from_slice(b"SLPL");
    if own <= LEDGER {
        return false;
    }
    for k in 1..=LAST {
        let n = if k == LAST { SECTOR - 256 } else { SECTOR };
        if !flash.read(base + k * SECTOR as u32, buf) || (k == LAST && buf[n..].iter().any(|&x| x != 0xFF)) {
            return false;
        }
        l[2 + 2 * k as usize..4 + 2 * k as usize].copy_from_slice(&crc16(0, &buf[..n]).to_le_bytes());
    }
    let c = crc16(0, &l[..56]);
    l[56..58].copy_from_slice(&c.to_le_bytes());
    flash.program(base + LEDGER, &l)
}

/// Whether a copy may start into slot `i`: its first sector (the head's, erased first) blank or ours.
pub fn takes(flash: &mut impl Nor, i: usize) -> bool {
    let own = owned(flash, i);
    claimable(flash, SLOTS[i], None, own) != Claim::Foreign
}

/// The bytes from slot `i`'s start that are provably the picker's: a copy there that checks in full ([`valid`]: head,
/// APP1, CRC16 over the whole body) owns its span, and its keep sector too when that holds only our records
/// ([`keep_ours`]). No such copy: 0 (a head alone, or a head over someone's data, proves nothing).
pub fn owned(flash: &mut impl Nor, i: usize) -> u32 {
    let base = SLOTS[i];
    match stored_size(flash, base) {
        Some(n) if checks(flash, base) => if keep_ours(flash, base, n) { footprint(n) } else { span(n) },
        _ => 0,
    }
}

/// The copy in `slot` erased (its footprint's sectors that aren't blank, head sector first: cut anywhere, it doesn't
/// check), if all of it is ours (measured against the good copy in `good`, which stays). Also what a cut eviction left.
pub fn evict(flash: &mut impl Nor, slot: usize, good: usize, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
    if slot == good || !valid(flash, SLOTS[good], buf) || foreign(flash, good, slot, buf) {
        return Err(Error::Source);
    }
    let n = footprint(stored_size(flash, SLOTS[good]).ok_or(Error::Source)?);
    let mut at = 0;
    while at < n {
        if !flash.read(SLOTS[slot] + at, buf) {
            return Err(Error::Flash);
        }
        if buf.iter().any(|&b| b != 0xFF) && !flash.erase(SLOTS[slot] + at) {
            return Err(Error::Flash);
        }
        at += SECTOR as u32;
    }
    Ok(())
}

/// Whether the keep sector beside a copy of `size` at `base` is ours: blank, or our records (a history, a settings
/// record, the one before it, boot settings) where they go, at least one of them whole, and every other byte erased.
/// A firmware's saves there (or a record half written) are left alone.
pub fn keep_ours(flash: &mut impl Nor, base: u32, size: u32) -> bool {
    let Some(at) = keep_at(base, size) else { return false };
    let mut b = [0u8; crate::config::SIZE];
    let mut any = false;
    for k in (0..SECTOR).step_by(b.len()) {
        if !flash.read(at + k as u32, &mut b) {
            return false;
        }
        for (j, &x) in b.iter().enumerate() {
            let p = k + j;
            if x != 0xFF {
                any = true;
                if !(p < crate::history::BYTES || (KEEP_SETTINGS..KEEP_BOOT + BOOT_PREFS).contains(&p)) {
                    return false;
                }
            }
        }
    }
    if !any {
        return true;
    }
    // At least one record whole (b: the history's place first, then each record's).
    let mut ok = flash.read(at, &mut b[..crate::history::BYTES]) && crate::history::valid(&b[..crate::history::BYTES]);
    for r in [KEEP_SETTINGS, KEEP_PREVIOUS] {
        ok |= flash.read(at + r as u32, &mut b) && crate::config::parse(&b).is_ok();
    }
    ok || flash.read(at + KEEP_BOOT as u32, &mut b[..BOOT_PREFS]) && boot_prefs(&b[..BOOT_PREFS]).is_some()
}

/// Whether `n` bytes from slot `i` are all erased.
fn blank(flash: &mut impl Nor, i: usize, n: u32, buf: &mut [u8; SECTOR]) -> bool {
    (0..n).step_by(SECTOR).all(|at| flash.read(SLOTS[i] + at, buf) && buf.iter().all(|&b| b == 0xFF))
}

/// What heal did.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Heal {
    /// No copy stored (started over USB or from a card).
    NotStored,
    /// Nothing to do: two copies clear of the firmware, or one with the other slot not free for it.
    Fine,
    /// A second copy made in this slot.
    Mirrored(usize),
    /// The copy in this slot erased: the firmware writes there, and the other copy is clear of it.
    Evicted(usize),
    /// Copied to the second slot, then erased from the first (where the firmware writes).
    Moved(usize, usize),
    /// The only copy is where the firmware writes, and the other slot isn't free (its writes, or data not ours).
    AtRisk(usize),
    /// Erase, program or read failed: what checked before still checks.
    Failed,
}

/// Puts the copies right for a firmware that writes `ranges` (its manifest's writes; unknown: all of VM): see above.
/// Slot B (the second) is preferred for the one kept: fewer firmwares write it at boot (flashwrites.json).
pub fn heal(flash: &mut impl Nor, ranges: &[(u32, u32)], buf: &mut [u8; SECTOR]) -> Heal {
    let good = [valid(flash, SLOTS[0], buf), valid(flash, SLOTS[1], buf)];
    let Some(run) = (0..SLOTS.len()).find(|&i| good[i]) else { return Heal::NotStored };
    let n = footprint(stored_size(flash, SLOTS[run]).unwrap_or(0));
    let clear = |i: usize| n <= SLOT_SIZE && !overlaps(SLOTS[i], n, ranges) && !overlaps(SLOTS[i], n, &[OFF_LIMITS]);
    let other = 1 - run;
    let r = if good[other] {
        // Two copies: one where the firmware writes goes, if the other is clear (B kept when both are in the way).
        match (clear(run), clear(other)) {
            (false, true) => evict(flash, run, other, buf).map(|_| Heal::Evicted(run)),
            (true, false) => evict(flash, other, run, buf).map(|_| Heal::Evicted(other)),
            _ => Ok(Heal::Fine),
        }
    } else if clear(other) && !foreign(flash, run, other, buf) {
        match copy(flash, run, other, buf) {
            Ok(()) if !clear(run) => evict(flash, run, other, buf).map(|_| Heal::Moved(run, other)),
            Ok(()) => Ok(Heal::Mirrored(other)),
            Err(e) => Err(e),
        }
    } else if !clear(other) && !blank(flash, other, n, buf) && !foreign(flash, run, other, buf) {
        // What's left of ours where the firmware writes (an eviction a power cut stopped): erased.
        evict(flash, other, run, buf).map(|_| Heal::Evicted(other))
    } else if clear(run) {
        Ok(Heal::Fine)
    } else {
        Ok(Heal::AtRisk(run))
    };
    r.unwrap_or(Heal::Failed)
}

/// Erases every stored copy of the picker (Plan::NoRoom after the no-room screen's PLAY, or Remove): only what
/// [`owned`] proves is ours (a copy that checks in full, its keep sector if that holds only our records), head sector
/// first, so a cut leaves either a whole copy or none that checks. A head over someone's data, or a keep sector with
/// a firmware's saves, is left byte for byte (store policy rule 3).
pub fn erase_all(flash: &mut impl Nor) -> Result<(), Error> {
    for i in 0..SLOTS.len() {
        let n = owned(flash, i);
        let mut at = 0;
        while at < n {
            if !flash.erase(SLOTS[i] + at) {
                return Err(Error::Flash);
            }
            at += SECTOR as u32;
        }
    }
    Ok(())
}

// ---- the trial start (fm1-bootloader rust/src/flashapp.rs; fm1-bootloader docs/BOOT-V2.md) ----

/// Starts a copy on trial gets (flashapp.rs TRIES).
pub const TRIES: u32 = 2;

/// What a valid head says (flashapp.rs `head`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stored {
    pub size: u32,
    pub generation: u16,
    pub version: u16,
    pub trial: bool,
    /// Tries the bootloader has counted.
    pub used: u32,
}

impl Stored {
    pub fn failed(&self) -> bool {
        self.trial && self.used >= TRIES
    }
}

pub fn stored(flash: &mut impl Nor, base: u32) -> Option<Stored> {
    let mut h = [0u8; 16];
    if base == 0 || !flash.read(base, &mut h) || h[..4] != *b"SLP2" || u16::from_le_bytes([h[14], h[15]]) != crc16(crc16(0, &h[..10]), &h[12..14]) {
        return None;
    }
    let size = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
    (16..=APP_MAX).contains(&size).then_some(Stored {
        size,
        generation: u16::from_le_bytes([h[8], h[9]]),
        version: u16::from_le_bytes([h[12], h[13]]),
        trial: h[10] == 0xFF,
        used: u32::from(h[11] & 1 == 0) + u32::from(h[11] & 2 == 0),
    })
}

/// The slots in the order the bootloader tries them: not failed first, then the newest, then slot order.
pub fn boot_order(flash: &mut impl Nor) -> [Option<(usize, Stored)>; 2] {
    let rank = |c: &Option<(usize, Stored)>| c.map_or(0, |(_, s)| ((u32::from(!s.failed())) << 16 | u32::from(s.generation)) + 1);
    let mut c = [0, 1].map(|i| stored(flash, SLOTS[i]).map(|s| (i, s)));
    if rank(&c[1]) > rank(&c[0]) {
        c.swap(0, 1);
    }
    c
}

/// The slot the bootloader starts by itself (PLAY at power-on): the first in boot_order whose app checks and
/// that hasn't failed (flashapp.rs `load(false)`).
pub fn boot_pick(flash: &mut impl Nor, buf: &mut [u8; SECTOR]) -> Option<usize> {
    boot_order(flash).into_iter().flatten().find(|&(i, s)| !s.failed() && valid(flash, SLOTS[i], buf)).map(|(i, _)| i)
}

/// The generation an update writes: one more than the newest stored.
pub fn next_generation(flash: &mut impl Nor) -> u16 {
    [0, 1].iter().filter_map(|&i| stored(flash, SLOTS[i])).map(|s| s.generation).max().map_or(1, |g| g.wrapping_add(1).max(1))
}

/// The running picker confirming itself (boot v2): its head's byte 10 programmed 00, once it's up (its screens drawn,
/// its keys read, a few seconds). True if it is confirmed now.
pub fn confirm(flash: &mut impl Nor, slot: usize) -> bool {
    let base = SLOTS[slot];
    match stored(flash, base) {
        Some(s) if !s.trial => true,
        Some(_) => {
            let mut b = [0u8];
            flash.program(base + 10, &[0]) && flash.read(base + 10, &mut b) && b[0] == 0
        }
        None => false,
    }
}

/// An update that didn't come up: a copy on trial that used its tries (the bootloader started the one before it, which
/// is running now and finds this). Its slot and the picker version it held, for the metric and so that version isn't
/// taken by itself again.
pub fn failed_update(flash: &mut impl Nor) -> Option<(usize, u16)> {
    (0..SLOTS.len()).find_map(|i| stored(flash, SLOTS[i]).filter(|s| s.failed()).map(|s| (i, s.version)))
}

/// Once the running copy (`keep`) is confirmed: the other slot's copy, if it's an older or failed one of ours (its head
/// checks), erased, head sector first, so heal() can put a second copy of the running one there. False if it failed
/// (what checked before still checks, or no copy is there).
pub fn retire_other(flash: &mut impl Nor, keep: usize, buf: &mut [u8; SECTOR]) -> bool {
    let other = 1 - keep;
    let (Some(k), Some(o)) = (stored(flash, SLOTS[keep]), stored(flash, SLOTS[other])) else { return false };
    if k.trial || !valid(flash, SLOTS[keep], buf) || (o.generation >= k.generation && !o.failed()) {
        return false;
    }
    // Only what is provably ours: a copy that checks in full (a head over a firmware's data proves nothing: left as it
    // is), its keep sector only if that holds our records alone.
    let n = owned(flash, other);
    if n == 0 {
        return false;
    }
    let _ = ledger(flash, SLOTS[other], n, buf);
    let mut at = 0;
    while at < n {
        if !flash.read(SLOTS[other] + at, buf) {
            return false;
        }
        if buf.iter().any(|&b| b != 0xFF) && !flash.erase(SLOTS[other] + at) {
            return false;
        }
        at += SECTOR as u32;
    }
    true
}

/// Where the boot settings are in a keep sector, and their size (flashapp.rs `prefs`).
pub const KEEP_BOOT: usize = KEEP_PREVIOUS + crate::config::SIZE;
pub const BOOT_PREFS: usize = 32;

/// The boot settings (the bootloader reads the first 26 bytes' meaning, the picker the rest).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Prefs {
    /// The splash at power-on (the bootloader's).
    pub splash: bool,
    /// First in line for updates (rollout.rs).
    pub early: bool,
    /// A picker version that failed its trial on this unit: not taken by itself again.
    pub failed: u32,
    pub credit: [u8; 20],
    pub credit_len: usize,
}

impl Prefs {
    pub const DEFAULT: Prefs = Prefs { splash: true, early: false, failed: 0, credit: [0; 20], credit_len: 0 };

    /// "SLPB", flags (bit 0: no splash; bit 1: early updates), the maker credit's length (at most 20; the bootloader
    /// shows capitals, digits and - . / : < > + ?, others as spaces), the credit, the failed version (u32), CRC16/XMODEM
    /// of bytes 0..30.
    pub fn record(&self) -> [u8; BOOT_PREFS] {
        let mut r = [0u8; BOOT_PREFS];
        r[..4].copy_from_slice(b"SLPB");
        r[4] = u8::from(!self.splash) | u8::from(self.early) << 1;
        r[5] = self.credit_len.min(20) as u8;
        r[6..26].copy_from_slice(&self.credit);
        r[26..30].copy_from_slice(&self.failed.to_le_bytes());
        let c = crc16(0, &r[..30]);
        r[30..32].copy_from_slice(&c.to_le_bytes());
        r
    }

    pub fn parse(r: &[u8]) -> Option<Prefs> {
        if r.len() < BOOT_PREFS || r[..4] != *b"SLPB" || u16::from_le_bytes([r[30], r[31]]) != crc16(0, &r[..30]) {
            return None;
        }
        let mut credit = [0u8; 20];
        credit.copy_from_slice(&r[6..26]);
        Some(Prefs {
            splash: r[4] & 1 == 0,
            early: r[4] & 2 != 0,
            failed: u32::from_le_bytes([r[26], r[27], r[28], r[29]]),
            credit,
            credit_len: usize::from(r[5]).min(20),
        })
    }
}

/// (splash on, credit length) if `r` is a record that checks.
pub fn boot_prefs(r: &[u8]) -> Option<(bool, usize)> {
    Prefs::parse(r).map(|p| (p.splash, p.credit_len))
}
