// SPDX-License-Identifier: MIT
//! The self-extracting picker, run on a computer as the unit runs it: sloppy_sfx_host APP SFX_APP NAME=ADDR...
//! (the linker's symbols, hex). The file is laid into a RAM of the app slot at 0x01C30000, .hi copied up to where it
//! runs, the stream unpacked over the slot's start with m-bootloader's unpacker (apps/sloppy/sfx/unpack.rs, the stub's
//! own code): it must give back APP byte for byte, the stream must not be overwritten before it's read, and damaged
//! streams must be refused. Run by the build of every -sfx.app.
#[allow(dead_code)]
#[path = "../apps/sloppy/sfx/unpack.rs"]
mod unpack;
#[allow(dead_code)]
#[path = "../apps/sloppy/sfx/upkr32.rs"]
mod upkr32;

use std::cell::Cell;
use std::process::exit;

const BASE: usize = 0x01c3_0000;
const TOP: usize = 0x01c7_f000;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        exit(2);
    }
    let app = std::fs::read(&args[1]).unwrap_or_else(|_| exit(2));
    let sfx = std::fs::read(&args[2]).unwrap_or_else(|_| exit(2));
    let sym = |name: &str| -> usize {
        args[3..].iter().find_map(|a| a.strip_prefix(name).and_then(|v| v.strip_prefix('=')))
            .and_then(|v| usize::from_str_radix(v, 16).ok()).unwrap_or_else(|| { eprintln!("no {name}"); exit(2) })
    };
    let (lma, start, end) = (sym("__hi_lma"), sym("__hi_start"), sym("__hi_end"));
    let (s0, s1, room_end, rec) = (sym("sfx_stream"), sym("sfx_stream_end"), sym("__app_room_end"), sym("sfx_record"));
    // The outer file: a RAM app with its own trailer.
    let n = sfx.len();
    let crc = |d: &[u8]| d.iter().fold(0u16, |mut c, &b| {
        c ^= u16::from(b) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 };
        }
        c
    });
    if &sfx[n - 8..n - 4] != b"APP1" || crc(&sfx[..n - 8]) != u16::from_le_bytes([sfx[n - 4], sfx[n - 3]]) || n > 0x4fd80 {
        eprintln!("{}: not a good RAM app", args[2]);
        exit(1);
    }
    let run_with = |file: &[u8], stream_damage: Option<usize>| -> Option<Vec<u8>> {
        let mut ram = vec![0u8; TOP - BASE];
        ram[..n].copy_from_slice(file);
        // sloppy_sfx_lo: .hi up, word by word.
        let (from, to, k) = (lma - BASE, start - BASE, end - start);
        if to < n || to < app.len() || end > TOP {
            return None;
        }
        let hi = ram[from..from + k].to_vec();
        ram[to..to + k].copy_from_slice(&hi);
        if let Some(i) = stream_damage {
            ram[s0 - BASE + i] ^= 0x10;
        }
        // sloppy_sfx_hi: the stream unpacked over the slot's start, in the same RAM.
        let cells = Cell::from_mut(&mut ram[..]).as_slice_of_cells();
        let (got, record) = unpack::unpack_all(&cells[..room_end - BASE], &cells[s0 - BASE..s1 - BASE], &mut [0; upkr32::PROBS])?;
        if let Some(at) = record {
            unpack::put_record(&cells[..room_end - BASE], at, &cells[rec - BASE..rec - BASE + unpack::RECORD]);
        }
        Some(ram[..got].to_vec())
    };
    let run = |damage: Option<usize>| run_with(&sfx, damage);
    match run(None) {
        Some(out) if out == app => {}
        _ => {
            eprintln!("{}: does not unpack to {}", args[2], args[1]);
            exit(1);
        }
    }
    // Damage anywhere in the stream: refused (or, by chance, the same app), never anything else.
    let (mut refused, len) = (0, s1 - s0);
    for k in 0..64 {
        let i = 12 + (k * 7919) % (len - 12);
        match run(Some(i)) {
            None => refused += 1,
            Some(out) if out == app => {}
            Some(_) => {
                eprintln!("{}: damage at {i} unpacked to something else", args[2]);
                exit(1);
            }
        }
    }
    // Settings written into the file (as sloppy_cfg.py does, at the record's place in the file, uncompressed) land
    // over the app's empty record; the rest of the app as it was.
    let file_rec = rec - BASE - (start - lma);
    if &sfx[file_rec..file_rec + 8] != b"SLPYSLOT" {
        eprintln!("{}: no empty record in the file at {file_rec}", args[2]);
        exit(1);
    }
    let mut filled = sfx.clone();
    filled[file_rec..file_rec + 8].copy_from_slice(b"SLPYCFG1");
    filled[file_rec + 100] = 0x5a;
    let app_rec = app.windows(8).position(|w| w == b"SLPYSLOT").unwrap_or(usize::MAX);
    match run_with(&filled, None) {
        Some(out) if app_rec != usize::MAX && &out[app_rec..app_rec + 8] == b"SLPYCFG1" && out[app_rec + 100] == 0x5a
            && out[..app_rec] == app[..app_rec] && out[app_rec + 512..] == app[app_rec + 512..] => {}
        _ => {
            eprintln!("{}: settings written into it don't reach the app", args[2]);
            exit(1);
        }
    }
    println!("{}: {} B, unpacks to {} ({} B) from {:#x}, unpacker at {:#x}..{:#x}; {refused}/64 damaged streams refused",
        args[2], n, args[1], app.len(), BASE, start, end);
}
