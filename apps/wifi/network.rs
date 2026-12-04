// SPDX-License-Identifier: MPL-2.0
//! What the app knows of a network, from net.rs's scan and join, for the screens (screens.rs) to show: no hardware
//! here, so the screens and the frame parser (frames.rs) build on a computer too. Moved from net.h.

/// What a network asks of a station: WPA2-PSK (CCMP, without required PMF) and open networks can be joined here, and
/// nothing else, WPA3-only among them.
pub const WPA2: u8 = 0;
pub const OPEN: u8 = 1;
pub const OTHER: u8 = 2;

/// A network heard.
#[derive(Clone, Copy)]
pub struct Ap {
    /// Its name, ending in a zero.
    pub ssid: [u8; 33],
    pub bssid: [u8; 6],
    pub channel: u8,
    pub security: u8,
    /// dBm, the strongest heard.
    pub rssi: i8,
}

impl Ap {
    pub const fn new() -> Ap {
        Ap { ssid: [0; 33], bssid: [0; 6], channel: 0, security: 0, rssi: 0 }
    }

    pub fn ssid(&self) -> &[u8] {
        let n = self.ssid.iter().position(|&c| c == 0).unwrap_or(self.ssid.len());
        &self.ssid[..n]
    }
}

impl Default for Ap {
    fn default() -> Ap {
        Ap::new()
    }
}

/// The steps of a join, for its status.
pub const STEP_RADIO: u8 = 0;
pub const STEP_FINDING: u8 = 1;
pub const STEP_KEY: u8 = 2;
pub const STEP_JOINING: u8 = 3;
pub const STEP_ADDRESS: u8 = 4;
pub const STEPS: u8 = 5;

/// How a join went.
#[derive(Clone, Copy, Default)]
pub struct Joined {
    pub rssi: i8,
    pub channel: u8,
    /// Host order.
    pub ip: u32,
    pub gateway: u32,
    pub dns: u32,
    /// From the start to an address.
    pub ms: u32,
    /// The step it got to: where it stopped, if it failed.
    pub step: u8,
    /// Why it failed (WHY_*), 0 if it didn't: for an app's own words (m-apps' sloppy fork).
    pub why: u8,
    /// What the network said when it refused, if it did: (frames::REFUSED_*, the 802.11 status or reason code).
    pub refused: (u8, u16),
}

/// Why a join failed (Joined::why). Added by m-apps' sloppy fork: the picker says each in its own words.
/// Not heard on any 2.4 GHz channel (out of reach, off, or 5 GHz only).
pub const WHY_NOT_HEARD: u8 = 1;
/// Heard, but not open or WPA2-PSK (WPA3 only, enterprise, WEP, PMF required).
pub const WHY_SECURITY: u8 = 2;
/// WPA2, and no password given.
pub const WHY_PASSWORD_NEEDED: u8 = 3;
/// No answer to authentication.
pub const WHY_NO_ANSWER: u8 = 4;
/// Authentication or association refused (Joined::refused says how, if it did).
pub const WHY_TURNED_AWAY: u8 = 5;
/// Associated, the handshake's first message answered, its third never came: the password, or a weak signal.
pub const WHY_NO_M3: u8 = 6;
/// Associated, and the handshake never started.
pub const WHY_NO_HANDSHAKE: u8 = 7;
/// Joined, and DHCP gave no address.
pub const WHY_NO_ADDRESS: u8 = 8;
