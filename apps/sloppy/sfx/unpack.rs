// SPDX-License-Identifier: MIT
//! The self-extracting picker's stream (tools/sloppy_sfx.py): "SFX1", the app file's length (LE32), the number of
//! packs (LE32, 1), where the app's settings record is in it (LE32, config.rs; all ones: none), then the pack: the
//! whole app through m-bootloader's call filter (tools/pack_stage1.py) and upkr -9 -p 2, behind a 12-byte header
//! (upkr32.rs: m-bootloader's unpacker with 32-bit lengths). Then the whole app's APP1 trailer is checked
//! (CRC16/XMODEM of all before it), as a loader would. Shared by the stub
//! (stub.rs) and its host test (tests/sloppy_sfx_host.rs). No allocation; output and input are cells, as upkr.rs takes.
use core::cell::Cell;
use crate::upkr32::{PROBS, unpack_pack};

pub const MAGIC: [u8; 4] = *b"SFX1";
const HEAD: usize = 16;
/// The settings record's size (config.rs SIZE): the stub copies its own, uncompressed, over the app's.
pub const RECORD: usize = 512;

fn le32(b: &[Cell<u8>], at: usize) -> usize {
    (0..4).fold(0, |v, i| v | (b[at + i].get() as usize) << (8 * i))
}

fn crc16(data: &[Cell<u8>]) -> u16 {
    let mut crc = 0u16;
    for b in data {
        crc ^= (b.get() as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// Unpacks the stream into the start of `out`: the app's length and where its settings record is, if every pack and
/// the app's trailer check.
pub fn unpack_all(out: &[Cell<u8>], stream: &[Cell<u8>], probs: &mut [u8; PROBS]) -> Option<(usize, Option<usize>)> {
    if stream.len() < HEAD || (0..4).any(|i| stream[i].get() != MAGIC[i]) {
        return None;
    }
    let (total, count, record) = (le32(stream, 4), le32(stream, 8), le32(stream, 12));
    if total < 16 || total > out.len() || count == 0 || count > 16 {
        return None;
    }
    let record = (record != 0xffff_ffff).then_some(record).filter(|&r| r + RECORD <= total - 8);
    if count != 1 {
        return None;
    }
    let done = unpack_pack(out, stream.get(HEAD..)?, probs)?;
    if done != total {
        return None;
    }
    let app = &out[..total];
    let t = &app[total - 8..];
    let ok = t[0].get() == b'A' && t[1].get() == b'P' && t[2].get() == b'P' && t[3].get() == b'1'
        && crc16(&app[..total - 8]) == (t[4].get() as u16 | (t[5].get() as u16) << 8);
    ok.then_some((total, record))
}

/// The settings record into the app at `at`, if it's one sloppy_cfg.py filled (`SLPYCFG1`): else the app keeps its own.
pub fn put_record(out: &[Cell<u8>], at: usize, record: &[Cell<u8>]) {
    let filled = record.len() >= RECORD && b"SLPYCFG1".iter().enumerate().all(|(i, &c)| record[i].get() == c);
    if filled {
        for i in 0..RECORD {
            out[at + i].set(record[i].get());
        }
    }
}
