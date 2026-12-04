// SPDX-License-Identifier: MIT
//! Writing a firmware's image into flash as it streams in, after apps/slots' load (slotfile.rs `load`, `write_sector`):
//! each 4 KiB sector is checked against the signed manifest's SHA-256 **before** anything touches the flash, compared
//! with what's there (the same is skipped), and otherwise erased, programmed and read back.
//!
//! - **Where:** only the manifest's extents, and only an app extent from 0x4000 (to 0x97000 at most) and resource
//!   extents inside 0x97000..0xE0000: anything else is refused before the first byte is fetched. Never the boot area,
//!   VM's settings past the resource region, BTIF, USR or key_mac.
//! - **Order:** as slots does, the first app sector (0x4000, the app's head) is erased before anything else is written
//!   and programmed last of all, after the resource region: an install that stops leaves no head, which the
//!   bootloader's checked start refuses (its menu opens). Run again, every sector already right is skipped: it resumes.
//! - **Clean start** ([`clean`]): before the image, the firmware data area (all of VM, 0x93000..0xE9000) is erased,
//!   but never the picker's slot, the image's own extents, nor anything
//!   outside VM (boot area, BTIF, USR, key_mac). The head goes first, so a cut mid-way leaves no startable firmware
//!   (the bootloader opens the picker) rather than the new one on half its old data; run again, it carries on.
//! - **Dry run:** everything but erasing and programming; it counts what would change.
//!
//! No hardware here: the flash is the caller's ([`Nor`]: the unit's chip in main.rs, an image with power cuts in
//! tests/sloppy_host.rs).
use crate::catalog::{Manifest, SECTOR};
use crate::sha256::{Sha256, sha256};

pub const APP_AT: u32 = 0x4000;
/// The app extent ends by here: VM, the firmware's own settings, starts at 0x93000 on every package scanned, and the
/// largest protected image seen ends below 0x97000.
pub const APP_END_MOST: u32 = 0x9_7000;
/// A resource region (fm1-base's RES1, Melodee's MRS1) lies in here.
pub const RES_LO: u32 = 0x9_7000;
pub const RES_HI: u32 = 0xE_0000;

/// The flash, a sector at a time.
pub trait Nor {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool;
    /// Erases the 4 KiB sector at `at`.
    fn erase(&mut self, at: u32) -> bool;
    /// Programs a whole erased 4 KiB sector at `at`.
    fn program(&mut self, at: u32, data: &[u8]) -> bool;
}

#[derive(Clone, Copy, PartialEq)]
pub enum Error {
    /// An extent outside what an install may write.
    Range,
    /// A sector whose SHA-256 isn't the manifest's: nothing of it was written.
    Hash,
    /// More data than the manifest says, or less by the end.
    Length,
    /// Erase, program or read failed, or what was read back isn't what was written.
    Flash,
    /// After all of it, the flash doesn't hash to the image's SHA-256.
    Verify,
    /// This unit's flash chip is none an FM-1 is known to have.
    UnknownChip,
    /// The image is scrambled for another chip key.
    ChipKey,
}

impl Error {
    pub fn code(self) -> u32 {
        match self {
            Error::Range => 2001,
            Error::Hash => 2002,
            Error::Length => 2003,
            Error::Flash => 2004,
            Error::Verify => 2005,
            Error::UnknownChip => 2006,
            Error::ChipKey => 2007,
        }
    }

    pub fn words(self) -> &'static [u8] {
        match self {
            Error::Range => b"This firmware can't go on an FM-1",
            Error::Hash => b"The download was damaged",
            Error::Length => b"The download was damaged",
            Error::Flash => b"The FM-1's memory didn't take it",
            Error::Verify => b"The FM-1's memory didn't take it",
            Error::UnknownChip => b"This FM-1's memory chip is unknown",
            Error::ChipKey => b"It's made for another kind of FM-1",
        }
    }
}

/// How a unit takes a firmware.
#[derive(Clone, Copy, PartialEq)]
pub enum Takes {
    Fully,
    /// It installs and plays, but it's known not to save on this unit's flash chip (built before felucca-bsp knew
    /// the UC25HQ80). Allowed, with a warning (decided 2026-12-02): with this bootloader, PLAY at power-on still reaches the
    /// picker, so the "can't update out" lock is gone.
    NoSaves,
}

/// Whether this unit (its flash chip's JEDEC ID, its chip key) may take the firmware: refused for a chip no FM-1 is
/// known to have, another chip key, or flash an install may not write; a chip the manifest names as one it can't
/// save on takes it, with a warning.
pub fn policy(m: &Manifest, jedec: u32, chip_key: u16) -> Result<Takes, Error> {
    if jedec != crate::catalog::JEDEC_P25Q80 && jedec != crate::catalog::JEDEC_UC25HQ80 {
        return Err(Error::UnknownChip);
    }
    if m.chip_key != chip_key {
        return Err(Error::ChipKey);
    }
    if !allowed(m) {
        return Err(Error::Range);
    }
    Ok(if m.refuses(jedec) { Takes::NoSaves } else { Takes::Fully })
}

/// Whether installing `m` over the firmware now on the unit (`installed`: its catalog id; None: one the catalog doesn't
/// know, or none) must start clean: its manifest names that firmware, or any other ("*").
pub fn clean_forced(m: &Manifest, installed: Option<&[u8]>) -> bool {
    if installed == Some(m.id) {
        return false;
    }
    let tag = installed.map(|id| {
        let h = sha256(id);
        [h[0], h[1], h[2], h[3]]
    });
    m.clean_over[..m.clean_over_count].iter().any(|c| *c == [0; 4] || Some(*c) == tag)
}

/// Whether a clean start erases the sector at `at`: anywhere in VM (not only the new firmware's footprint: the
/// surveys have Sloop writing 0x97000/0x9F000 and ChoralRoot 0xB4000, yet Sloop's data crashed ChoralRoot, so its
/// start reads more of VM than it writes), but not in `keep` (the picker's slot) nor in the image's own extents.
pub fn cleans(m: &Manifest, keep: Option<(u32, u32)>, at: u32) -> bool {
    let within = |r: (u32, u32)| at >= r.0 && at < r.0.saturating_add(r.1);
    at >= crate::catalog::VM_LO
        && at < crate::catalog::VM_HI
        && !keep.is_some_and(within)
        && !m.extents[..m.extent_count].iter().any(|x| within((x.flash, x.bytes)))
}

/// Clean start: the head (0x4000) erased, then every sector [`cleans`] picks that isn't blank already. The sectors
/// erased (in a dry run: that would be).
pub fn clean(m: &Manifest, keep: Option<(u32, u32)>, flash: &mut impl Nor, scratch: &mut [u8; SECTOR], dry: bool) -> Result<u32, Error> {
    let mut n = 0;
    let mut at = APP_AT;
    while at < crate::catalog::VM_HI {
        if at == APP_AT || cleans(m, keep, at) {
            if !flash.read(at, &mut scratch[..]) {
                return Err(Error::Flash);
            }
            if scratch.iter().any(|&b| b != 0xFF) {
                n += 1;
                if !dry && !flash.erase(at) {
                    return Err(Error::Flash);
                }
            }
        }
        at = if at == APP_AT { crate::catalog::VM_LO } else { at + SECTOR as u32 };
    }
    Ok(n)
}

/// Counts, for the log and the screen.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Stats {
    /// Sectors checked against their hash (all of them, at the end).
    pub checked: u32,
    /// Already as the image has them: skipped.
    pub same: u32,
    /// Different: written (or, in a dry run, would be).
    pub changed: u32,
    /// Erased and programmed.
    pub written: u32,
}

/// Whether a manifest's extents are all where an install may write: the app from 0x4000, resource regions in theirs.
pub fn allowed(m: &Manifest) -> bool {
    let x = &m.extents[..m.extent_count];
    if x.is_empty() || x[0].flash != APP_AT || x[0].flags & 1 != 0 || x[0].flash + x[0].bytes > APP_END_MOST {
        return false;
    }
    x[1..].iter().all(|r| r.flags & 1 != 0 && r.flash >= RES_LO && r.flash + r.bytes <= RES_HI)
}

/// One install (or dry run) of one manifest's image, fed as it arrives.
pub struct Install<'a, 'm> {
    m: &'a Manifest<'m>,
    dry: bool,
    /// The sector filling, the first app sector kept for last, and one read from flash.
    sector: &'a mut [u8; SECTOR],
    first: &'a mut [u8; SECTOR],
    scratch: &'a mut [u8; SECTOR],
    fill: usize,
    /// Sectors done.
    next: u32,
    /// The first app sector differs from flash, and is to be written last.
    first_changed: bool,
    /// 0x4000 has been erased (before the first other write).
    head_erased: bool,
    whole: Sha256,
    pub stats: Stats,
}

impl<'a, 'm> Install<'a, 'm> {
    /// None if the manifest names flash it may not write.
    pub fn new(
        m: &'a Manifest<'m>,
        dry: bool,
        sector: &'a mut [u8; SECTOR],
        first: &'a mut [u8; SECTOR],
        scratch: &'a mut [u8; SECTOR],
    ) -> Result<Install<'a, 'm>, Error> {
        if !allowed(m) {
            return Err(Error::Range);
        }
        Ok(Install { m, dry, sector, first, scratch, fill: 0, next: 0, first_changed: false, head_erased: false,
            whole: Sha256::new(), stats: Stats::default() })
    }

    /// The image's next bytes. Each sector, once whole, is checked and written; an error stops it where it is.
    pub fn feed(&mut self, flash: &mut impl Nor, mut data: &[u8]) -> Result<(), Error> {
        while !data.is_empty() {
            if self.next >= self.m.sectors {
                return Err(Error::Length);
            }
            let n = (SECTOR - self.fill).min(data.len());
            self.sector[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill == SECTOR {
                self.fill = 0;
                self.sector_done(flash)?;
            }
        }
        Ok(())
    }

    /// Sectors done of all.
    pub fn progress(&self) -> (u32, u32) {
        (self.next, self.m.sectors)
    }

    fn sector_done(&mut self, flash: &mut impl Nor) -> Result<(), Error> {
        let k = self.next;
        // Before anything else: the signed hash.
        if sha256(&self.sector[..]) != *self.m.sector_sha256(k) {
            return Err(Error::Hash);
        }
        self.whole.update(&self.sector[..]);
        self.stats.checked += 1;
        self.next += 1;
        let at = self.m.sector_flash(k).ok_or(Error::Range)?;
        if !flash.read(at, &mut self.scratch[..]) {
            return Err(Error::Flash);
        }
        let same = self.scratch[..] == self.sector[..];
        if at == APP_AT {
            // The head: written last.
            self.first.copy_from_slice(&self.sector[..]);
            self.first_changed = !same;
        }
        if same {
            self.stats.same += 1;
            return Ok(());
        }
        self.stats.changed += 1;
        if at == APP_AT || self.dry {
            return Ok(());
        }
        self.erase_head(flash)?;
        write(flash, at, &self.sector[..], &mut self.scratch[..])?;
        self.stats.written += 1;
        Ok(())
    }

    /// 0x4000 erased, once, before the first other sector is written.
    fn erase_head(&mut self, flash: &mut impl Nor) -> Result<(), Error> {
        if !self.head_erased {
            if !flash.erase(APP_AT) {
                return Err(Error::Flash);
            }
            self.head_erased = true;
        }
        Ok(())
    }

    /// After the last byte: the head written, then all of it read back and hashed against the image's SHA-256 (in a
    /// dry run, only if nothing would change).
    pub fn finish(mut self, flash: &mut impl Nor) -> Result<Stats, Error> {
        if self.fill != 0 || self.next != self.m.sectors {
            return Err(Error::Length);
        }
        let whole = core::mem::replace(&mut self.whole, Sha256::new()).finish();
        if whole != *self.m.image_sha256 {
            return Err(Error::Hash);
        }
        if self.dry {
            return Ok(self.stats);
        }
        if self.first_changed || self.head_erased {
            if !self.head_erased && !flash.erase(APP_AT) {
                return Err(Error::Flash);
            }
            self.head_erased = true;
            write_erased(flash, APP_AT, &self.first[..], &mut self.scratch[..])?;
            self.stats.written += 1;
        }
        let mut h = Sha256::new();
        for x in &self.m.extents[..self.m.extent_count] {
            let mut at = x.flash;
            while at < x.flash + x.bytes {
                if !flash.read(at, &mut self.scratch[..]) {
                    return Err(Error::Flash);
                }
                h.update(&self.scratch[..]);
                at += SECTOR as u32;
            }
        }
        if h.finish() != *self.m.image_sha256 {
            return Err(Error::Verify);
        }
        Ok(self.stats)
    }
}

/// A sector erased, programmed (unless the data is blank) and read back.
fn write(flash: &mut impl Nor, at: u32, data: &[u8], scratch: &mut [u8]) -> Result<(), Error> {
    if !flash.erase(at) {
        return Err(Error::Flash);
    }
    write_erased(flash, at, data, scratch)
}

fn write_erased(flash: &mut impl Nor, at: u32, data: &[u8], scratch: &mut [u8]) -> Result<(), Error> {
    if data.iter().any(|&b| b != 0xFF) && !flash.program(at, data) {
        return Err(Error::Flash);
    }
    if !flash.read(at, scratch) || scratch != data {
        return Err(Error::Flash);
    }
    Ok(())
}

/// The SHA-256 of `bytes` of flash from 0x4000: what's installed, to compare with the index's app hashes.
pub fn installed_sha256(flash: &mut impl Nor, bytes: u32, scratch: &mut [u8; SECTOR], mut tick: impl FnMut()) -> Option<[u8; 32]> {
    let mut h = Sha256::new();
    let mut at = APP_AT;
    while at < APP_AT + bytes {
        let n = (SECTOR as u32).min(APP_AT + bytes - at) as usize;
        if !flash.read(at, &mut scratch[..n]) {
            return None;
        }
        h.update(&scratch[..n]);
        at += n as u32;
        tick();
    }
    Some(h.finish())
}
