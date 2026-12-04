// SPDX-License-Identifier: MIT
//! The self-extracting picker's stub: what the loader starts at 0x01C30000. The picker is about 118 KB; packed it fits
//! a flash slot. After m-bootloader's own self-extracting installer (rust/src/sfx.rs), but the app unpacks over where
//! the stub was loaded, so first the unpacker and the stream move up, past where the app will end (`.hi`, linked
//! there: sfx.ld.S), and run from there:
//! - `sloppy_sfx_lo` (at 0x01C30000, the entry's jump): copies `.hi` up, word by word with no call (nothing up there
//!   yet), and jumps to it;
//! - `sloppy_sfx_hi` unpacks the app to 0x01C30000 (unpack.rs: m-bootloader's unpacker), checks it, and calls its first
//!   byte with the argument the loader gave, as the loader would have. The settings record (config.rs) is kept
//!   uncompressed in this file, for tools/sloppy_cfg.py to fill, and copied over the app's after unpacking. The picker never returns (it always resets);
//!   should it, or should the stream not check, this resets too: what the stub was is gone.
#![no_std]
#![cfg_attr(target_arch = "pi32v2", feature(asm_experimental_arch))]

mod unpack;
mod upkr32;

use core::cell::Cell;
use mboot::Global;
use upkr32::PROBS;

const APP: usize = 0x01c3_0000;

unsafe extern "C" {
    static __hi_lma: u32;
    static mut __hi_start: u32;
    static __hi_end: u32;
    static sfx_stream: u8;
    static sfx_stream_end: u8;
    static sfx_record: u8;
    static __app_room_end: u8;
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.lo")]
pub extern "C" fn sloppy_sfx_lo(argument: u32) -> ! {
    // Safety: the linker script's symbols: .hi's load address in this file, and where it runs, which lies past all of
    // this file and past the app's end (sfx.ld.S asserts it), so the copy never reads what it has written.
    unsafe {
        let from = &raw const __hi_lma;
        let to = &raw mut __hi_start;
        let n = ((&raw const __hi_end).addr() - to.addr()) / 4;
        let mut i = 0;
        while i < n {
            to.add(i).write_volatile(from.add(i).read_volatile());
            i += 1;
        }
        // Through a pointer read back, so it's an absolute jump, whatever the distance.
        let hi = (&raw const SLOPPY_SFX_HI).read_volatile();
        hi(argument)
    }
}

#[unsafe(no_mangle)]
static SLOPPY_SFX_HI: extern "C" fn(u32) -> ! = sloppy_sfx_hi;

#[unsafe(no_mangle)]
pub extern "C" fn sloppy_sfx_hi(argument: u32) -> ! {
    static PROBS_TABLE: Global<[u8; PROBS]> = Global::new([0; PROBS]);
    // Safety: the app's slot from 0x01C30000 to the room's end (below .hi, sfx.ld.S), and the stream in .hi, apart.
    unsafe {
        let room = core::slice::from_raw_parts_mut(APP as *mut u8, (&raw const __app_room_end).addr() - APP);
        let stream_at = &raw const sfx_stream;
        let stream = core::slice::from_raw_parts(stream_at, (&raw const sfx_stream_end).addr() - stream_at.addr());
        let out = Cell::from_mut(room).as_slice_of_cells();
        let input = core::slice::from_raw_parts(stream.as_ptr().cast::<Cell<u8>>(), stream.len());
        if let Some((_, record)) = unpack::unpack_all(out, input, PROBS_TABLE.get()) {
            // The settings sloppy_cfg.py wrote into this file (uncompressed, so it can), over the app's empty record.
            if let Some(at) = record {
                let mine = core::slice::from_raw_parts((&raw const sfx_record).cast::<Cell<u8>>(), unpack::RECORD);
                unpack::put_record(out, at, mine);
            }
            mboot::hw::sync_cpu();
            let app: extern "C" fn(u32) -> i32 = core::mem::transmute(APP);
            app(argument);
        }
    }
    mboot::platform::hal_reset()
}
