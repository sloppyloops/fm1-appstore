// SPDX-License-Identifier: MIT
//! Self-install and self-update (docs/WEB-INSTALLER.md section 3): the
//! picker's own slot image from the catalog (`picker-fm1.sig`, signed: version, length, where its settings record is,
//! SHA-256; `picker-fm1.bin`: a 16-byte head, replaced as it's written, and the sfx app with an empty record), streamed into a free slot
//! a sector at a time with the running picker's settings written into its record and the app's trailer CRC made
//! again; the first sector (the head) last, only once all of it hashed to the signed SHA-256; then checked as the
//! bootloader checks it (relocate::valid). An update writes another slot when one is free, on trial, and keeps the old
//! copy as the one to fall back on (relocate::retire_other takes it once the new one has confirmed itself).
//! No hardware here: the flash is install.rs's Nor (the unit's, or an image in the host tests).
use crate::catalog::SECTOR;
use crate::install::Nor;
use crate::relocate::{self, HEAD, OFF_LIMITS, SLOT_SIZE, SLOTS};
use crate::sha256::Sha256;

pub const MAGIC: &[u8; 8] = b"SLPYPKR1";
/// The settings record's size (config.rs SIZE) and its empty form's first bytes.
const RECORD: usize = 512;

/// `picker-fm1.sig`'s body: SLPYPKR1, u16 device 1, u16 0, u32 version, u32 image bytes (head and app), u32 where
/// the app's empty settings record is in the image, the image's SHA-256.
pub struct Package<'a> {
    pub version: u32,
    pub bytes: u32,
    pub record_at: u32,
    pub sha256: &'a [u8],
}

impl<'a> Package<'a> {
    pub fn parse(b: &'a [u8]) -> Option<Package<'a>> {
        if b.len() != 56 || &b[..8] != MAGIC || u16::from_le_bytes([b[8], b[9]]) != 1 {
            return None;
        }
        let u = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let p = Package { version: u(12), bytes: u(16), record_at: u(20), sha256: &b[24..56] };
        let app = p.bytes.checked_sub(HEAD)?;
        // A head, an app that fits a slot with its trailer, the record inside the app, and the trailer's CRC field in
        // one sector (written last but one, after the record and all before it).
        let ok = p.bytes > HEAD + 8 + RECORD as u32
            && relocate::span(app) <= SLOT_SIZE
            && p.record_at >= HEAD
            && p.record_at + RECORD as u32 <= p.bytes - 8
            && (p.bytes - 4) / SECTOR as u32 == (p.bytes - 3) / SECTOR as u32;
        ok.then_some(p)
    }
}

/// The slot (B first, then A) a copy of `bytes` (head and app) fits in: whole, clear of `ranges` (the installed firmware's
/// writes) and of what no slot may meet, and not `except` (the copy being updated).
pub fn free_slot(ranges: &[(u32, u32)], bytes: u32, except: Option<usize>) -> Option<usize> {
    free_slot_where(ranges, bytes, except, |_| true)
}

/// free_slot, of the slots `ok` takes (picker.rs: its first sector blank or ours, relocate::claimable).
pub fn free_slot_where(ranges: &[(u32, u32)], bytes: u32, except: Option<usize>, mut ok: impl FnMut(usize) -> bool) -> Option<usize> {
    let n = relocate::footprint(bytes - HEAD);
    // Slot B first: fewer firmwares write it at boot (flashwrites.json); a second copy goes in A (relocate::heal).
    (0..SLOTS.len()).rev().find(|&i| {
        Some(i) != except
            && n <= SLOT_SIZE
            && !relocate::overlaps(SLOTS[i], n, ranges)
            && !relocate::overlaps(SLOTS[i], n, &[OFF_LIMITS])
            && except.is_none_or(|e| !relocate::overlaps(SLOTS[i], n, &[(SLOTS[e], SLOT_SIZE)]))
            && ok(i)
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    /// More or less than signed, or not the SHA-256 signed: nothing usable written (no head).
    Image,
    /// Erase, program or read failed, or the copy doesn't check as the bootloader checks it.
    Flash,
    /// A sector of the slot holds what isn't ours (a firmware's data, relocate::claimable): not written; the sectors
    /// this copy had written into blank flash are erased again, the head never written.
    Foreign,
}

/// One self-install or update, fed the image as it comes.
pub struct Writer<'a, 'p> {
    p: &'a Package<'p>,
    base: u32,
    record: &'a [u8; RECORD],
    sector: &'a mut [u8; SECTOR],
    first: &'a mut [u8; SECTOR],
    scratch: &'a mut [u8; SECTOR],
    fill: usize,
    /// Bytes of the image taken so far (whole sectors), its hash, the app's CRC so far, sectors written.
    done: u32,
    sha: Sha256,
    crc: u16,
    pub written: u32,
    dry: bool,
    /// The head written: generation, version, confirmed (`head`).
    head: (u16, u16, bool),
    /// What relocate::owned proved ours in the slot before anything was written, and the sectors that were blank and
    /// written since (bit k: sector k), to erase again if a later sector turns out not to be ours.
    own: u32,
    fresh: u32,
}

impl<'a, 'p> Writer<'a, 'p> {
    /// Into slot `slot`; `record`: the settings the copy will start with (the running picker's). Its head sector is
    /// erased first, so nothing half-written there ever checks.
    #[allow(clippy::too_many_arguments)]
    pub fn new(p: &'a Package<'p>, slot: usize, record: &'a [u8; RECORD], flash: &mut impl Nor, sector: &'a mut [u8; SECTOR],
        first: &'a mut [u8; SECTOR], scratch: &'a mut [u8; SECTOR], dry: bool) -> Result<Writer<'a, 'p>, Error> {
        let base = SLOTS[slot];
        // Blank or ours, before the first write (store policy rule 3): a copy that checks in full, or blank flash.
        let own = relocate::owned(flash, slot);
        if relocate::claimable(flash, base, None, own) == relocate::Claim::Foreign {
            return Err(Error::Foreign);
        }
        // Over a copy of ours: its ledger first (relocate::ledger), so a cut from here on leaves the slot ours.
        if !dry && own > 0 {
            let _ = relocate::ledger(flash, base, own, scratch);
        }
        if !dry && !flash.erase(base) {
            return Err(Error::Flash);
        }
        Ok(Writer { p, base, record, sector, first, scratch, fill: 0, done: 0, sha: Sha256::new(), crc: 0, written: 0, dry,
            head: (1, p.version as u16, true), own, fresh: 0 })
    }

    /// The copy's head (relocate::head): its generation, and whether it's confirmed already. An update's is on trial,
    /// one more than the newest stored: the bootloader counts its starts and starts the copy before it (left as it
    /// is) if it never confirms itself. A self-install's (the picker running now, from RAM) is confirmed.
    pub fn head(mut self, generation: u16, confirmed: bool) -> Self {
        self.head = (generation, self.p.version as u16, confirmed);
        self
    }

    pub fn feed(&mut self, flash: &mut impl Nor, mut data: &[u8]) -> Result<(), Error> {
        while !data.is_empty() {
            if self.done + self.fill as u32 >= self.p.bytes {
                return Err(Error::Image);
            }
            let n = (SECTOR - self.fill).min(data.len()).min((self.p.bytes - self.done) as usize - self.fill);
            self.sector[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill == SECTOR && self.done + (SECTOR as u32) < self.p.bytes {
                self.sector_done(flash, SECTOR)?;
            }
        }
        Ok(())
    }

    /// Sector at `done` (n bytes of the image): hashed as signed, the record written in, the CRC carried on, and
    /// written (the first kept for last).
    fn sector_done(&mut self, flash: &mut impl Nor, n: usize) -> Result<(), Error> {
        let at = self.done;
        self.sha.update(&self.sector[..n]);
        // The record's bytes in this sector, from the running picker's.
        let (r0, r1) = (self.p.record_at, self.p.record_at + RECORD as u32);
        for k in 0..n as u32 {
            let i = at + k;
            if (r0..r1).contains(&i) {
                self.sector[k as usize] = self.record[(i - r0) as usize];
            }
        }
        // The app's CRC: its bytes from the head's end up to its 8-byte trailer, as patched; the trailer's CRC field
        // (in the last sector) made again.
        let (app0, trailer) = (HEAD, self.p.bytes - 8);
        let from = at.max(app0);
        let to = (at + n as u32).min(trailer);
        if from < to {
            self.crc = relocate::crc16(self.crc, &self.sector[(from - at) as usize..(to - at) as usize]);
        }
        if (at..at + n as u32).contains(&(self.p.bytes - 4)) {
            let k = (self.p.bytes - 4 - at) as usize;
            self.sector[k..k + 2].copy_from_slice(&self.crc.to_le_bytes());
        }
        self.sector[n..].fill(0xFF);
        if at == 0 {
            self.first.copy_from_slice(&self.sector[..]);
            // (After the hash: the signed image's own head is a placeholder.)
            let (g, v, c) = self.head;
            self.first[..HEAD as usize].copy_from_slice(&relocate::head(self.p.bytes - HEAD, g, v, c));
        } else {
            // Each sector blank, ours, or already these very bytes (a keep a power cut stopped); else stop, and erase
            // again what this copy wrote into blank flash: nothing of someone else's is ever touched.
            match relocate::claimable(flash, self.base + at, Some(&self.sector[..]), self.own) {
                relocate::Claim::Foreign => {
                    for k in 0..32 {
                        if self.fresh & 1 << k != 0 && !self.dry && !flash.erase(self.base + k * SECTOR as u32) {
                            return Err(Error::Flash);
                        }
                    }
                    return Err(Error::Foreign);
                }
                relocate::Claim::Blank => self.fresh |= 1 << (at / SECTOR as u32),
                relocate::Claim::Ours => {}
            }
            if !self.dry {
                write(flash, self.base + at, &self.sector[..], &mut self.scratch[..])?;
                self.written += 1;
            }
        }
        self.done += n as u32;
        self.fill = 0;
        Ok(())
    }

    /// After the last byte: all of it as signed? Then the first sector (the head), and the copy checked as the
    /// bootloader checks it.
    pub fn finish(mut self, flash: &mut impl Nor) -> Result<u32, Error> {
        let n = self.fill;
        if self.done + n as u32 != self.p.bytes {
            return Err(Error::Image);
        }
        self.sector_done(flash, n)?;
        let sha = core::mem::replace(&mut self.sha, Sha256::new()).finish();
        if sha[..] != *self.p.sha256 {
            return Err(Error::Image);
        }
        if self.dry {
            return Ok(0);
        }
        write(flash, self.base, &self.first[..], &mut self.scratch[..])?;
        self.written += 1;
        if !relocate::valid(flash, self.base, self.scratch) {
            return Err(Error::Flash);
        }
        Ok(self.written)
    }
}

fn write(flash: &mut impl Nor, at: u32, data: &[u8], scratch: &mut [u8]) -> Result<(), Error> {
    if !flash.erase(at) {
        return Err(Error::Flash);
    }
    if data.iter().any(|&b| b != 0xFF) && !flash.program(at, data) {
        return Err(Error::Flash);
    }
    if !flash.read(at, scratch) || scratch != data {
        return Err(Error::Flash);
    }
    Ok(())
}
