// SPDX-License-Identifier: MIT
//! SHA-256 blocks on the chip's SHA unit (JL_SHA at 0x11700), as JieLi's AC79 SDK drives it for SHA-256
//! (lib/net/mbedtls_2_26_0/todo/algorithm_alt.c, mbedtls_sha256_process, Apache-2.0; facts only): the state in
//! RESULT7..RESULT0, CON bit 3 clear for SHA-256, bit 1 a block from that state, bit 15 done, bit 14 to clear it; the
//! block by DMA from 32-byte aligned RAM. After apps/wifi/sha1hw.rs, which drives the same unit for SHA-1. Not trusted
//! until [`check`] has seen it agree with the software on a block; otherwise sha256.rs keeps to software.
use kit::hw::{Reg, bit, dma_address, sync_cpu};
use kit::{Global, log};

const SHA_CON: Reg = Reg::at::<0x11700>();
const SHA_ADR: Reg = Reg::at::<0x11704>();
const SHA_RESULT0: Reg = Reg::at::<0x11708>();
const WAIT: u32 = 200_000;

const fn result(n: u32) -> Reg {
    SHA_RESULT0.add(4 * n)
}

#[repr(C, align(32))]
struct Block([u8; 64]);

// Safety: a NOLOAD section for buffers alone, which the unit's DMA reaches.
#[unsafe(link_section = ".dma")]
static BLOCK: Global<Block> = Global::new(Block([0; 64]));

const UNTRIED: u8 = 0;
const WORKS: u8 = 1;
const FAILS: u8 = 2;
static STATE: Global<u8> = Global::new(UNTRIED);

#[cfg_attr(target_arch = "pi32v2", optimize(speed))]
fn run(h: &mut [u32; 8], p: &[u8; 64]) -> bool {
    // Safety: only run() uses the block, and not past the unit's finishing with it.
    let block = unsafe { BLOCK.get() };
    let words: *mut u32 = block.0.as_mut_ptr().cast();
    for (i, w) in p.as_chunks::<4>().0.iter().enumerate() {
        // Safety: word i of the aligned block.
        unsafe { words.add(i).write_volatile(u32::from_ne_bytes(*w)) };
    }
    for (i, &v) in h.iter().enumerate() {
        result(7 - i as u32).write(v);
    }
    SHA_ADR.write(dma_address(block.0.as_mut_ptr()));
    sync_cpu();
    SHA_CON.set(bit(14));
    SHA_CON.clear(bit(3));
    SHA_CON.set(bit(1));
    let mut n = WAIT;
    while SHA_CON.read() & bit(15) == 0 {
        n -= 1;
        if n == 0 {
            return false;
        }
    }
    SHA_CON.set(bit(14));
    for (i, v) in h.iter_mut().enumerate() {
        *v = result(7 - i as u32).read();
    }
    true
}

/// Tries the unit once against the software on a block of known bytes: from then on, block() uses it if they agreed.
pub fn check() {
    if STATE.read() != UNTRIED {
        return;
    }
    let mut p = [0u8; 64];
    for (i, b) in p.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(37) ^ 0x5a;
    }
    let mut sw = crate::sha256::H0;
    crate::sha256::compress_sw(&mut sw, &p);
    let mut hw = crate::sha256::H0;
    let ok = run(&mut hw, &p) && hw == sw;
    STATE.set(if ok { WORKS } else { FAILS });
    log!("SHA-256 unit: ", if ok { "works" } else { "differs: software" });
}

/// One block on the unit, if it's been checked and works: false to do it in software.
pub fn block(h: &mut [u32; 8], p: &[u8; 64]) -> bool {
    STATE.read() == WORKS && run(h, p)
}
