// SPDX-License-Identifier: MIT
//! A firmware's thumbnail: a QOI image (qoiformat.org, version 1.0, as apps/picker/qoi.rs reads it), decoded as it's
//! drawn, pixel by pixel, to a callback, so no decoded picture is kept: 120 x 120 would be 28 KB as RGB565, and RAM is
//! what the canvas leaves. Drawn whole, or at half size (every other pixel of every other row), and greyed for a
//! firmware this unit can't take. Everything in it is untrusted: it stays inside the bytes given. No hardware here: it
//! builds on a computer, for the host tests.

/// The largest thumbnail drawn, each way.
pub const MOST: u32 = 160;

fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (u16::from(r) >> 3) << 11 | (u16::from(g) >> 2) << 5 | u16::from(b) >> 3
}

/// Its size, if it's a QOI image of at most MOST each way.
pub fn size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 14 + 8 || &data[..4] != b"qoif" {
        return None;
    }
    let w = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let h = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
    if w == 0 || h == 0 || w > MOST || h > MOST {
        return None;
    }
    Some((w, h))
}

/// Draws data: put(x, y, colour) for each pixel kept (x, y from 0, in the drawn size), every `step`-th pixel of
/// every `step`-th row (1 whole, 2 half size), greyed if `grey`. False if it isn't a thumbnail or ends early (what was
/// drawn stays).
#[cfg_attr(target_arch = "pi32v2", optimize(speed))]
pub fn draw(data: &[u8], step: u32, grey: bool, mut put: impl FnMut(i32, i32, u16)) -> bool {
    let Some((w, h)) = size(data) else { return false };
    let step = step.max(1);
    let mut index = [[0u8; 4]; 64];
    let mut px = [0u8, 0, 0, 255];
    let (mut at, n, end) = (14usize, w * h, data.len() - 8);
    let mut i = 0u32;
    while i < n {
        if at >= end {
            return false;
        }
        let b = data[at];
        at += 1;
        let mut run = 1;
        match b {
            0xfe | 0xff => {
                let k = if b == 0xfe { 3 } else { 4 };
                if at + k > end {
                    return false;
                }
                px[..k].copy_from_slice(&data[at..at + k]);
                at += k;
            }
            _ => match b >> 6 {
                0 => px = index[usize::from(b & 63)],
                1 => {
                    px[0] = px[0].wrapping_add((b >> 4 & 3).wrapping_sub(2));
                    px[1] = px[1].wrapping_add((b >> 2 & 3).wrapping_sub(2));
                    px[2] = px[2].wrapping_add((b & 3).wrapping_sub(2));
                }
                2 => {
                    if at >= end {
                        return false;
                    }
                    let dg = (b & 63).wrapping_sub(32);
                    let d = data[at];
                    at += 1;
                    px[0] = px[0].wrapping_add(dg.wrapping_add(d >> 4).wrapping_sub(8));
                    px[1] = px[1].wrapping_add(dg);
                    px[2] = px[2].wrapping_add(dg.wrapping_add(d & 15).wrapping_sub(8));
                }
                _ => run = u32::from(b & 63) + 1,
            },
        }
        let hash = (usize::from(px[0]) * 3 + usize::from(px[1]) * 5 + usize::from(px[2]) * 7 + usize::from(px[3]) * 11) % 64;
        index[hash] = px;
        let colour = if grey {
            let l = ((u32::from(px[0]) * 77 + u32::from(px[1]) * 150 + u32::from(px[2]) * 29) >> 8) as u8;
            let l = 150 + l / 3;
            rgb565(l, l, l)
        } else {
            rgb565(px[0], px[1], px[2])
        };
        for _ in 0..run.min(n - i) {
            let (x, y) = (i % w, i / w);
            if x % step == 0 && y % step == 0 {
                put((x / step) as i32, (y / step) as i32, colour);
            }
            i += 1;
        }
    }
    true
}
