// SPDX-License-Identifier: MIT
//! The buttons' lights (kit/leds.rs): on each screen exactly the buttons that do something there are lit, the rest
//! dark, so a beginner sees at a glance what to press. PLAY and REC are the main ones (open/yes and back/no); the
//! shortcuts (HOME, SEQ, GLO, EDIT) and OCT-/OCT+ are lit where they act too. A pure function of the screen
//! (tests/sloppy_lights_host.rs checks every screen against what picker.rs does with its keys).
use kit::keys::{EDIT, GLO, HOME, OCT_DOWN, OCT_UP, PIANO, PLAY, REC, SEQ};
use kit::leds::Lights;

/// A screen, as its keys go.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    /// Nothing to press: the splash, connecting, loading, getting ready.
    Busy,
    /// "Press any key" (welcome, a message that goes on): PLAY.
    AnyKey,
    /// A page any key leaves (About): REC, back.
    Back,
    /// Something failed and any key goes back: REC blinks.
    Failed,
    /// PLAY tries again, REC (blinking) stops; `other`: SELECT or -/+ pick another WiFi.
    Retry { other: bool },
    /// Home, the carousel: PLAY/EDIT open, REC leaves, OCT-/OCT+ the page before/after (as PRESET), HOME the first
    /// page's first, SEQ search, GLO about; the piano keys type a search (not lit: they'd light all 27 on the home
    /// screen, and the welcome teaches it).
    Home,
    /// Search: the piano keys type (they glow), PLAY/EDIT open, REC clears or goes back, -/+ move, HOME, GLO.
    Search,
    /// The networks heard: PLAY picks, REC back, -/+ move.
    Networks,
    /// The WiFi password on the piano keys: PLAY connects, REC back, -/+ held for capitals and symbols.
    Password,
    /// A firmware's page: PLAY breathes (hold it to install), REC back, -/+ clean start, HOME, SEQ, GLO.
    Detail,
    /// PLAY held, counting to the install: PLAY lit, all else dark.
    Holding,
    /// A question a long PLAY says yes to (keep the picker, the picker's room): PLAY breathes, REC (no) lit.
    Confirm,
    /// Writing, `done` of `total`: no key does anything; the piano key as far along as the work is lit.
    Progress { done: u32, total: u32 },
    /// Installed: a light running over the piano keys, at `step` (0..=PIANO; PIANO: all dark).
    Sweep { step: u32 },
}

/// The lights of a screen.
pub fn of(s: Screen) -> Lights {
    let moves = OCT_DOWN | OCT_UP;
    let lit = |lit: u32| Lights { lit, ..Lights::DARK };
    match s {
        Screen::Busy => Lights::DARK,
        Screen::AnyKey => lit(PLAY),
        Screen::Back => lit(REC),
        Screen::Failed => Lights { blink: REC, ..Lights::DARK },
        Screen::Retry { other } => Lights { lit: PLAY | if other { moves } else { 0 }, blink: REC, ..Lights::DARK },
        Screen::Home => lit(PLAY | EDIT | REC | moves | HOME | SEQ | GLO),
        Screen::Search => Lights { lit: PLAY | EDIT | REC | moves | HOME | GLO, piano_glow: (1 << PIANO) - 1, ..Lights::DARK },
        Screen::Networks => lit(PLAY | REC | moves),
        Screen::Password => Lights { lit: PLAY | REC | moves, piano_glow: (1 << PIANO) - 1, ..Lights::DARK },
        Screen::Detail => Lights { lit: REC | moves | HOME | SEQ | GLO, breathe: PLAY, ..Lights::DARK },
        Screen::Holding => lit(PLAY),
        Screen::Confirm => Lights { lit: REC, breathe: PLAY, ..Lights::DARK },
        Screen::Progress { done, total } => {
            let k = if total == 0 { 0 } else { (u64::from(done.min(total)) * u64::from(PIANO - 1) / u64::from(total)) as u32 };
            Lights { piano_lit: 1 << k, ..Lights::DARK }
        }
        Screen::Sweep { step } => Lights { piano_lit: if step < PIANO { 1 << step } else { 0 }, ..Lights::DARK },
    }
}
