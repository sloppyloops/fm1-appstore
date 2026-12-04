// SPDX-License-Identifier: MIT
//! The library's history: the firmwares installed from the picker, newest first, kept in one flash sector right
//! after the picker's own stored copy inside its slot (relocate.rs `history_at`; nowhere else, and moved with it),
//! when the slot has room. Written only after an install, just before the reset. "SLPYHIS1", a count (u32), then up
//! to MOST entries of an id (32) and a version (16). No hardware here: it builds on a computer, for the host tests.
pub const MAGIC: &[u8; 8] = b"SLPYHIS1";
pub const MOST: usize = 8;
const ENTRY: usize = 48;
pub const BYTES: usize = 12 + MOST * ENTRY;

pub fn valid(sector: &[u8]) -> bool {
    sector.len() >= BYTES && &sector[..8] == MAGIC && (sector[8] as usize) <= MOST
}

/// How many entries.
pub fn count(sector: &[u8]) -> usize {
    if valid(sector) { usize::from(sector[8]) } else { 0 }
}

fn text(f: &[u8]) -> &[u8] {
    &f[..f.iter().position(|&c| c == 0).unwrap_or(f.len())]
}

/// Entry k: its id and version.
pub fn entry(sector: &[u8], k: usize) -> (&[u8], &[u8]) {
    let e = &sector[12 + k * ENTRY..12 + (k + 1) * ENTRY];
    (text(&e[..32]), text(&e[32..]))
}

/// The history with `id` (at `version`) put first, an older entry of it dropped, the oldest past MOST dropped: into
/// out (BYTES), from what `old` holds (anything, if it isn't one).
pub fn push(old: &[u8], id: &[u8], version: &[u8], out: &mut [u8; BYTES]) {
    out.fill(0);
    out[..8].copy_from_slice(MAGIC);
    let mut n = 0;
    let mut put = |out: &mut [u8; BYTES], i: &[u8], v: &[u8]| {
        if n == MOST {
            return;
        }
        let e = &mut out[12 + n * ENTRY..12 + (n + 1) * ENTRY];
        e[..i.len().min(32)].copy_from_slice(&i[..i.len().min(32)]);
        e[32..32 + v.len().min(16)].copy_from_slice(&v[..v.len().min(16)]);
        n += 1;
    };
    put(out, id, version);
    for k in 0..count(old) {
        let (i, v) = entry(old, k);
        if i != id && !i.is_empty() {
            put(out, i, v);
        }
    }
    out[8] = n as u8;
}
