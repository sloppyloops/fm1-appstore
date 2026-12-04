// SPDX-License-Identifier: MIT
//! The picker's settings: which network to join, its password, and the catalog's URL. Nothing of these is built in.
//! They come in a 512-byte record that reaches RAM with the app, by one of two routes (docs/CONFIG.md):
//!
//! - **In the file:** the app is built with an empty record (`SLPYSLOT` then zeros). `tools/sloppy_cfg.py` writes the
//!   settings into a copy of the built `.app`, on the computer that runs it, and makes its trailer's CRC again; the
//!   loader puts it in RAM with the rest. The copy is the user's; the build and the repo stay without credentials.
//! - **At [`RAM_RECORD`]:** whatever can write RAM before starting the app (a loader, MIDI mode) leaves the record there.
//!   It's checked first, and wiped once read.
//!
//! The record: `SLPYCFG1`, the text's length (u16, little endian), 0 (u16), the text's CRC-32 (IEEE, u32 LE), then the
//! text: `key=value` lines as /WIFI.TXT has them (docs/WIFI-TXT.md), CR LF or LF, `#` comments: `ssid=`, `password=`,
//! `url=` (the catalog's index.sig) and, for a dry run without keys, `auto=` or `keys=` (a key script). No hardware here: it builds on a computer, for the host tests.

pub const SIZE: usize = 512;
const HEAD: usize = 16;
pub const TEXT_MOST: usize = SIZE - HEAD;
pub const MAGIC: &[u8; 8] = b"SLPYCFG1";
/// The record as built: empty, for sloppy_cfg.py to find.
pub const EMPTY: &[u8; 8] = b"SLPYSLOT";
/// The record's place in RAM: the top of the free rows below the stage-2 slots (SPEC §11.8), above the app's `.dma`
/// buffers, which start at 0x01C16800.
pub const RAM_RECORD: usize = 0x01C1_FE00;

/// The settings, pointing into the record.
#[derive(Clone, Copy)]
pub struct Config<'a> {
    pub ssid: &'a [u8],
    pub password: &'a [u8],
    /// The signed catalog index's URL; its manifests and images are found beside it.
    pub url: &'a [u8],
    /// Without keys, in a dry-run build only: the firmware id to check, or `all`. Empty: the list, on the keys.
    pub auto: &'a [u8],
    /// `keep`: leave the CPU's clock as it was started (main.rs raises it to 320 MHz otherwise).
    pub clock: &'a [u8],
    /// Dry-run builds only: keys from a script (keyscript.rs), for a unit with nobody at it.
    pub keys: &'a [u8],
    /// `1`: keep this picker on the FM-1 without asking (selfinstall.rs; the web installer's settings say so).
    pub install: &'a [u8],
    /// Test builds only (unattended tests on a unit, docs: fm1-bootloader docs/BOOT-V2.md, "Unattended tests"):
    /// `slot`: at once, without joining, reset into the kept copy as an update does (SLPYNEXT), these settings left
    /// for it in RAM; `end`: `download`: when done, ROM download mode instead of the firmware.
    pub then: &'a [u8],
    pub end: &'a [u8],
}

/// CRC-32 (IEEE 802.3, as zlib's), carried on from crc (0 to start). Bit by bit: small, and fast enough for settings
/// and for checking a download as it comes (about 40 us a KiB at 96 MHz).
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

/// Why there are no settings (for the screen).
#[derive(Clone, Copy, PartialEq)]
pub enum Problem {
    /// No record: the app as built, with nothing written in.
    None,
    /// A record, but its length or CRC is wrong.
    Damaged,
    /// No `ssid=`, or one of 33 bytes or more.
    Ssid,
    /// A password that isn't empty (open network) or 8 to 63 characters.
    Password,
    /// No `url=`, or one that isn't http://host[:port]/path.
    Url,
}

/// A record of just the network and the catalog (what a stored copy of the picker starts with: never a test's
/// keys or a one-time install=1): false if it doesn't fit.
pub fn keep_record(out: &mut [u8; SIZE], ssid: &[u8], password: &[u8], url: &[u8]) -> bool {
    out.fill(0);
    let mut n = HEAD;
    for (k, v) in [(&b"ssid="[..], ssid), (b"password=", password), (b"url=", url)] {
        if n + k.len() + v.len() + 1 > SIZE {
            return false;
        }
        out[n..n + k.len()].copy_from_slice(k);
        n += k.len();
        out[n..n + v.len()].copy_from_slice(v);
        n += v.len();
        out[n] = b'\n';
        n += 1;
    }
    let len = n - HEAD;
    let crc = crc32(0, &out[HEAD..n]);
    out[..8].copy_from_slice(MAGIC);
    out[8..10].copy_from_slice(&(len as u16).to_le_bytes());
    out[12..16].copy_from_slice(&crc.to_le_bytes());
    true
}

/// The settings in record, which is SIZE bytes or more.
pub fn parse(record: &[u8]) -> Result<Config<'_>, Problem> {
    if record.len() < SIZE || &record[..8] != MAGIC {
        return Err(Problem::None);
    }
    let n = usize::from(u16::from_le_bytes([record[8], record[9]]));
    let crc = u32::from_le_bytes([record[12], record[13], record[14], record[15]]);
    if n > TEXT_MOST || crc32(0, &record[HEAD..HEAD + n]) != crc {
        return Err(Problem::Damaged);
    }
    let mut c = Config { ssid: b"", password: b"", url: b"", auto: b"", clock: b"", keys: b"", install: b"", then: b"", end: b"" };
    for line in record[HEAD..HEAD + n].split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.first() == Some(&b'#') {
            continue;
        }
        let Some(eq) = line.iter().position(|&b| b == b'=') else { continue };
        let (k, v) = (&line[..eq], &line[eq + 1..]);
        match k {
            b"ssid" => c.ssid = v,
            b"password" => c.password = v,
            b"url" => c.url = v,
            b"auto" => c.auto = v,
            b"clock" => c.clock = v,
            b"keys" => c.keys = v,
            b"install" => c.install = v,
            b"then" => c.then = v,
            b"end" => c.end = v,
            _ => {}
        }
    }
    // No ssid= at all is fine: the network is then chosen on the unit (picker.rs setup_wifi).
    if c.ssid.len() > 32 {
        return Err(Problem::Ssid);
    }
    if !c.password.is_empty() && !(8..=63).contains(&c.password.len()) {
        return Err(Problem::Password);
    }
    if crate::http::parse_url(c.url).is_none() {
        return Err(Problem::Url);
    }
    Ok(c)
}

/// The record for text, as sloppy_cfg.py writes it (for the tests): None if the text is too long.
#[allow(dead_code)]
pub fn build(text: &[u8], out: &mut [u8; SIZE]) -> Option<()> {
    if text.len() > TEXT_MOST {
        return None;
    }
    out.fill(0);
    out[..8].copy_from_slice(MAGIC);
    out[8..10].copy_from_slice(&(text.len() as u16).to_le_bytes());
    out[12..16].copy_from_slice(&crc32(0, text).to_le_bytes());
    out[HEAD..HEAD + text.len()].copy_from_slice(text);
    Some(())
}
