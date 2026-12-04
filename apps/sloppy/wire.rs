// SPDX-License-Identifier: MIT
//! WiFi setup over USB MIDI with the web installer (Improv-Serial style): the page asks the picker what it hears,
//! sends the network chosen from that list and its password, and hears back how the join went, step by step, in the
//! same result codes the picker's screens use (why.rs), then whether it was kept. The protocol is in
//! docs/WEB-INSTALLER.md section 7; this is its byte layer, no hardware, so
//! tests/sloppy_host.rs and tools/sloppy_wifi_usb.py check it against each other.
//!
//! The frame is m-bootloader's MIDI mode's (SPEC §11.6, midi_update/protocol.rs; the page's wire.ts `frame()`):
//! F0, 8-to-7 packed (`00 59`, the command, a 24-bit body length, the body, the complement of the body's byte sum),
//! F7. Our commands are 0x40 to 0x45, which MIDI mode refuses (command 0, body 01): a page tells the picker from MIDI
//! mode by asking HELLO. The bodies don't depend on USB: a SoftAP's HTTP setup could carry the same ones.

/// Page -> picker: what the picker is and does now (answered with a status, `status()`).
pub const HELLO: u8 = 0x40;
/// Page -> picker: the networks heard (answered when the scan is done, ~2 s: `scan_answer()`).
pub const SCAN: u8 = 0x41;
/// Page -> picker: join this network (`parse_join()`); answered at once with ACCEPTED, BUSY or BAD, then STEP
/// events and a RESULT, then SAVED if it was to be kept and worked.
pub const JOIN: u8 = 0x42;
/// Picker -> page: how a join ended, after the catalog's first page (`result()`).
pub const RESULT: u8 = 0x43;
/// Picker -> page: whether the network was kept on the FM-1 (SAVED_*).
pub const SAVED: u8 = 0x44;
/// Picker -> page: a join's step as it starts (network.rs STEP_*, STEP_CATALOG).
pub const STEP: u8 = 0x45;
/// MIDI mode's refusal: command 0, body 01 (anything unknown).
pub const REFUSED: u8 = 0;

/// The first byte of an answer to SCAN and JOIN.
pub const ACCEPTED: u8 = 0;
/// Not now: the picker isn't on a WiFi screen (it's joining, fetching the catalog, in the store or installing).
pub const BUSY: u8 = 1;
/// The request didn't make sense (lengths, a password of 1 to 7 bytes).
pub const BAD: u8 = 2;

/// The step after the join: the catalog's first page (network.rs's steps are 0 to 4, 5 joined).
pub const STEP_CATALOG: u8 = 6;

/// STEP's byte while the picker waits before trying again (three failed joins in a row to one network), the
/// seconds it waits in the next byte.
pub const STEP_BACKOFF: u8 = 7;

/// What the picker is doing (status byte 9).
pub const STATE_STARTING: u8 = 0;
/// On a WiFi screen (the list, a password, a problem): SCAN and JOIN are taken.
pub const STATE_CHOOSING: u8 = 1;
pub const STATE_JOINING: u8 = 2;
pub const STATE_CATALOG: u8 = 3;
pub const STATE_STORE: u8 = 4;

/// SAVED's byte: kept in the keep sector beside the picker's stored copy (a later start uses it).
pub const SAVED_KEPT: u8 = 0;
/// Kept in the picker's own copy, stored on the FM-1 just now (self-install).
pub const SAVED_WITH_PICKER: u8 = 1;
/// Not kept: no copy of the picker is stored on this FM-1 (it was used for this run only).
pub const SAVED_NO_COPY: u8 = 2;
/// The FM-1's memory didn't take it.
pub const SAVED_FAILED: u8 = 3;
/// A dry-run build: nothing is written.
pub const SAVED_DRY: u8 = 4;

/// The longest body taken in (JOIN's: 1 + 1 + 32 + 1 + 63).
pub const BODY_IN_MOST: usize = 98;
/// The longest raw message taken in: F0, the packed header, body and sum, F7.
pub const RAW_IN_MOST: usize = 2 + (7 + BODY_IN_MOST) * 8 / 7 + 1;
/// The networks a scan answer carries at most.
pub const SCAN_MOST: usize = 16;
/// The longest body sent (a scan answer: status, count, then each network's 5 bytes and its name).
pub const BODY_OUT_MOST: usize = 2 + SCAN_MOST * (5 + 32);
/// The longest raw message sent.
pub const RAW_OUT_MOST: usize = 2 + (7 + BODY_OUT_MOST) * 8 / 7 + 1;

/// cmd and its body as a whole F0..F7 message into out: its length (0 if out is too small).
pub fn frame(cmd: u8, body: &[u8], out: &mut [u8]) -> usize {
    let size = body.len();
    let head = [0, 0x59, cmd, size as u8, (size >> 8) as u8, (size >> 16) as u8];
    let sum = !body.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    let total = size + 7;
    if out.len() < 2 + total * 8 / 7 + 1 {
        return 0;
    }
    out[0] = 0xF0;
    let (mut n, mut at, mut bits, mut acc) = (1, 0, 0u32, 0u32);
    while at < total || bits != 0 {
        if bits < 7 && at < total {
            let b = if at < 6 { head[at] } else if at < 6 + size { body[at - 6] } else { sum };
            at += 1;
            acc |= u32::from(b) << bits;
            bits += 8;
        }
        out[n] = acc as u8 & 0x7F;
        n += 1;
        acc >>= 7;
        bits = bits.saturating_sub(7);
    }
    out[n] = 0xF7;
    n + 1
}

/// A whole F0..F7 message (or the bytes between them) read: its command and the body's length in body, or None if
/// it isn't one of these frames, its sum is wrong, or its body doesn't fit.
pub fn parse(raw: &[u8], body: &mut [u8]) -> Option<(u8, usize)> {
    let raw = match raw {
        [0xF0, inner @ .., 0xF7] => inner,
        _ => raw,
    };
    let mut head = [0u8; 6];
    let (mut out, mut bits, mut acc, mut sum, mut size) = (0usize, 0u32, 0u32, 0u8, usize::MAX);
    let mut end_sum = None;
    for &b in raw {
        if b & 0x80 != 0 {
            return None;
        }
        acc |= u32::from(b) << bits;
        bits += 7;
        if bits < 8 {
            continue;
        }
        let byte = acc as u8;
        acc >>= 8;
        bits -= 8;
        if out < 6 {
            head[out] = byte;
            if out == 5 {
                size = usize::from(head[3]) | usize::from(head[4]) << 8 | usize::from(head[5]) << 16;
            }
        } else if out - 6 < size {
            *body.get_mut(out - 6)? = byte;
            sum = sum.wrapping_add(byte);
        } else if out - 6 == size {
            end_sum = Some(byte);
        }
        out += 1;
    }
    // Only padding bits may be left over; the header names this protocol; the sum is the body's.
    (head[0] == 0 && head[1] == 0x59 && out == size.wrapping_add(7) && end_sum == Some(!sum)).then_some((head[2], size))
}

/// A JOIN's body: [flags (bit 0: keep it if it works), name length, name, password length, password].
pub struct Join<'a> {
    pub ssid: &'a [u8],
    pub password: &'a [u8],
    pub keep: bool,
}

/// JOIN's body read, or None if it's not a valid one (a name of 1 to 32 bytes; a password empty (open) or 8 to 63).
pub fn parse_join(b: &[u8]) -> Option<Join<'_>> {
    let (&flags, rest) = b.split_first()?;
    let (&n, rest) = rest.split_first()?;
    let n = usize::from(n);
    if !(1..=32).contains(&n) || rest.len() < n + 1 {
        return None;
    }
    let (ssid, rest) = rest.split_at(n);
    let (&p, password) = rest.split_first()?;
    if password.len() != usize::from(p) || !(p == 0 || (8..=63).contains(&p)) || flags & !1 != 0 {
        return None;
    }
    Some(Join { ssid, password, keep: flags & 1 != 0 })
}

/// What HELLO's answer says.
pub struct Status<'a> {
    pub version: u32,
    pub state: u8,
    /// The last RESULT's code (why.rs), 0xFF before the first.
    pub last: u8,
    pub dry: bool,
    /// A copy of the picker is stored on this FM-1 (a network kept goes beside it).
    pub kept_copy: bool,
    pub rssi: i8,
    pub channel: u8,
    /// The address (host order), 0 if none.
    pub ip: u32,
    /// The network in use or being joined (never its password).
    pub ssid: &'a [u8],
}

/// HELLO's answer body into out: its length. "SLPY", protocol 1, the picker's version (u32), state, last code, flags
/// (bit 0 dry run, bit 1 a copy stored, bit 2 SCAN and JOIN taken now), RSSI, channel, the address (4 bytes, a.b.c.d),
/// the network's name (length, bytes).
pub fn status(s: &Status, out: &mut [u8]) -> usize {
    let n = s.ssid.len().min(32);
    out[..4].copy_from_slice(b"SLPY");
    out[4] = 1;
    out[5..9].copy_from_slice(&s.version.to_le_bytes());
    out[9] = s.state;
    out[10] = s.last;
    out[11] = u8::from(s.dry) | u8::from(s.kept_copy) << 1 | u8::from(s.state == STATE_CHOOSING) << 2;
    out[12] = s.rssi as u8;
    out[13] = s.channel;
    out[14..18].copy_from_slice(&s.ip.to_be_bytes());
    out[18] = n as u8;
    out[19..19 + n].copy_from_slice(&s.ssid[..n]);
    19 + n
}

/// A network heard, as a scan answer carries it: [RSSI (i8, dBm), bars 1-4, security (0 WPA2, 1 open, 2 can't be
/// joined: WPA3, enterprise, WEP), channel 1-13, name length, name].
pub fn scan_entry(out: &mut [u8], at: usize, ssid: &[u8], security: u8, rssi: i8, bars: u8, channel: u8) -> usize {
    let n = ssid.len().min(32);
    if at + 5 + n > out.len() {
        return at;
    }
    out[at..at + 5].copy_from_slice(&[rssi as u8, bars, security, channel, n as u8]);
    out[at + 5..at + 5 + n].copy_from_slice(&ssid[..n]);
    at + 5 + n
}

/// RESULT's body: [code (why.rs; 0 joined and the catalog came), the step it got to, RSSI, channel, what the
/// network said (frames::REFUSED_*, its 802.11 code u16), the address (4 bytes)].
pub fn result(out: &mut [u8], code: u8, step: u8, rssi: i8, channel: u8, refused: (u8, u16), ip: u32) -> usize {
    out[..6].copy_from_slice(&[code, step, rssi as u8, channel, refused.0, refused.1 as u8]);
    out[6] = (refused.1 >> 8) as u8;
    out[7..11].copy_from_slice(&ip.to_be_bytes());
    11
}
