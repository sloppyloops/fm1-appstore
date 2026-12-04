// SPDX-License-Identifier: MIT
//! Sloppy: a WiFi firmware picker for the FM-1. It joins the network its settings name (config.rs: nothing is built
//! in), fetches the signed catalog (catalog.rs, docs/CATALOG.md) over TCP (smoltcp, netstack.rs) and HTTP/1.1
//! (http.rs), checks its Ed25519 signature (sig.rs), and lists the firmwares on the screen (screens.rs). Chosen and
//! confirmed with PLAY held, a firmware's signed manifest is fetched and checked, and its image streamed into flash a
//! sector at a time, each checked against its signed SHA-256 before the flash is touched (install.rs); then the unit
//! restarts into it through m-bootloader.
//!
//! Built with `--cfg sloppy_dry` (make build/fm1/sloppy-dry.app) it does all of that but erase and program: the flash
//! functions aren't in that build at all. It says what would change, in the log and on the screen, and with `auto=`
//! in its settings it needs no keys.
//!
//! The radio, the WPA2 station and DHCP are apps/wifi's (MPL-2.0 and Apache-2.0 files, used as they are, with four
//! methods added to net.rs); seam.rs turns its 802.11 data frames into Ethernet frames for smoltcp and back.
#![no_std]
#![cfg_attr(target_arch = "pi32v2", feature(asm_experimental_arch))]
#![cfg_attr(target_arch = "pi32v2", feature(optimize_attribute))]

#[path = "../wifi/bsp"]
mod bsp {
    pub mod ble_rf_tables;
    pub mod fm1_ble;
    pub mod fm1_ble_rf;
    pub mod fm1_cc;
    pub mod fm1_irq;
    pub mod fm1_rf_cal;
    pub mod fm1_time;
    pub mod fm1_wifi;
    pub mod fm1_wifi_wlc;
}
#[path = "../wifi/frames.rs"]
mod frames;
#[path = "../wifi/net.rs"]
mod net;
#[path = "../wifi/network.rs"]
mod network;
#[path = "../wifi/sha1hw.rs"]
mod sha1hw;
#[path = "../wifi/wifi_crypto.rs"]
#[allow(dead_code)]
mod wifi_crypto;
#[path = "../wifi/wifi_ip.rs"]
#[allow(dead_code)]
mod wifi_ip;
#[path = "../wifi/wifi_sta.rs"]
mod wifi_sta;

mod catalog;
mod config;
mod dir;
mod history;
mod http;
mod install;
mod netstack;
mod relocate;
mod screens;
mod seam;
mod sha256;
mod sig;
mod thumb;
mod usb;
mod why;
mod wire;
#[path = "../mp3/minimp3.rs"]
#[allow(dead_code, clippy::all)]
mod minimp3;
mod preview;

mod lights;
mod volume;
mod picker;
mod selfinstall;
mod rollout;
#[cfg(sloppy_keys)]
mod keyscript;

use catalog::SECTOR;
use core::mem::MaybeUninit;
use install::Nor;
use kit::board::{board_init, board_restore};
use kit::canvas::{self, Canvas, Plain};
use kit::hw::{Reg, bit, sync_cpu};
use kit::keys;
use kit::log::Hex;
use kit::mboot::formats::Flash;
use kit::platform::{Chip, hal_reset, hal_timer_clock};
use kit::{Global, app, log};
use net::Radio;
use netstack::{Link, Storage};
use picker::{Bufs, HIGH_THUMBS, THUMB_MOST};
use seam::Station;

/// The picker's hardware (picker.rs uses nothing else): this unit's. tests/sloppy_demo_host.rs has a simulated one.
mod hw {
    use super::*;
    pub(crate) use super::{RadioLink as Link, Unit, ms};
    pub use kit::log;
    use netstack::Lease;
    use network::Joined;
    use crate::why::{self, Heard, Why};

    pub const DIR_BYTES: usize = super::DIR_BYTES;

    /// The watchdog fed, and the keys sampled (poll).
    #[inline(always)]
    pub fn feed() {
        app::feed();
        poll();
    }

    /// When USB went on the bus (ms()), until a host is seen or it's taken off again.
    static USB_SINCE: Global<Option<u32>> = Global::new(None);

    /// USB on the bus at the start, on every route (WiFi setup from the web installer: wire.rs; from a flash slot too,
    /// so the website can fix the WiFi whenever the cable is in). With no host on the cable (a charger, a power bank:
    /// no bus reset comes) it's taken off again after USB_LOOK_MS, as it was when the picker started.
    pub fn usb_start() {
        super::usb::start();
        USB_SINCE.set(Some(ms()));
        log!("usb: on the bus");
    }

    const USB_LOOK_MS: u32 = 3000;

    /// USB answered (every millisecond or so: poll, the waits), and taken off if no host came.
    fn usb_tick() {
        let Some(t0) = USB_SINCE.read() else { return };
        super::usb::poll();
        if super::usb::host_seen() {
            USB_SINCE.set(None);
            log!("usb: a host, ", ms().wrapping_sub(t0), " ms after");
            // Polled from here on: USB_SINCE only watches the start.
            USB_ON.set(true);
        } else if ms().wrapping_sub(t0) > USB_LOOK_MS {
            USB_SINCE.set(None);
            super::usb::stop();
            log!("usb: no host, off the bus");
        }
    }

    static USB_ON: Global<bool> = Global::new(false);

    /// The next whole SysEx message from the page, between F0 and F7, into out: its length (0: none).
    pub fn usb_take(out: &mut [u8]) -> usize {
        super::usb::take(out)
    }

    /// One whole F0..F7 message to the page, if a host has the device configured.
    pub fn usb_send(message: &[u8]) {
        if super::usb::configured() {
            super::usb::send(message);
        }
    }

    pub fn usb_waiting() -> bool {
        super::usb::ready()
    }

    /// USB off the bus (before a reset or the end).
    pub fn usb_stop() {
        USB_SINCE.set(None);
        USB_ON.set(false);
        super::usb::stop();
    }

    /// The key matrix sampled, at most about once a millisecond (kit/encoders.rs wants that often), from anything
    /// that takes long: downloads (RadioLink), the loops that feed the watchdog.
    pub fn poll() {
        static LAST: Global<u32> = Global::new(0);
        let t = bsp::fm1_time::ticks();
        if t.wrapping_sub(LAST.read()) >= 800 * bsp::fm1_time::TICKS_PER_US {
            LAST.set(t);
            let now = t / TICKS_PER_MS;
            #[cfg(sloppy_keys)]
            script_tick(now);
            keys::poll(now);
            if USB_ON.read() {
                super::usb::poll();
            } else {
                usb_tick();
            }
        }
    }

    /// A wait: in pieces of at most a millisecond, the LEDs shown between them (kit::leds::refresh: their glow and
    /// pulses go on as the key scan's do, so a screen waiting looks as one taking keys).
    pub fn hal_delay_us(us: u32) {
        if us <= 1000 {
            kit::platform::hal_delay_us(us);
            return;
        }
        let t0 = bsp::fm1_time::ticks();
        let span = us.saturating_mul(bsp::fm1_time::TICKS_PER_US);
        loop {
            let t = bsp::fm1_time::ticks();
            let gone = t.wrapping_sub(t0);
            if gone >= span {
                return;
            }
            kit::leds::refresh(t / TICKS_PER_MS);
            // USB answers through a wait too (a host enumerating it during the splash).
            if USB_ON.read() {
                super::usb::poll();
            } else {
                usb_tick();
            }
            let left = (span - bsp::fm1_time::ticks().wrapping_sub(t0).min(span)) / bsp::fm1_time::TICKS_PER_US;
            kit::platform::hal_delay_us(left.min(1000));
        }
    }

    /// Dry-run builds: keys from the settings' script (keyscript.rs), into the matrix's path.
    #[cfg(sloppy_keys)]
    static SCRIPT_TEXT: Global<[u8; super::config::SIZE]> = Global::new([0; super::config::SIZE]);
    #[cfg(sloppy_keys)]
    static SCRIPT: Global<Option<keyscript::Script<'static>>> = Global::new(None);

    #[cfg(sloppy_keys)]
    pub fn script(text: &[u8]) {
        // Safety: set once, before anything reads them.
        let buf = unsafe { SCRIPT_TEXT.get() };
        let n = text.len().min(buf.len());
        buf[..n].copy_from_slice(&text[..n]);
        let text: &'static [u8] = unsafe { &SCRIPT_TEXT.get()[..n] };
        unsafe { *SCRIPT.get() = Some(keyscript::Script::new(text)) };
        log!("keys: a script, ", n, " B");
    }

    /// The home screen drawn: a key script's clock starts at the first (and `wait home` ends).
    #[inline(always)]
    pub fn home_painted() {
        #[cfg(sloppy_keys)]
        script_event(keyscript::Gate::Home);
    }

    /// Nothing to fetch: `wait idle` ends.
    #[inline(always)]
    pub fn idle() {
        #[cfg(sloppy_keys)]
        script_event(keyscript::Gate::Idle);
    }

    #[cfg(sloppy_keys)]
    fn script_event(what: keyscript::Gate) {
        // Safety: only here and in script_tick, never at once.
        if let Some(s) = (unsafe { SCRIPT.get() }).as_mut() {
            s.event(what, ms());
        }
    }

    #[cfg(sloppy_keys)]
    fn script_tick(now: u32) {
        // Safety: only here, after script().
        let Some(s) = (unsafe { SCRIPT.get() }).as_mut() else { return };
        let gave_up = s.gave_up;
        let ev = s.tick(now);
        if s.gave_up != gave_up {
            log!("keys @", now, ": a wait ran out (", keyscript::GATE_MS, " ms): going on");
        }
        match ev {
            Some((keyscript::Ev::Hold(b, p), item)) => {
                keys::force(b, p);
                if !item.is_empty() {
                    log!("keys @", now, ": ", item);
                }
            }
            Some((keyscript::Ev::Turn(e, n), item)) => {
                keys::turn(e, n, now);
                log!("keys @", now, ": ", item);
            }
            None => {}
        }
    }

    /// Whether a key or a turn waits.
    #[inline(always)]
    pub fn pending() -> bool {
        keys::pending()
    }

    /// Whether input the store's screens act on waits: a press, or a detent of SELECT, ALGO or PRESET (KNOB 1-4 do
    /// nothing there; a detent or contact noise on one must not hold back its drawing and thumbnails).
    #[inline(always)]
    pub fn waiting() -> bool {
        keys::pending_of(1 << keys::ENC_SELECT | 1 << keys::ENC_ALGO | 1 << keys::ENC_PRESET)
    }

    /// The keys since the last scan, and when the oldest of them came (ms()).
    #[inline(always)]
    pub fn scan(k: &mut keys::Keys) -> Option<u32> {
        poll();
        keys::scan_at(k, ms())
    }

    /// The MASTER pot (kit/master.rs, read with the keys): 0..=1023, None before the first reading.
    #[inline(always)]
    pub fn master() -> Option<u16> {
        kit::master::value()
    }

    /// What changed on the canvas, to the screen.
    #[inline(always)]
    pub fn send(c: &mut Canvas) {
        c.send(&mut Plain);
    }

    /// All of the canvas, to the screen.
    #[inline(always)]
    pub fn show(c: &mut Canvas) {
        c.send_all(&mut Plain);
    }

    /// The output (kit/audio.rs), from the preview's own two half buffers in .dma (kit's 18 KB BUFFER isn't linked
    /// in): started at the first preview and left running on silence until the picker hands the unit over
    /// (sound_close), so the codec is powered and clocked once, not at every preview (2026-12-03: pops at every
    /// preview's start and end, as the output was started and stopped with each).
    static AUDIO: Global<Option<kit::audio::Audio>> = Global::new(None);

    fn audio() -> &'static mut Option<kit::audio::Audio> {
        // Safety: one thread; only these functions and Sound's methods use it, one at a time.
        unsafe { AUDIO.get() }
    }

    /// The preview's sound out: None if the output can't be had. The clip is the host's to name; here it isn't needed.
    pub fn sound(_clip: &[u8]) -> Option<Sound> {
        if audio().is_none() {
            // Safety: the buffer is the preview's alone (zeroed by main), lent to the one Audio for good.
            let buf = unsafe { super::SOUND_BUF.get().assume_init_mut() };
            *audio() = kit::audio::start_in(&mut buf[..]);
        }
        audio().is_some().then_some(Sound)
    }

    /// The output stopped (before a reset or the return): at a half's start, both halves silent by then (preview::stop).
    pub fn sound_close() {
        let Some(a) = audio().as_mut() else { return };
        let t0 = ms();
        while a.free_half().is_none() && ms().wrapping_sub(t0) < 40 {}
        *audio() = None;
    }

    /// The running output's halves, for one preview (dropping it leaves the output running).
    pub struct Sound;

    impl Sound {
        #[inline(always)]
        pub fn free_half(&mut self) -> Option<usize> {
            audio().as_mut()?.free_half()
        }

        #[inline(always)]
        pub fn half(&mut self, which: usize) -> &mut [i32] {
            match audio().as_mut() {
                Some(a) => a.half_slice(which),
                None => &mut [],
            }
        }

        #[inline(always)]
        pub fn filled(&mut self) {
            if let Some(a) = audio().as_mut() {
                a.filled();
            }
        }
    }

    /// The high rows' thumbnail slots: past the directory.
    #[inline(always)]
    pub fn high_thumbs() -> usize {
        DIR_END
    }

    /// The directory's room in the high rows, past smoltcp's storage: the picker's alone (it never returns).
    pub fn dir_buf() -> &'static mut [u8] {
        // Safety: DIR_AT..DIR_END is used by nothing else; called once.
        unsafe { core::slice::from_raw_parts_mut(DIR_AT as *mut u8, DIR_BYTES) }
    }

    /// The flash ready: its chip's JEDEC ID and the unit's chip key.
    pub fn flash() -> Option<(u32, u16)> {
        if !kit::platform::flash_init(1, 1) {
            return None;
        }
        Some((kit::platform::flash_jedec(), (kit::platform::hal_efuse(1, 3) >> 8) as u16))
    }

    /// The network joined: the link to it, the lease, and a seed for smoltcp; or why not (why.rs). Either way, how it
    /// went. `step` is told each step as it starts (network.rs STEP_*).
    pub fn join(ssid: &[u8], password: &[u8], step: &mut dyn FnMut(u8)) -> (Result<(Link, Lease, u64), Why>, Heard) {
        // Safety: taken here once, the only reference to the radio.
        let mut radio = unsafe { Radio::claim() };
        let mut joined = Joined::default();
        let failed = radio.join(ssid, password, |s| step(s), &mut joined);
        let heard = Heard { rssi: joined.rssi, channel: joined.channel, step: joined.step, refused: joined.refused };
        if let Some(words) = failed {
            radio.off();
            let why = why::of_join(joined.why, joined.refused, joined.rssi);
            log!("join: ", words, ", why ", why as u32, ", ", i32::from(joined.rssi), " dBm, refused ", joined.refused.0, ":",
                joined.refused.1);
            return (Err(why), heard);
        }
        let (mac, bssid, protect, [ip, netmask, gateway, dns]) = radio.lease();
        log!("joined: ", Hex(ip, 8), " gw ", Hex(gateway, 8), ", ", joined.ms, " ms");
        let seed = u64::from(bsp::fm1_ble::rng32()) << 32 | u64::from(bsp::fm1_ble::rng32());
        (Ok((RadioLink { radio, st: Station { mac, bssid, protect, seq: 0 } }, Lease { mac, ip, netmask, gateway, dns }, seed)), heard)
    }

    /// The networks heard (strongest first): each one's name, security (network.rs WPA2, OPEN, OTHER), signal (dBm)
    /// and channel, to `each`.
    pub fn scan_networks(each: &mut dyn FnMut(&[u8], u8, i8, u8)) {
        // Safety: the radio, taken before joining (join takes it again: the same radio, not yet joined).
        let mut radio = unsafe { Radio::claim() };
        let mut list: [network::Ap; 16] = core::array::from_fn(|_| network::Ap::new());
        let n = radio.scan(&mut list, |_, _| app::feed());
        for ap in &list[..n] {
            each(ap.ssid(), ap.security, ap.rssi, ap.channel);
        }
    }

    pub fn radio_off(link: &mut Link) {
        link.radio.off();
    }

    /// A test build's install summary, left in RAM where a settings record goes (0x01C1FE00, SLPYSUM1, u16 length,
    /// the text): the free rows below the stage-2 slots, which a reset doesn't clear as far as we know (not checked
    /// on a unit): a later run-ram logread of 0x01C1FE00..+512 can find it. Ignored as settings (another magic).
    pub fn keep_summary(text: &[u8]) {
        if !super::TESTKEYS {
            return;
        }
        let at = super::config::RAM_RECORD as *mut u8;
        let n = text.len().min(super::config::SIZE - 10);
        let head = [b'S', b'L', b'P', b'Y', b'S', b'U', b'M', b'1', n as u8, (n >> 8) as u8];
        for (i, &b) in head.iter().chain(text[..n].iter()).enumerate() {
            // Safety: RAM_RECORD's 512 bytes are free rows nothing else of the app uses (config.rs).
            unsafe { core::ptr::write_volatile(at.add(i), b) };
        }
    }

    /// After an install: a real reset, so m-bootloader starts the new firmware as at power-on.
    pub fn reset() -> ! {
        quiet();
        hal_reset()
    }

    /// Everything of the picker's off, before a reset.
    fn quiet() {
        usb_stop();
        super::preview::stop();
        sound_close();
        kit::leds::off();
        kit::master::disable();
        board_restore();
        app::guard(false);
        sync_cpu();
    }

    /// The retained area's first 8 bytes (docs/SPEC.md §6.1), where the bootloader and the picker leave each other a word.
    const RETAINED: usize = 0x01c7_fd80;

    fn retained(word: &[u8]) {
        for (i, &b) in word.iter().enumerate() {
            // Safety: the retained area, the app's to write for a purpose of its own (§11.8); nothing reads it before
            // the reset but the bootloader.
            unsafe { core::ptr::write_volatile((RETAINED + i) as *mut u8, b) };
        }
    }

    static BOOT_FROM: Global<u32> = Global::new(0);

    /// At the start: where the bootloader started this from (fm1-bootloader boot.rs start_sloppy: "SLB2" and the slot's
    /// base in the retained area's first 8 bytes, as they were before the kit's guard put download mode's word there),
    /// kept for boot_from, and cleared.
    pub fn take_boot_from() {
        if let Some(w) = app::take_retained_word(b"SLB2") {
            BOOT_FROM.set(u32::from_le_bytes([w[4], w[5], w[6], w[7]]));
        }
    }

    /// The slot base the bootloader started this from, if it did.
    pub fn boot_from() -> Option<u32> {
        Some(BOOT_FROM.read()).filter(|&b| b != 0)
    }

    /// The flash chip's unique id: the rollout's place in line is worked out from it, here only (rollout.rs).
    pub fn unit_id() -> [u8; 8] {
        let mut id = [0u8; 8];
        kit::platform::flash_uid(&mut id);
        id
    }

    /// A reset that comes back into the picker (an update: the bootloader starts the new copy, on trial): "SLPYNEXT"
    /// in the retained area. A test build also leaves `record` (its settings, with its key script) where a loader's
    /// go (config.rs RAM_RECORD), so the next picker goes on with the same test.
    pub fn restart_picker(record: Option<&[u8; super::config::SIZE]>) -> ! {
        quiet();
        if let (true, Some(r)) = (super::TESTKEYS || super::DRY, record) {
            for (i, &b) in r.iter().enumerate() {
                // Safety: RAM_RECORD's 512 bytes are free rows nothing else uses (config.rs); read and wiped at the start.
                unsafe { core::ptr::write_volatile((super::config::RAM_RECORD + i) as *mut u8, b) };
            }
        }
        retained(b"SLPYNEXT");
        sync_cpu();
        hal_reset()
    }

    /// A test build's end (settings `end=download`): ROM download mode, which keeps RAM and the log, so M-Flasher can
    /// read them and the flash with nobody at the unit.
    pub fn end_in_download() -> ! {
        quiet();
        retained(b"usb_update_mode\0");
        sync_cpu();
        hal_reset()
    }
}

kit::app!(main);

/// What this build does, for tools/sloppy_cfg.py to tell and for the log.
#[cfg(sloppy_dry)]
const DRY: bool = true;
#[cfg(not(sloppy_dry))]
const DRY: bool = false;
#[used]
#[unsafe(no_mangle)]
static SLOPPY_BUILD: [u8; 20] = if DRY {
    *b"SLOPPY-BUILD:DRY-RUN"
} else if TESTKEYS {
    *b"SLOPPY-BUILD:TESTKEY"
} else {
    *b"SLOPPY-BUILD:INSTALL"
};
/// A test build (SLOPPY_TESTKEYS=1): installs for real, and takes a key script (never a release build).
const TESTKEYS: bool = cfg!(sloppy_testkeys);
/// Sound previews on a firmware's page (SLOPPY_AUDIO=1, --cfg sloppy_audio): off by default since 2026-12-03 (no
/// sound on a unit with that build; shipped later). Without it no clip is fetched, no strip drawn, the codec never
/// started and the MASTER pot not read; the code still builds (and is tested) with it.
const AUDIO: bool = cfg!(sloppy_audio);

/// The settings record as built: empty, for tools/sloppy_cfg.py to fill in a copy of the file (config.rs).
#[unsafe(no_mangle)]
#[used]
static SLOPPY_CONFIG: [u8; config::SIZE] = {
    let mut r = [0u8; config::SIZE];
    let mut i = 0;
    while i < 8 {
        r[i] = config::EMPTY[i];
        i += 1;
    }
    r
};

// BUFS is in the free rows below the stage-2 slots (.dma, 0x01C16800 up, SPEC §11.8), not the app's slot, which
// the canvas nearly fills. That section isn't cleared at the start: main zeroes BUFS. tools/sloppy_check.py checks
// that it ends below the settings record at 0x01C1FE00.
#[unsafe(link_section = ".dma")]
static BUFS: Global<MaybeUninit<Bufs>> = Global::new(MaybeUninit::zeroed());
/// The audio preview (preview.rs): the sound's two half buffers (10 KB) and the decoder's state with a frame of
/// samples (11 KB) in .dma, below 0x01C20000 as the DMA needs (main zeroes them); the decoder's per-frame scratch (16 KB) in .bss, not on the stack (preview::pump runs inside smoltcp's
/// poll). Its clip goes in the arena (BUFS) while a firmware's page plays it.
#[unsafe(link_section = ".dma")]
static SOUND_BUF: Global<MaybeUninit<[i32; preview::BUF_WORDS]>> = Global::new(MaybeUninit::uninit());
#[unsafe(link_section = ".dma")]
static PREVIEW_ROOM: Global<MaybeUninit<preview::Room>> = Global::new(MaybeUninit::uninit());
static PREVIEW_WORK: Global<minimp3::Work> = Global::new(minimp3::Work::new());
/// 0x01C20000..0x01C30000, stage 2's and the flash loader's rows (SPEC §11.8), which the picker may use as it never
/// returns (it always resets): smoltcp's storage, then the directory (dir.rs), then thumbnail slots.
const HIGH_ROWS: usize = 0x01c2_0000;
const HIGH_END: usize = 0x01c3_0000;
const STORAGE_AT: usize = HIGH_ROWS;
const DIR_AT: usize = (STORAGE_AT + core::mem::size_of::<Storage<'static>>() + 63) & !63;
const DIR_END: usize = HIGH_END - HIGH_THUMBS * THUMB_MOST;
const DIR_BYTES: usize = DIR_END - DIR_AT;
const _: () = assert!(DIR_AT < DIR_END && DIR_BYTES >= 16 * 1024);

/// The settings record: the one left at RAM_RECORD if it's whole (then wiped there), else the file's own.
fn find_record(out: &mut [u8; config::SIZE]) -> bool {
    let ram = config::RAM_RECORD as *mut u8;
    for (i, o) in out.iter_mut().enumerate() {
        // Safety: RAM_RECORD is in the free rows below 0x01C20000 (SPEC §11.8), which nothing of the app's uses.
        *o = unsafe { core::ptr::read_volatile(ram.add(i)) };
    }
    if config::parse(out).is_ok() {
        for i in 0..config::SIZE {
            // Safety: as above. The password isn't left behind for whatever runs next.
            unsafe { core::ptr::write_volatile(ram.add(i), 0) };
        }
        log!("settings: from RAM");
        return true;
    }
    let file = &raw const SLOPPY_CONFIG as *const u8;
    for (i, o) in out.iter_mut().enumerate() {
        // Safety: a static of SIZE bytes. Read volatile: sloppy_cfg.py changes it after the build.
        *o = unsafe { core::ptr::read_volatile(file.add(i)) };
    }
    false
}

// ---- the clock, as apps/wifi/main.rs has it: from the card's 360 MHz down to 320 while the radio is on ----

const CLK_CON: Reg = Reg::at::<0x1000c>();
const CLK_SEL: Reg = Reg::at::<0x10014>();

fn clock_set(byte: u32) {
    CLK_CON.clear(bit(8));
    sync_cpu();
    CLK_SEL.write((CLK_SEL.read() & !255) | byte);
    sync_cpu();
    CLK_CON.set(bit(8));
    sync_cpu();
}


const CLK_CON1: Reg = Reg::at::<0x10008>();
/// SPI1's divider (the panel): its clock is lsb / (this + 1).
const LCD_BAUD: Reg = Reg::at::<0x11d04>();
/// The ROM's clock registers before a run-ram raise (CLK_CON, CLK_CON1, CLK_SEL, PLL_CON0, PLL_CON1; zeros: none).
static ROM_CLOCKS: Global<[u32; 5]> = Global::new([0; 5]);
const PLL_CON0: Reg = Reg::at::<0x119a0>();
const PLL_CON1: Reg = Reg::at::<0x119a4>();

/// A wait that needs no timer (its clock changes here): about a millisecond even at the 24 MHz oscillator.
fn spin(n: u32) {
    for _ in 0..n {
        core::hint::spin_loop();
        sync_cpu();
    }
}

/// The CPU to 320 MHz (2/3 of the main PLL's 480; LSB 53), as the datasheet rates the chip: the LSB clock now, and
/// the selection found, to put back (6: it was 360 MHz).
/// - From the bootloader or the card (360 MHz, selection 6): to selection 2, as apps/wifi does (at 360 with the radio
///   on, the key's hashing went wrong at times).
/// - From run-ram (the ROM's 192 MHz PLL, CPU 96, LSB 48), only with `clock=fast` in the settings (sloppy_cfg.py
///   --clock fast; 2026-12-03, for measurements at the real clock: the ROM's took 2.2 s an Ed25519 check): the main
///   PLL set to 480 as m-bootloader's own clock start sets it (rust/src/platform.rs hal_clock_a, MIT), with its waits
///   made long enough at any clock, and the same dividers; then selection 2. The ROM's registers are kept and put
///   back at the end (clock_back), so run-ram's download mode after it runs on its own clocks. Not run on a unit yet.
/// - Anything else, or `clock=keep` in the settings: left as it is.
fn clock_up(lsb_mhz: u32, keep: bool, fast: bool) -> (u32, u32) {
    let found = CLK_SEL.read() & 255;
    if keep || found == 2 {
        return (lsb_mhz, found);
    }
    if found == 6 {
        clock_set(2);
        hal_timer_clock(53);
        return (53, found);
    }
    if !fast || !app::started_by_rom() {
        return (lsb_mhz, found);
    }
    // Safety: written here once, read in clock_back.
    unsafe {
        *ROM_CLOCKS.get() = [CLK_CON.read(), CLK_CON1.read(), CLK_SEL.read(), PLL_CON0.read(), PLL_CON1.read()];
    }
    // Off the PLL while it changes (the CPU on the oscillator), the source chosen, the PLL to 480 MHz, settled.
    CLK_CON.clear(bit(1));
    spin(200);
    CLK_CON.clear(bit(8));
    spin(200);
    CLK_SEL.write((CLK_SEL.read() & !255) | 2);
    PLL_CON0.write(0x4540_0200);
    PLL_CON1.write(0x3f50_3026);
    PLL_CON0.set(1);
    spin(20_000);
    PLL_CON0.set(2);
    spin(100_000);
    CLK_CON.set(bit(6) | bit(7));
    CLK_CON1.write((CLK_CON1.read() & !0x30700) | 0x10200);
    CLK_CON.set(bit(8));
    sync_cpu();
    hal_timer_clock(53);
    (53, found)
}

fn clock_back(found: u32, lsb_mhz: u32) {
    if found == 6 {
        clock_set(6);
        hal_timer_clock(lsb_mhz);
    }
    // Safety: written once in clock_up.
    let [con, con1, sel, pll0, pll1] = unsafe { *ROM_CLOCKS.get() };
    if con != 0 {
        // The ROM's clocks back, the CPU on the oscillator while the PLL changes.
        CLK_CON.clear(bit(8));
        spin(200);
        PLL_CON1.write(pll1);
        PLL_CON0.write(pll0);
        spin(100_000);
        CLK_SEL.write(sel);
        CLK_CON1.write(con1);
        CLK_CON.write(con);
        sync_cpu();
        hal_timer_clock(lsb_mhz);
    }
}

/// TIMER4's ticks (24 a microsecond): for timing the clock switch, which ms() can't.
fn ms_ticks() -> u32 {
    bsp::fm1_time::ticks()
}

const TICKS_PER_MS: u32 = bsp::fm1_time::TICKS_PER_US * 1000;

pub(crate) fn ms() -> u32 {
    bsp::fm1_time::ticks() / TICKS_PER_MS
}

// ---- the unit's flash ----

/// The unit's flash, for install.rs. A dry-run build has no erase or program in it at all.
pub struct Unit;

/// Never past what install.rs and relocate.rs may write, whatever asks: the app from 0x4000, the resource regions and
/// the picker's slots, and a clean start's erases: all below BTIF (0xE9000). Never the boot area, BTIF, USR or key_mac.
fn writable(at: u32, n: usize) -> bool {
    at >= install::APP_AT && at as u64 + n as u64 <= u64::from(catalog::VM_HI)
}

impl Nor for Unit {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        Chip.read(at, buf)
    }

    #[cfg(not(sloppy_dry))]
    fn erase(&mut self, at: u32) -> bool {
        app::feed();
        at % SECTOR as u32 == 0 && writable(at, SECTOR) && kit::mboot::formats::Nor::erase(&Chip, at, SECTOR as u32)
    }

    #[cfg(not(sloppy_dry))]
    fn program(&mut self, at: u32, data: &[u8]) -> bool {
        // Within one sector (a whole one from install.rs; a head or the rest of a sector from relocate.rs).
        let same_sector = at / SECTOR as u32 == (at + data.len().max(1) as u32 - 1) / SECTOR as u32;
        same_sector && writable(at, data.len()) && kit::mboot::formats::Nor::program(&Chip, at, data)
    }

    #[cfg(sloppy_dry)]
    fn erase(&mut self, at: u32) -> bool {
        log!("DRY RUN: erase refused at ", Hex(at, 5), writable(at, SECTOR) as u32);
        false
    }

    #[cfg(sloppy_dry)]
    fn program(&mut self, at: u32, _: &[u8]) -> bool {
        log!("DRY RUN: program refused at ", Hex(at, 5));
        false
    }
}

// ---- the radio as smoltcp's link ----

pub struct RadioLink {
    radio: Radio,
    st: Station,
}

impl Link for RadioLink {
    fn recv(&mut self, buf: &mut [u8]) -> usize {
        hw::poll();
        preview::pump();
        // A few frames at most per call, so that management frames and others' don't hide one for us.
        for _ in 0..8 {
            let st = &self.st;
            let mut n = 0;
            if !self.radio.next_frame(&mut |f| n = seam::to_ethernet(st, f, buf).unwrap_or(0)) {
                return 0;
            }
            if n != 0 {
                return n;
            }
        }
        0
    }

    fn send(&mut self, frame: &[u8]) {
        let st = &mut self.st;
        self.radio.send_frame(|b| st.to_dot11(frame, b) as u32);
    }

    fn now_us(&mut self) -> i64 {
        self.radio.now_us()
    }

    fn idle(&mut self) {
        hw::feed();
    }
}

fn main(lsb_mhz: u32) -> i32 {
    // Where the bootloader started this from, before anything can use the retained area.
    hw::take_boot_from();
    let board = app::board();
    if board != 1 {
        // The FM-1 only, for now: the SMK-37's radio path hasn't been tried with this.
        log!("sloppy: not an FM-1 (board ", board, ")");
        return 1;
    }
    // The settings first: whether to raise the clock.
    // Safety: taken once here; zeros first, as .dma isn't cleared at the start, which all of Bufs takes.
    let b = unsafe {
        let b = BUFS.get();
        core::ptr::write_bytes(b.as_mut_ptr(), 0, 1);
        b.assume_init_mut()
    };
    b.from_ram = find_record(&mut b.record);
    let keep = config::parse(&b.record).is_ok_and(|c| c.clock == b"keep");
    // From run-ram the ROM's clock is raised only when asked (clock=fast), and in dry-run builds unless kept: proven on
    // a unit 2026-12-03 (the ROM's clocks restored for download mode, the log intact).
    let fast = config::parse(&b.record).is_ok_and(|c| c.clock == b"fast" || (DRY || TESTKEYS) && c.clock != b"keep");
    bsp::fm1_time::init();
    let t0 = ms_ticks();
    let (lsb, found) = clock_up(lsb_mhz, keep, fast);
    log!("sloppy on the FM-1, LSB ", lsb, " MHz (given ", lsb_mhz, "), clock selection ", found, " -> ",
        CLK_SEL.read() & 255, if keep { " (kept)" } else { "" }, ", switch ", ms_ticks().wrapping_sub(t0), " ticks",
        if DRY { ", DRY RUN" } else { "" });
    board_init(false);
    keys::init(false);
    keys::encoders(true);
    if AUDIO {
        kit::master::enable();
    }
    // The LEDs' breath on TIMER4 (24 a microsecond): smooth whatever the picker is doing.
    kit::leds::clock(bsp::fm1_time::ticks, bsp::fm1_time::TICKS_PER_US);
    kit::display::init(board);
    // The panel's SPI at lsb/1, as fm1-base runs it (device/lcd.c LCD_BAUD 0: ~44 MHz effective, measured; the
    // ST7789 takes ~62 MHz); the kit's lsb/5 made a whole screen ~90 ms of transfer.
    LCD_BAUD.write(0);
    log!("panel SPI: ", lsb, " MHz (lsb/1)");
    // Safety: each is taken here once, the only reference to it. The buffers are zeros, valid for all of them (Fit's
    // 0 is Ok).
    let (c, storage) = unsafe {
        // smoltcp's storage at STORAGE_AT, zeros first, as Storage::init asks.
        let st = STORAGE_AT as *mut MaybeUninit<Storage<'static>>;
        core::ptr::write_bytes(st, 0, 1);
        (canvas::claim(), Storage::init(&mut *st))
    };
    c.forget();
    // Safety: each taken here once; .dma isn't cleared at the start, so the room and the sound's buffer are zeroed
    // first (zeros are a valid Room), and the scratch is in .bss (zeros too).
    if AUDIO {
        unsafe {
            core::ptr::write_bytes(SOUND_BUF.get().as_mut_ptr(), 0, 1);
            let room = PREVIEW_ROOM.get();
            core::ptr::write_bytes(room.as_mut_ptr(), 0, 1);
            preview::give(room.assume_init_mut(), PREVIEW_WORK.get());
        }
    }
    hw::usb_start();
    // A test build's end=download (main's end below), read before the picker takes the buffers.
    let end_download = (TESTKEYS || DRY) && config::parse(&b.record).is_ok_and(|c| c.end == b"download");
    let code = picker::run(c, b, storage);
    hw::usb_stop();
    preview::stop();
    hw::sound_close();
    // Every LED out before the unit goes back to what started it (board_restore leaves the lines dark too).
    kit::leds::off();
    if AUDIO {
        kit::master::disable();
    }
    board_restore();
    clock_back(found, lsb_mhz);
    // It used RAM a returning app may not (0x01C20000 up), so it never returns to what started it: from run-ram, the
    // kit's own ending (download mode, which keeps the log); otherwise a reset, which starts the firmware.
    if app::started_by_rom() {
        return code;
    }
    if end_download {
        log!("sloppy: done (", code, "), to download mode (end=download)");
        hw::end_in_download();
    }
    log!("sloppy: done (", code, "), resetting");
    app::guard(false);
    sync_cpu();
    hal_reset()
}
