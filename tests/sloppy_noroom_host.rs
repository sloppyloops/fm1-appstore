// SPDX-License-Identifier: MIT
//! No room: which catalog firmwares leave the picker no slot, as the unit decides it (relocate::plan
//! over each signed manifest's writes, with the catalog's own picker copy in slot A, then in slot B), against the
//! index's flag bit 2 (FLAG_NO_PICKER_ROOM, set by sloppy_catalog.py picker_slot). A firmware the unit would
//! answer NoRoom for whose index entry lacks the flag would erase SloppyLoops with no warning in the list: that
//! fails (exit 1). A flagged firmware the unit keeps the picker next to (the flag is the whole-slot, either-slot
//! test, plan the copy's own size) is listed, not failed: the list then warns where the install would not remove it.
//!
//!   sloppy_noroom_host SERVE_DIR
//!
//! Prints one line a firmware with a flag or a NoRoom, then a summary.
#![allow(clippy::all)]
#[allow(dead_code)]
#[path = "../apps/sloppy/catalog.rs"]
mod catalog;
#[allow(dead_code)]
#[path = "../apps/sloppy/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../apps/sloppy/http.rs"]
mod http;
#[allow(dead_code)]
#[path = "../apps/sloppy/history.rs"]
mod history;
#[allow(dead_code)]
#[path = "../apps/sloppy/install.rs"]
mod install;
#[allow(dead_code)]
#[path = "../apps/sloppy/relocate.rs"]
mod relocate;
#[allow(dead_code)]
#[path = "../apps/sloppy/sha256.rs"]
mod sha256;
#[allow(dead_code)]
#[path = "../apps/sloppy/sig.rs"]
mod sig;

use catalog::{FOOTPRINT_MOST, EXTENTS_MOST, Index, Manifest, SECTOR};

struct Mem(Vec<u8>);

impl install::Nor for Mem {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        buf.copy_from_slice(&self.0[at as usize..at as usize + buf.len()]);
        true
    }
    fn erase(&mut self, _: u32) -> bool {
        false
    }
    fn program(&mut self, _: u32, _: &[u8]) -> bool {
        false
    }
}

const FLAG_NO_PICKER_ROOM: u32 = 4;

fn plan_word(p: &relocate::Plan) -> String {
    match p {
        relocate::Plan::NotStored => "not-stored".into(),
        relocate::Plan::Stay(s) => format!("stay-{}", "AB".as_bytes()[*s] as char),
        relocate::Plan::Move { from, to } => format!("move-{}{}", "AB".as_bytes()[*from] as char, "AB".as_bytes()[*to] as char),
        relocate::Plan::NoRoom(s) => format!("NOROOM-{}", "AB".as_bytes()[*s] as char),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let serve = a.get(1).expect("sloppy_noroom_host SERVE_DIR");
    let picker = std::fs::read(format!("{serve}/picker-fm1.bin")).expect("picker-fm1.bin");
    // A unit with the catalog's picker in slot s, nothing else.
    let unit = |s: usize| {
        let mut f = vec![0xFFu8; 0x10_0000];
        let at = relocate::SLOTS[s] as usize;
        f[at..at + picker.len()].copy_from_slice(&picker);
        Mem(f)
    };
    let mut buf = [0u8; SECTOR];
    for s in 0..2 {
        let mut u = unit(s);
        assert!(relocate::active(&mut u, &mut buf) == Some(s), "the catalog's picker-fm1.bin does not check as a copy in slot {s}");
    }
    let (mut total, mut flagged, mut noroom, mut missing, mut extra, mut rule_differs) = (0, 0, 0, 0, 0, 0);
    let mut seen = std::collections::BTreeSet::new();
    for p in 0.. {
        let Ok(file) = std::fs::read(format!("{serve}/index-p{p}.sig")) else { break };
        let body = catalog::open(&file, sig::keys(), sig::verify).ok().expect("index page signature");
        let ix = Index::parse(body).ok().expect("index page");
        for i in 0..ix.count {
            let e = ix.entry(i);
            let id = String::from_utf8_lossy(e.id).to_string();
            if !seen.insert(id.clone()) {
                continue;
            }
            total += 1;
            let man = std::fs::read(format!("{serve}/{id}.man")).expect("manifest");
            let m = catalog::open(&man, sig::keys(), sig::verify).and_then(Manifest::parse).ok().expect("manifest checks");
            let mut w = [(0u32, 0u32); FOOTPRINT_MOST + EXTENTS_MOST + 1];
            let n = m.writes(&mut w);
            let plans: Vec<relocate::Plan> = (0..2).map(|s| relocate::plan(&mut unit(s), &w[..n], &mut buf)).collect();
            let unit_noroom = plans.iter().any(|p| matches!(p, relocate::Plan::NoRoom(_)));
            let flag = e.flags & FLAG_NO_PICKER_ROOM != 0;
            // sloppy_catalog.py picker_slot (what build_full.py sets the flag from): a whole slot, either one, clear of
            // the writes and of OFF_LIMITS.
            let catalog_rule = !relocate::SLOTS.iter().any(|&s| {
                !relocate::overlaps(s, relocate::SLOT_SIZE, &w[..n]) && !relocate::overlaps(s, relocate::SLOT_SIZE, &[relocate::OFF_LIMITS])
            });
            if catalog_rule != unit_noroom {
                rule_differs += 1;
                println!("{id:<32} RULE DIFFERS: catalog picker_slot None {catalog_rule}, unit NoRoom {unit_noroom}");
            }
            flagged += flag as u32;
            noroom += unit_noroom as u32;
            if unit_noroom && !flag {
                missing += 1;
            }
            if flag && !unit_noroom {
                extra += 1;
            }
            if flag || unit_noroom {
                let ranges: Vec<String> = w[..n].iter().map(|(a, b)| format!("{a:#x}+{b:#x}")).collect();
                println!("{id:<32} flag {} plan(A) {} plan(B) {} footprint {} writes {}", flag as u8, plan_word(&plans[0]),
                    plan_word(&plans[1]), if m.footprint_known { "known" } else { "UNKNOWN(all VM)" }, ranges.join(","));
            }
        }
    }
    println!("noroom: {total} firmwares, flag bit 2 on {flagged}, unit plan NoRoom (picker in A or B) {noroom}, \
              NoRoom without the flag {missing}, flag without a NoRoom {extra}, \
              catalog rule (picker_slot) differs from the unit's plan {rule_differs}");
    std::process::exit(if missing > 0 || total == 0 { 1 } else { 0 })
}
