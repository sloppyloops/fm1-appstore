// SPDX-License-Identifier: MIT
//! Why the WiFi or the firmware list didn't work, as one plain sentence and one thing to do (for beginners), and as a
//! number (the USB setup's result code, wire.rs; the log). No hardware here: tests/sloppy_host.rs checks every case.
//!
//! What the stack can tell apart: the network not heard (out of reach, or 5 GHz only), its security, no answer, a
//! refusal with its 802.11 status or reason (net.rs, frames::refusal), the handshake's third message never coming (a
//! wrong password, or a weak signal: told apart by the signal), no address; then the name lookup, the connection, and
//! what came back where the catalog should be (a sign-in page's HTML or redirect).
use crate::frames::{REFUSED_AUTH, REFUSED_DEAUTH};
use crate::network::{
    WHY_NO_ADDRESS, WHY_NO_ANSWER, WHY_NO_HANDSHAKE, WHY_NO_M3, WHY_NOT_HEARD, WHY_PASSWORD_NEEDED, WHY_SECURITY, WHY_TURNED_AWAY,
};

/// The codes, as the USB setup sends them (docs/WEB-INSTALLER.md section 7): never renumbered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Why {
    Ok = 0,
    NotFound = 1,
    Unsupported = 2,
    NeedsPassword = 3,
    WrongPassword = 4,
    TooFar = 5,
    NoAnswer = 6,
    TurnedAway = 7,
    Full = 8,
    NoHandshake = 9,
    NoAddress = 10,
    NoDns = 11,
    NoCatalog = 12,
    SignIn = 13,
    BadList = 14,
}

/// A signal at least this strong (dBm) is decent: a handshake that fails there is the password, not the distance.
pub const DECENT_DBM: i8 = -75;

/// A fetch that got a web page (HTML) where a catalog file should be: a sign-in page in the way (picker.rs).
pub const HTML_CODE: u32 = 3299;

/// A failed join, from net.rs's code, what the network said (frames::refusal) and the signal it was heard at.
pub fn of_join(why: u8, refused: (u8, u16), rssi: i8) -> Why {
    let (kind, code) = refused;
    let decent = rssi >= DECENT_DBM;
    // Sent away after associating with the reasons a wrong key gives (2 the authentication went stale, 14 a MIC failure,
    // 15 the handshake timed out, 23 802.1X failed).
    let key_refused = kind >= REFUSED_DEAUTH && matches!(code, 2 | 14 | 15 | 23);
    // The network is full: status 17, or reason 5 (it can't take all its stations).
    let full = (kind < REFUSED_DEAUTH && code == 17) || (kind >= REFUSED_DEAUTH && code == 5);
    match why {
        WHY_NOT_HEARD => Why::NotFound,
        WHY_SECURITY => Why::Unsupported,
        WHY_PASSWORD_NEEDED => Why::NeedsPassword,
        WHY_NO_ADDRESS => Why::NoAddress,
        _ if full => Why::Full,
        WHY_NO_M3 if key_refused || decent => Why::WrongPassword,
        // Refused for the security it asked for: 13 the authentication (SAE only), 31 management frame protection,
        // 40-46 the elements and ciphers.
        WHY_TURNED_AWAY if kind <= REFUSED_AUTH + 1 && matches!(code, 13 | 31 | 40..=46) => Why::Unsupported,
        WHY_TURNED_AWAY if key_refused => Why::WrongPassword,
        WHY_TURNED_AWAY => Why::TurnedAway,
        WHY_NO_HANDSHAKE if decent => Why::NoHandshake,
        WHY_NO_ANSWER if decent => Why::NoAnswer,
        _ => Why::TooFar,
    }
}

/// A failed catalog fetch, from its code (netstack::Error::code, http's status, the picker's own 3xxx).
pub fn of_catalog(code: u32) -> Why {
    match code {
        1002 => Why::NoDns,
        HTML_CODE | 300..=399 | 511 => Why::SignIn,
        1..=6 | 400..=599 | 1001..=1004 => Why::NoCatalog,
        _ => Why::BadList,
    }
}

/// The screen's title, the sentence (what happened) and the action (what to do): short enough for two lines each.
pub fn words(w: Why) -> (&'static [u8], &'static [u8], &'static [u8]) {
    let (s, a): (&[u8], &[u8]) = match w {
        Why::Ok => (b"Connected.", b""),
        Why::NotFound => (b"Not found. Is it a 5 GHz-only network? The FM-1 needs 2.4 GHz.", b"Move closer, or pick a 2.4 GHz network."),
        Why::Unsupported => (b"This network uses WPA3 or a company login: the FM-1 can't join it.", b"Use a WPA2 network or a phone hotspot."),
        Why::NeedsPassword => (b"This network needs a password.", b"Type its password."),
        Why::WrongPassword => (b"Wrong password? The router didn't take it.", b"Type it again: capitals count."),
        Why::TooFar => (b"Too far from the router.", b"Move closer, then try again."),
        Why::NoAnswer => (b"The router didn't answer.", b"Try again, or restart the router."),
        Why::TurnedAway => (b"The router turned the FM-1 away.", b"It may block new devices: check its settings."),
        Why::Full => (b"The router is full: too many devices on it.", b"Turn one off, or restart the router."),
        Why::NoHandshake => (b"The router didn't start the secure handshake.", b"Restart the router, then try again."),
        Why::NoAddress => (b"Joined, but the router gave no address.", b"Restart the router, or use another network."),
        Why::NoDns => (b"No internet (name lookup failed).", b"Check this WiFi reaches the internet."),
        Why::NoCatalog => (b"Can't reach the catalog.", b"Check the internet, then try again."),
        Why::SignIn => (b"This WiFi needs a sign-in page.", b"The FM-1 can't open it: use another WiFi or a phone hotspot."),
        Why::BadList => (b"The firmware list didn't load right.", b"Try again in a minute."),
    };
    let title: &[u8] = if (w as u8) < Why::NoDns as u8 { b"No WiFi" } else { b"No firmware list" };
    (title, s, a)
}

/// Whether the cure is typing the password (PLAY goes to it, not straight to trying again).
pub fn password_cure(w: Why) -> bool {
    matches!(w, Why::WrongPassword | Why::NeedsPassword)
}

/// Signal bars, 1 to 4 (heard at all is one).
pub fn bars(rssi: i8) -> u8 {
    match rssi {
        -55.. => 4,
        -65..=-56 => 3,
        DECENT_DBM..=-66 => 2,
        _ => 1,
    }
}

/// How a join went, besides whether it did: the signal it was heard at, its channel, the step it got to
/// (network.rs STEP_*) and what the network said if it refused (for the log and the USB setup's result, wire.rs).
#[derive(Clone, Copy, Default)]
pub struct Heard {
    pub rssi: i8,
    pub channel: u8,
    pub step: u8,
    pub refused: (u8, u16),
}
