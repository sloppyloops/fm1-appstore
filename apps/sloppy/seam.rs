// SPDX-License-Identifier: MIT
//! The seam between the station's radio (apps/wifi/net.rs: whole 802.11 data frames, decrypted by the MAC on the way in
//! and encrypted by it on the way out) and an Ethernet stack (smoltcp, `medium-ethernet`): each data frame from the
//! access point becomes an Ethernet II frame, and each Ethernet II frame the stack sends becomes a data frame to the
//! access point, as wifi_ip.rs builds them. No hardware here, so it builds on a computer, for the host tests.
//!
//! In:  FC(2) DUR(2) A1=DA A2=BSSID A3=SA SEQ(2) [QoS(2)] [HT(4)] | AA AA 03 00 00 00 TYPE(2) | payload
//! Out: DA(6) SA(6) TYPE(2) | payload
//! and back, with ToDS: A1=BSSID A2=SA (ours) A3=DA.

/// An Ethernet II header.
pub const ETH_HDR: usize = 14;
/// The largest Ethernet frame passed either way: 1500 bytes of IP.
pub const ETH_MOST: usize = ETH_HDR + 1500;
/// An 802.11 data header (no QoS, as we send) and the LLC/SNAP header after it.
pub const DOT11_HDR: usize = 24;
pub const LLC: usize = 8;
const SNAP: [u8; 6] = [0xAA, 0xAA, 0x03, 0x00, 0x00, 0x00];
/// The bridge-tunnel encapsulation (802.1H), which some access points use for IPX and AppleTalk only.
const SNAP_BTEP: [u8; 6] = [0xAA, 0xAA, 0x03, 0x00, 0x00, 0xF8];
pub const EAPOL: u16 = 0x888E;

/// The station as the seam needs it: our address, the access point's, and whether the MAC encrypts what we send.
pub struct Station {
    pub mac: [u8; 6],
    pub bssid: [u8; 6],
    /// Data frames carry the Protected bit: the keys are in, and the MAC encrypts (CCMP).
    pub protect: bool,
    /// The 802.11 sequence number of the next frame.
    pub seq: u16,
}

/// Why a frame from the radio isn't passed on (counted by the caller, for the log).
#[derive(Clone, Copy, PartialEq)]
pub enum Drop {
    /// Not a data frame with data in it (management, control, null data).
    NotData,
    /// Not from the access point we joined (another network's, or one between stations).
    NotOurs,
    /// Not to our address, nor broadcast or multicast; or our own, echoed back by the access point.
    NotToUs,
    /// An A-MSDU, or no LLC/SNAP header: nothing we asked for.
    Encapsulation,
    /// EAPOL: net.rs answers those (a new group key), not the IP stack.
    Eapol,
    /// Too short for its headers, or bigger than the stack takes.
    Size,
}

fn same(a: &[u8], b: &[u8; 6]) -> bool {
    a == b
}

/// The data frame f from the radio as an Ethernet II frame in out: its length, or why not.
#[cfg_attr(target_arch = "pi32v2", optimize(speed))]
pub fn to_ethernet(st: &Station, f: &[u8], out: &mut [u8]) -> Result<usize, Drop> {
    if f.len() < DOT11_HDR {
        return Err(Drop::Size);
    }
    let (fc0, fc1) = (f[0], f[1]);
    // Type 2 (data), and not one of the subtypes without data (bit 6: null, QoS null, CF-Ack/Poll alone).
    if fc0 & 0x0C != 0x08 || fc0 & 0x40 != 0 {
        return Err(Drop::NotData);
    }
    // From the distribution system only: ToDS 0, FromDS 1.
    if fc1 & 0x03 != 0x02 || !same(&f[10..16], &st.bssid) {
        return Err(Drop::NotOurs);
    }
    let qos = fc0 & 0x80 != 0;
    let mut h = DOT11_HDR;
    if qos {
        h += 2;
        // +HTC: the Order bit in a QoS data frame.
        if fc1 & 0x80 != 0 {
            h += 4;
        }
    }
    if f.len() < h + LLC {
        return Err(Drop::Size);
    }
    // A-MSDU present (QoS control bit 7): we never asked for one.
    if qos && f[DOT11_HDR] & 0x80 != 0 {
        return Err(Drop::Encapsulation);
    }
    let (da, sa) = (&f[4..10], &f[16..22]);
    if same(sa, &st.mac) || (!same(da, &st.mac) && da[0] & 1 == 0) {
        return Err(Drop::NotToUs);
    }
    let llc = &f[h..];
    if llc[..6] != SNAP && llc[..6] != SNAP_BTEP {
        return Err(Drop::Encapsulation);
    }
    if u16::from_be_bytes([llc[6], llc[7]]) == EAPOL {
        return Err(Drop::Eapol);
    }
    let payload = &llc[LLC..];
    let n = ETH_HDR + payload.len();
    if n > ETH_MOST || n > out.len() {
        return Err(Drop::Size);
    }
    out[0..6].copy_from_slice(da);
    out[6..12].copy_from_slice(sa);
    out[12..14].copy_from_slice(&llc[6..8]);
    out[ETH_HDR..n].copy_from_slice(payload);
    Ok(n)
}

impl Station {
    /// The Ethernet II frame eth, which the stack sends, as a data frame to the access point in out: its length, or 0
    /// if it's too short, too long, or out is too small. Its source address is always ours.
    #[cfg_attr(target_arch = "pi32v2", optimize(speed))]
    pub fn to_dot11(&mut self, eth: &[u8], out: &mut [u8]) -> usize {
        if eth.len() < ETH_HDR || eth.len() > ETH_MOST {
            return 0;
        }
        let payload = &eth[ETH_HDR..];
        let n = DOT11_HDR + LLC + payload.len();
        if n > out.len() {
            return 0;
        }
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1) & 0x0FFF;
        // Data; ToDS; Protected once the keys are in. Duration 0: the MAC fills it.
        out[0] = 0x08;
        out[1] = 0x01 | if self.protect { 0x40 } else { 0 };
        out[2] = 0;
        out[3] = 0;
        out[4..10].copy_from_slice(&self.bssid);
        out[10..16].copy_from_slice(&self.mac);
        out[16..22].copy_from_slice(&eth[0..6]);
        out[22] = (seq << 4) as u8;
        out[23] = (seq >> 4) as u8;
        out[24..30].copy_from_slice(&SNAP);
        out[30..32].copy_from_slice(&eth[12..14]);
        out[DOT11_HDR + LLC..n].copy_from_slice(payload);
        n
    }
}
