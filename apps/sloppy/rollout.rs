// SPDX-License-Identifier: MIT
//! Boot v2: staged rollout of picker updates (fm1-bootloader docs/BOOT-V2.md, "Auto-update"). The
//! catalog says, signed, what share of units take a new picker by themselves; each unit works out its own place in
//! line from its own id, on the unit, and never sends it. A bad release is stopped by signing the file again with the
//! share at 0 (or `stopped`), and replaced by a newer version (the release before, rebuilt with a higher number).
//!
//! `picker-fm1.roll`, beside picker-fm1.sig and signed the same way (SLPYSIG1 envelope); its body, 24 bytes:
//! "SLPYROL1", u32 the version it's about (picker-fm1.sig's), u16 the share in thousandths (0 to 1000), u16 flags (bit
//! 0: stopped, nobody takes it by themselves; bit 1: stable, units with only one slot free (no copy to fall back on)
//! take it too), u32 the oldest version that takes it by itself (older ones are offered it, by hand), u32 0.
//! No file, or one about another version: nobody updates by themselves (offered by hand only): it fails closed.
use crate::sha256::Sha256;

pub const MAGIC: &[u8; 8] = b"SLPYROL1";

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rollout {
    pub version: u32,
    pub permille: u16,
    pub stopped: bool,
    pub stable: bool,
    pub min_from: u32,
}

impl Rollout {
    pub fn parse(b: &[u8]) -> Option<Rollout> {
        if b.len() != 24 || &b[..8] != MAGIC {
            return None;
        }
        let u32_at = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let permille = u16::from_le_bytes([b[12], b[13]]);
        let flags = u16::from_le_bytes([b[14], b[15]]);
        (permille <= 1000 && flags & !3 == 0 && u32_at(20) == 0).then_some(Rollout {
            version: u32_at(8),
            permille,
            stopped: flags & 1 != 0,
            stable: flags & 2 != 0,
            min_from: u32_at(16),
        })
    }

    pub fn body(&self) -> [u8; 24] {
        let mut b = [0u8; 24];
        b[..8].copy_from_slice(MAGIC);
        b[8..12].copy_from_slice(&self.version.to_le_bytes());
        b[12..14].copy_from_slice(&self.permille.to_le_bytes());
        b[14..16].copy_from_slice(&(u16::from(self.stopped) | u16::from(self.stable) << 1).to_le_bytes());
        b[16..20].copy_from_slice(&self.min_from.to_le_bytes());
        b
    }
}

/// The unit's place in line for `version`, 0 to 999: from SHA-256 of "SLPYROLL", the unit's own id (its flash chip's
/// unique id; it never leaves the unit) and the version, so even, and drawn again for every release (not always the same
/// units first).
pub fn bucket(unit: &[u8; 8], version: u32) -> u16 {
    let mut h = Sha256::new();
    h.update(b"SLPYROLL");
    h.update(unit);
    h.update(&version.to_le_bytes());
    let d = h.finish();
    (u32::from_le_bytes([d[0], d[1], d[2], d[3]]) % 1000) as u16
}

/// Why a newer picker isn't taken by itself (it's still offered, by hand, unless stopped or failed here).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wait {
    /// No newer one.
    Current,
    /// That version already failed its trial on this unit (it didn't come up): never again by itself.
    FailedHere,
    /// No rollout file for it (fails closed).
    NotStaged,
    /// Stopped by the catalog (a bad release).
    Stopped,
    /// This picker is older than the rollout's oldest.
    TooOld,
    /// Only one slot is free, so no copy to fall back on: only stable releases.
    NoFallback,
    /// Not this unit's turn yet.
    NotYet,
}

/// Whether to update by itself now: `running` this picker's version, `offered` picker-fm1.sig's, `roll` the rollout
/// file (if it checked), `early` the unit's "early updates" setting (first in line), `fallback` whether the update can
/// keep the copy before it (two slots free of the firmware and a boot v2 bootloader), `failed` the version that failed
/// its trial here, if any (relocate::failed_update).
pub fn decide(running: u32, offered: u32, roll: Option<&Rollout>, bucket: u16, early: bool, fallback: bool, failed: Option<u32>) -> Result<(), Wait> {
    if offered <= running {
        return Err(Wait::Current);
    }
    if failed == Some(offered) {
        return Err(Wait::FailedHere);
    }
    let Some(r) = roll.filter(|r| r.version == offered) else { return Err(Wait::NotStaged) };
    if r.stopped {
        Err(Wait::Stopped)
    } else if running < r.min_from {
        Err(Wait::TooOld)
    } else if !fallback && !r.stable {
        Err(Wait::NoFallback)
    } else if early || bucket < r.permille {
        Ok(())
    } else {
        Err(Wait::NotYet)
    }
}
