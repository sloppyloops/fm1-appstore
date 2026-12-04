// SPDX-License-Identifier: MIT
//! The device catalog (docs/CATALOG.md): a signed index of the firmwares on offer, and a signed manifest for each,
//! naming the flash it writes and the SHA-256 of every 4 KiB sector of it. Read in place, no allocation, everything
//! untrusted until the signature checks. No hardware here: it builds on a computer, for the host tests.
use crate::sha256::sha256;

pub const SIGNED_MAGIC: &[u8; 8] = b"SLPYSIG1";
pub const INDEX_MAGIC: &[u8; 8] = b"SLPYIDX1";
pub const MANIFEST_MAGIC: &[u8; 8] = b"SLPYFWM1";
/// The envelope before the body: magic, body length, key id, signature.
pub const SIGNED_HEAD: usize = 80;
pub const DEVICE_FM1: u16 = 1;
pub const SECTOR: usize = 4096;
const INDEX_HEAD: usize = 32;
pub const INDEX_ENTRY: usize = 320;
/// The tags an entry's bits stand for, bit 0 first (the generator's TAGS, the same order).
pub const TAGS: [&[u8]; 12] = [
    b"Synth", b"Drums", b"Groovebox", b"Generative", b"Chords", b"Chiptune", b"Sequencer", b"Ambient", b"Experimental",
    b"Retro", b"Sampler", b"Game",
];
/// Media flags: a thumbnail `<id>.qoi`, an audio preview `<id>.mp3`, beside the index.
pub const MEDIA_THUMB: u16 = 1;
pub const MEDIA_PREVIEW: u16 = 2;
const MANIFEST_HEAD: usize = 236;
const EXTENT: usize = 16;
pub const EXTENTS_MOST: usize = 4;
/// Runs of flash a firmware writes at runtime (its footprint), at most.
pub const FOOTPRINT_MOST: usize = 16;
/// Where a firmware's own data may be when its footprint isn't known: VM, up to BTIF.
pub const VM_LO: u32 = 0x9_3000;
pub const VM_HI: u32 = 0xE_9000;
/// Firmwares a manifest can name as needing a clean start over, at most.
pub const CLEAN_OVER_MOST: usize = 8;
/// Flash chips a manifest can refuse, at most.
pub const REFUSED_MOST: usize = 4;
/// Index entry flags: bit 0, it refuses the UC25HQ80 (JEDEC 0xB36014), so the list can say so before the manifest.
pub const FLAG_NOT_UC25HQ80: u32 = 1;
pub const JEDEC_P25Q80: u32 = 0x85_6014;
pub const JEDEC_UC25HQ80: u32 = 0xB3_6014;
/// The flash a manifest may name: the app area and the data area, never the boot area (below 0x4000) nor the key
/// area (0xFF000 up).
pub const FLASH_LO: u32 = 0x4000;
pub const FLASH_HI: u32 = 0xFF000;

#[derive(Clone, Copy, PartialEq)]
pub enum Error {
    /// Not a signed file, or cut short.
    Format,
    /// Signed by a key we don't know.
    Key,
    /// The signature doesn't check.
    Signature,
    /// Signed, but not what was expected inside (another device, a bad field).
    Body,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// A zero-padded text field, to its first zero.
pub fn text(field: &[u8]) -> &[u8] {
    let n = field.iter().position(|&c| c == 0).unwrap_or(field.len());
    &field[..n]
}

/// The key id: the first 4 bytes of the public key's SHA-256.
pub fn key_id(public: &[u8; 32]) -> [u8; 4] {
    let h = sha256(public);
    [h[0], h[1], h[2], h[3]]
}

/// The body of a signed file, if one of `keys` signed it: the one its key id names. verify is Ed25519's (sig.rs),
/// passed in so the parser builds without it.
#[inline(never)]
pub fn open<'a>(file: &'a [u8], keys: &[[u8; 32]], verify: fn(&[u8; 32], &[u8], &[u8; 64]) -> bool) -> Result<&'a [u8], Error> {
    if file.len() < SIGNED_HEAD || &file[..8] != SIGNED_MAGIC {
        return Err(Error::Format);
    }
    let n = u32le(file, 8) as usize;
    if n != file.len() - SIGNED_HEAD {
        return Err(Error::Format);
    }
    let public = keys.iter().find(|k| file[12..16] == key_id(k)).ok_or(Error::Key)?;
    let mut sig = [0u8; 64];
    sig.copy_from_slice(&file[16..80]);
    let body = &file[SIGNED_HEAD..];
    if !verify(public, body, &sig) {
        return Err(Error::Signature);
    }
    Ok(body)
}

/// The body of a signed file already trusted (its signature checked before, or its SHA-256 matching a checked
/// file's): the envelope's form only, no signature check.
pub fn body(file: &[u8]) -> Result<&[u8], Error> {
    if file.len() < SIGNED_HEAD || &file[..8] != SIGNED_MAGIC || u32le(file, 8) as usize != file.len() - SIGNED_HEAD {
        return Err(Error::Format);
    }
    Ok(&file[SIGNED_HEAD..])
}

/// Rev 6: the catalog's head (`catalog.sig`), one signature for all its pages: `SLPYCAT1`, u16 device, u16 pages,
/// u32 serial, u32 created, 4 zero bytes, then the SHA-256 of each `index-pN.sig` file as served. A page whose
/// SHA-256 is the head's needs no signature check of its own (one Ed25519 check for the catalog, not one a page).
pub const HEAD_MAGIC: &[u8; 8] = b"SLPYCAT1";
pub const PAGES_MOST: usize = 16;

pub struct Head<'a> {
    pub pages: u16,
    pub serial: u32,
    hashes: &'a [u8],
}

impl<'a> Head<'a> {
    pub fn parse(body: &'a [u8]) -> Result<Head<'a>, Error> {
        if body.len() < 24 || &body[..8] != HEAD_MAGIC || u16le(body, 8) != DEVICE_FM1 {
            return Err(Error::Body);
        }
        let pages = u16le(body, 10);
        if pages == 0 || usize::from(pages) > PAGES_MOST || body.len() != 24 + 32 * usize::from(pages) {
            return Err(Error::Body);
        }
        Ok(Head { pages, serial: u32le(body, 12), hashes: &body[24..] })
    }

    /// The SHA-256 page p's file must have.
    pub fn page_sha256(&self, p: u16) -> &'a [u8] {
        &self.hashes[32 * usize::from(p)..32 * usize::from(p) + 32]
    }
}

/// One firmware in the index.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    pub id: &'a [u8],
    pub name: &'a [u8],
    pub line: &'a [u8],
    pub version: &'a [u8],
    pub image_bytes: u32,
    pub manifest_bytes: u32,
    pub manifest_sha256: &'a [u8],
    /// The app extent (from 0x4000) as installed: its length and SHA-256, to tell what's on the unit.
    pub app_bytes: u32,
    pub app_sha256: &'a [u8],
    pub flags: u32,
    pub author: &'a [u8],
    /// Bit n: TAGS[n].
    pub tags: u32,
    /// 1 = the most played or starred; 0 = unranked.
    pub rank: u16,
    pub media: u16,
    /// When it was released, unix seconds (the New page).
    pub added: u32,
    pub thumb_bytes: u32,
    pub thumb_sha256: &'a [u8],
    pub preview_bytes: u32,
    /// Rev 5: the registry's category (dir.rs CATEGORIES, 1 first; 0 none), the licence (LICENCES), and the first
    /// 8 bytes of the preview's SHA-256.
    pub category: u8,
    pub licence: u8,
    pub preview_sha8: &'a [u8],
}

/// Rev 5's licence codes (index entry byte 309; catalog-build/build_full.py LICENCES).
pub const LICENCES: [&[u8]; 9] = [b"", b"GPL-3.0", b"MPL-2.0", b"MIT", b"Apache-2.0", b"BSD-3-Clause", b"GPL-2.0", b"LGPL-3.0", b"CC0-1.0"];

/// The index, its body checked.
pub struct Index<'a> {
    pub serial: u32,
    pub count: usize,
    /// Rev 5: this page, of how many (header bytes 24..28); 0 of 0 for a whole index.
    pub page: u16,
    pub pages: u16,
    body: &'a [u8],
}

pub fn id_ok(id: &[u8]) -> bool {
    !id.is_empty() && id.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
}

impl<'a> Index<'a> {
#[inline(never)]
    pub fn parse(body: &'a [u8]) -> Result<Index<'a>, Error> {
        if body.len() < INDEX_HEAD || &body[..8] != INDEX_MAGIC || u16le(body, 8) != DEVICE_FM1 {
            return Err(Error::Body);
        }
        let count = usize::from(u16le(body, 10));
        if body.len() != INDEX_HEAD + count * INDEX_ENTRY {
            return Err(Error::Body);
        }
        let ix = Index { serial: u32le(body, 12), count, page: u16le(body, 24), pages: u16le(body, 26), body };
        for i in 0..count {
            if !id_ok(ix.entry(i).id) {
                return Err(Error::Body);
            }
        }
        Ok(ix)
    }

    pub fn entry(&self, i: usize) -> Entry<'a> {
        entry_of(&self.body[INDEX_HEAD + i * INDEX_ENTRY..INDEX_HEAD + (i + 1) * INDEX_ENTRY])
    }
}

/// An index entry's INDEX_ENTRY bytes, read (a page streamed in, an entry at a time).
#[inline(never)]
pub fn entry_of(e: &[u8]) -> Entry<'_> {
        Entry {
            id: text(&e[0..32]),
            name: text(&e[32..64]),
            line: text(&e[64..128]),
            version: text(&e[128..144]),
            image_bytes: u32le(e, 144),
            manifest_bytes: u32le(e, 148),
            manifest_sha256: &e[152..184],
            app_bytes: u32le(e, 184),
            app_sha256: &e[188..220],
            flags: u32le(e, 220),
            author: text(&e[224..256]),
            tags: u32le(e, 256),
            rank: u16le(e, 260),
            media: u16le(e, 262),
            added: u32le(e, 264),
            thumb_bytes: u32le(e, 268),
            thumb_sha256: &e[272..304],
            preview_bytes: u32le(e, 304),
            category: e[308],
            licence: e[309],
            preview_sha8: &e[312..320],
        }
}

/// A run of flash the install writes, from the image file.
#[derive(Clone, Copy, PartialEq)]
pub struct Extent {
    pub flash: u32,
    pub bytes: u32,
    /// Its first sector in the image file.
    pub first_sector: u32,
    /// Bit 0: a resource region (the firmware's data), not the app.
    pub flags: u32,
}

/// A firmware's manifest, its body checked.
pub struct Manifest<'a> {
    pub id: &'a [u8],
    pub name: &'a [u8],
    pub line: &'a [u8],
    pub version: &'a [u8],
    /// The key the app area is scrambled with, as written: the unit's own must be this.
    pub chip_key: u16,
    pub image_sha256: &'a [u8],
    pub image_bytes: u32,
    pub sectors: u32,
    pub source_sha256: &'a [u8],
    /// The image's URL, relative to the manifest's or absolute.
    pub url: &'a [u8],
    pub extents: [Extent; EXTENTS_MOST],
    pub extent_count: usize,
    /// Flash chips (JEDEC IDs) it's known not to work on: it runs without saving, and can't update itself, there.
    pub refused: [u32; REFUSED_MOST],
    pub refused_count: usize,
    /// Where it writes at runtime, above its app (from the emulator's survey), as (address, bytes) in whole sectors;
    /// if not known, all of VM is assumed.
    pub footprint: [(u32, u32); FOOTPRINT_MOST],
    pub footprint_count: usize,
    pub footprint_known: bool,
    /// Installed over these (the first 4 bytes of the SHA-256 of their id; all zero: any other firmware, a firmware
    /// the catalog doesn't know too), it crashes on the old one's saved data: a clean start is compulsory.
    pub clean_over: [[u8; 4]; CLEAN_OVER_MOST],
    pub clean_over_count: usize,
    hashes: &'a [u8],
}

impl<'a> Manifest<'a> {
#[inline(never)]
    pub fn parse(body: &'a [u8]) -> Result<Manifest<'a>, Error> {
        if body.len() < MANIFEST_HEAD || &body[..8] != MANIFEST_MAGIC || u16le(body, 8) != DEVICE_FM1 {
            return Err(Error::Body);
        }
        let extent_count = usize::from(u16le(body, 12));
        if extent_count == 0 || extent_count > EXTENTS_MOST || u16le(body, 14) != 12 {
            return Err(Error::Body);
        }
        let image_bytes = u32le(body, 192);
        let sectors = u32le(body, 196);
        let url_n = usize::from(u16le(body, 232));
        let refused_count = usize::from(u16le(body, 234));
        if refused_count > REFUSED_MOST {
            return Err(Error::Body);
        }
        if image_bytes as usize != sectors as usize * SECTOR || url_n == 0 {
            return Err(Error::Body);
        }
        let ext_at = MANIFEST_HEAD;
        let chips_at = ext_at + extent_count * EXTENT;
        let fp_at = chips_at + refused_count * 4;
        if body.len() < fp_at + 4 {
            return Err(Error::Body);
        }
        let footprint_count = usize::from(u16le(body, fp_at));
        let fp_flags = u16le(body, fp_at + 2);
        let footprint_known = fp_flags & 1 != 0;
        if footprint_count > FOOTPRINT_MOST {
            return Err(Error::Body);
        }
        // Footprint flags bit 1: a clean-over list follows it (u16 count, u16 0, 4 bytes each).
        let mut url_at = fp_at + 4 + footprint_count * 8;
        let mut clean_over = [[0u8; 4]; CLEAN_OVER_MOST];
        let mut clean_over_count = 0;
        if fp_flags & 2 != 0 {
            if body.len() < url_at + 4 {
                return Err(Error::Body);
            }
            clean_over_count = usize::from(u16le(body, url_at));
            if clean_over_count > CLEAN_OVER_MOST || body.len() < url_at + 4 + 4 * clean_over_count {
                return Err(Error::Body);
            }
            for (i, c) in clean_over.iter_mut().take(clean_over_count).enumerate() {
                c.copy_from_slice(&body[url_at + 4 + 4 * i..url_at + 8 + 4 * i]);
            }
            url_at += 4 + 4 * clean_over_count;
        }
        let hash_at = (url_at + url_n + 3) & !3;
        if body.len() != hash_at + sectors as usize * 32 {
            return Err(Error::Body);
        }
        let mut extents = [Extent { flash: 0, bytes: 0, first_sector: 0, flags: 0 }; EXTENTS_MOST];
        // Each extent whole sectors, in the flash allowed, one after another in the file, together all of it, and not
        // over another.
        let mut next = 0u32;
        for (i, x) in extents.iter_mut().take(extent_count).enumerate() {
            let at = ext_at + i * EXTENT;
            *x = Extent { flash: u32le(body, at), bytes: u32le(body, at + 4), first_sector: u32le(body, at + 8), flags: u32le(body, at + 12) };
            let end = x.flash.checked_add(x.bytes).ok_or(Error::Body)?;
            if x.bytes == 0 || x.flash % SECTOR as u32 != 0 || x.bytes % SECTOR as u32 != 0 || x.flash < FLASH_LO
                || end > FLASH_HI || x.first_sector != next
            {
                return Err(Error::Body);
            }
            next += x.bytes / SECTOR as u32;
        }
        if next != sectors {
            return Err(Error::Body);
        }
        for i in 0..extent_count {
            for j in 0..i {
                let (a, b) = (extents[i], extents[j]);
                if a.flash < b.flash + b.bytes && b.flash < a.flash + a.bytes {
                    return Err(Error::Body);
                }
            }
        }
        let id = text(&body[16..48]);
        if !id_ok(id) {
            return Err(Error::Body);
        }
        let mut footprint = [(0u32, 0u32); FOOTPRINT_MOST];
        for (i, f) in footprint.iter_mut().take(footprint_count).enumerate() {
            *f = (u32le(body, fp_at + 4 + 8 * i), u32le(body, fp_at + 8 + 8 * i));
            if f.0 % SECTOR as u32 != 0 || f.1 % SECTOR as u32 != 0 || f.0.checked_add(f.1).is_none_or(|e| e > 0x10_0000) {
                return Err(Error::Body);
            }
        }
        let mut refused = [0u32; REFUSED_MOST];
        for (i, r) in refused.iter_mut().take(refused_count).enumerate() {
            *r = u32le(body, chips_at + 4 * i);
        }
        Ok(Manifest {
            id,
            name: text(&body[48..80]),
            line: text(&body[80..144]),
            version: text(&body[144..160]),
            chip_key: u16le(body, 10),
            image_sha256: &body[160..192],
            image_bytes,
            sectors,
            source_sha256: &body[200..232],
            url: &body[url_at..url_at + url_n],
            extents,
            extent_count,
            refused,
            refused_count,
            footprint,
            footprint_count,
            footprint_known,
            clean_over,
            clean_over_count,
            hashes: &body[hash_at..],
        })
    }

    /// Everything it writes, at install and at runtime: its extents (its app area too), and its footprint (or all of VM
    /// if that isn't known). Into out: how many.
    pub fn writes(&self, out: &mut [(u32, u32); FOOTPRINT_MOST + EXTENTS_MOST + 1]) -> usize {
        let mut n = 0;
        for x in &self.extents[..self.extent_count] {
            out[n] = (x.flash, x.bytes);
            n += 1;
        }
        if self.footprint_known {
            for &f in &self.footprint[..self.footprint_count] {
                out[n] = f;
                n += 1;
            }
        } else {
            out[n] = (VM_LO, VM_HI - VM_LO);
            n += 1;
        }
        n
    }

    /// Whether it refuses a unit with this flash chip.
    pub fn refuses(&self, jedec: u32) -> bool {
        self.refused[..self.refused_count].contains(&jedec)
    }

    /// The SHA-256 the image file's sector i must have.
    pub fn sector_sha256(&self, i: u32) -> &'a [u8] {
        let at = i as usize * 32;
        &self.hashes[at..at + 32]
    }

    /// The image file's sector i: its flash address.
    pub fn sector_flash(&self, i: u32) -> Option<u32> {
        self.extents[..self.extent_count].iter().find_map(|x| {
            let n = x.bytes / SECTOR as u32;
            (i >= x.first_sector && i < x.first_sector + n).then(|| x.flash + (i - x.first_sector) * SECTOR as u32)
        })
    }
}

/// A firmware's credits (rev 5 `<id>.inf`, signed as the rest; catalog-build/build_full.py info_body): bound to its
/// manifest by hash; the preview's size and hash; then length-prefixed texts.
pub struct Info<'a> {
    pub id: &'a [u8],
    pub manifest_sha256: &'a [u8],
    pub preview_bytes: u32,
    pub preview_sha256: &'a [u8],
    pub stars: u32,
    pub published: u32,
    pub author: &'a [u8],
    pub licence: &'a [u8],
    pub source_url: &'a [u8],
    pub release_url: &'a [u8],
    pub preview_url: &'a [u8],
    pub description: &'a [u8],
}

pub const INFO_MAGIC: &[u8; 8] = b"SLPYINF1";

impl<'a> Info<'a> {
#[inline(never)]
    pub fn parse(body: &'a [u8]) -> Result<Info<'a>, Error> {
        if body.len() < 128 || &body[..8] != INFO_MAGIC || u16le(body, 8) != DEVICE_FM1 {
            return Err(Error::Body);
        }
        let mut o = 128;
        let mut texts: [&[u8]; 6] = [b""; 6];
        for t in texts.iter_mut() {
            let n = usize::from(*body.get(o).ok_or(Error::Body)?);
            *t = body.get(o + 1..o + 1 + n).ok_or(Error::Body)?;
            o += 1 + n;
        }
        if body.len() != (o + 3) & !3 {
            return Err(Error::Body);
        }
        let [author, licence, source_url, release_url, preview_url, description] = texts;
        Ok(Info {
            id: text(&body[12..44]),
            manifest_sha256: &body[44..76],
            preview_bytes: u32le(body, 76),
            preview_sha256: &body[80..112],
            stars: u32le(body, 116),
            published: u32le(body, 120),
            author,
            licence,
            source_url,
            release_url,
            preview_url,
            description,
        })
    }
}
