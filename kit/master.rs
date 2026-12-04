// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Leo Kuroshita (@kurogedelic), Hügelton Instruments
// Copyright (C) 2026 Charles Vestal (conversions in steps: fm1-velocity)
//! The FM-1's MASTER pot, read by the SARADC (PB6, channel 4, 10 bits), polled: adapted from felucca-bsp's
//! boards/fm1/fm1_adc.h (MPL-2.0). As there, one conversion is started and taken at the next look, never waited for:
//! kit::keys::poll takes the last and starts the next, so the pot is read about once a scan. PB6 is made an analog
//! input with no pulls; PB1 (the battery divider: held low 8 s, it resets the chip) is never touched.
//!
//! felucca-bsp clears bit 14 of 0x11900 (the radio's analog block) before a conversion when it finds it set; the
//! picker's radio driver (apps/wifi/bsp/fm1_ble_rf.rs) keeps that bit as found, so here it is cleared only for the
//! start of the conversion and put back at once.
use crate::Global;
use crate::hw::{Reg, bit, gpio};

const CON: Reg = Reg::at::<0x13100>();
const RES: Reg = Reg::at::<0x13104>();
const WLA_CON0: Reg = Reg::at::<0x11900>();
const CH_MASTER: u32 = 4;
/// felucca-bsp's FM1_ADC_CON_SDK: divider 6, start delay 15 (the SDK's clock settings).
const CON_SDK: u32 = 6 | 8 | 15 << 12;
/// Looks without a result before a conversion is given up and started again.
const PATIENCE: u8 = 20;

struct State {
    on: bool,
    busy: bool,
    waited: u8,
    value: Option<u16>,
    timeouts: u32,
}

static STATE: Global<State> = Global::new(State { on: false, busy: false, waited: 0, value: None, timeouts: 0 });

/// From now on, read the pot (FM-1 only: kit::keys::poll does it). PB6 an analog input.
pub fn enable() {
    let m = bit(6);
    gpio(1, 0xc).clear(m);
    gpio(1, 0x10).clear(m);
    gpio(1, 0x14).clear(m);
    gpio(1, 8).set(m);
    // Safety: one core, polled.
    unsafe { STATE.get() }.on = true;
}

fn start() {
    CON.write(0);
    let wla = WLA_CON0.read();
    if wla & bit(14) != 0 {
        WLA_CON0.write(wla & !bit(14));
    }
    CON.write((CON_SDK & 0xf00f) | 0x40 | CH_MASTER << 8);
    CON.set(0x10);
    CON.set(0x40);
    if wla & bit(14) != 0 {
        WLA_CON0.set(bit(14));
    }
}

/// For the scan: the last conversion taken, if done, and the next one started.
pub(crate) fn step() {
    // Safety: one core, polled.
    let s = unsafe { STATE.get() };
    if !s.on {
        return;
    }
    if s.busy {
        if CON.read() & 0x80 == 0 {
            s.waited += 1;
            if s.waited < PATIENCE {
                return;
            }
            s.timeouts += 1;
        } else {
            s.value = Some((RES.read() & 0x3ff) as u16);
        }
        CON.write(0x40);
        CON.write(0);
    }
    start();
    s.busy = true;
    s.waited = 0;
}

/// The pot's last reading, 0..=1023 (None: none yet).
pub fn value() -> Option<u16> {
    // Safety: read only.
    unsafe { STATE.get() }.value
}

/// Conversions given up on, for the log.
pub fn timeouts() -> u32 {
    unsafe { STATE.get() }.timeouts
}

/// Stops reading (a conversion under way is let go).
pub fn disable() {
    let s = unsafe { STATE.get() };
    if s.on {
        CON.write(0x40);
        CON.write(0);
        s.on = false;
        s.busy = false;
    }
}
