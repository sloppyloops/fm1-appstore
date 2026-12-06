// SPDX-License-Identifier: MIT
//! The picker's demo recording: apps/sloppy/picker.rs itself (its settings, joining, the catalog, every screen and key,
//! installing), on a simulated FM-1 (`hw` below) instead of the unit's (main.rs `hw`): a model clock, keys from a
//! script, the screen captured at every send, smoltcp (netstack.rs, http.rs) to an HTTP server serving a real catalog
//! over a link with the unit's measured speed, and a flash in memory holding SLOOP and the picker.
//!
//!   sloppy_demo_host SERVE_DIR SCRIPT OUT_DIR [PICKER_SFX]
//!
//! OUT_DIR/frames/NNNNN.ppm (240 x 240: what the unit would show from then on), OUT_DIR/frames.txt ("file t_ms"),
//! OUT_DIR/events.txt ("t_ms preview_start ID", "t_ms preview_stop ID", "t_ms reset") and OUT_DIR/log.txt (the
//! picker's own log, as on the unit). tools/sloppy_demo.py makes PNGs and JSON of them.
//!
//! What differs from the unit, all in `hw` here: the radio (joining takes the measured 3 s; frames pass over a queue
//! at 650 KB/s with 3 ms each way), the flash chip (in memory: 45 ms an erase, 12 ms a program, 1 ms a read), the
//! screen (captured; 18 ms a send), the keys (the script's, when picker.rs scans them), and the sound out: the preview
//! (preview.rs and minimp3 themselves) fills half buffers as the DAC frees them in model time (decoding takes none),
//! and what it filled is kept, OUT_DIR/preview-ID.raw (i32 stereo frames, as the DAC gets them), with an event for the
//! soundtrack. While each plays, the directory and smoltcp's TCP buffers must stay as they were (checked at its end).
//! Time is the model's, and the script can run it faster (`speed X`), for the frames' times only.
#![allow(clippy::all)]
#[allow(dead_code)]
#[path = "../apps/sloppy/catalog.rs"]
mod catalog;
#[allow(dead_code)]
#[path = "../apps/sloppy/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../apps/sloppy/dir.rs"]
mod dir;
#[allow(dead_code)]
#[path = "../apps/sloppy/history.rs"]
mod history;
#[allow(dead_code)]
#[path = "../apps/sloppy/http.rs"]
mod http;
#[allow(dead_code)]
#[path = "../apps/sloppy/install.rs"]
mod install;
#[allow(dead_code)]
#[path = "../apps/sloppy/keyscript.rs"]
mod keyscript;
#[allow(dead_code)]
#[path = "../apps/sloppy/netstack.rs"]
mod netstack;
#[allow(dead_code)]
#[path = "../apps/sloppy/lights.rs"]
mod lights;

#[path = "../apps/sloppy/volume.rs"]
mod volume;

#[path = "../apps/sloppy/picker.rs"]
mod picker;
#[allow(dead_code)]
#[path = "../apps/sloppy/relocate.rs"]
mod relocate;
#[allow(dead_code)]
#[path = "../apps/sloppy/seam.rs"]
mod seam;
#[allow(dead_code)]
#[path = "../apps/sloppy/selfinstall.rs"]
mod selfinstall;
#[allow(dead_code)]
#[path = "../apps/sloppy/rollout.rs"]
mod rollout;
#[allow(dead_code)]
#[path = "../apps/sloppy/screens.rs"]
mod screens;
#[allow(dead_code)]
#[path = "../apps/sloppy/sha256.rs"]
mod sha256;
#[allow(dead_code)]
#[path = "../apps/sloppy/sig.rs"]
mod sig;
#[allow(dead_code)]
#[path = "../apps/sloppy/thumb.rs"]
mod thumb;

#[path = "../apps/sloppy/why.rs"]
mod why;

#[path = "../apps/sloppy/wire.rs"]
#[allow(dead_code)]
mod wire;

#[path = "../apps/wifi/frames.rs"]
#[allow(dead_code)]
mod frames;

#[path = "../apps/wifi/network.rs"]
#[allow(dead_code)]
mod network;
#[allow(dead_code, clippy::all)]
#[path = "../apps/mp3/minimp3.rs"]
mod minimp3;
#[allow(dead_code)]
#[path = "../apps/sloppy/preview.rs"]
mod preview;

/// The install build's: it writes (into the simulated flash).
const DRY: bool = false;
/// Sound previews: as the build (sloppy_demo_host without, sloppy_demo_audio_host with --cfg sloppy_audio).
const AUDIO: bool = cfg!(sloppy_audio);

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet, SocketStorage};
use smoltcp::phy::{Device, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

const STA: [u8; 6] = [0x02, 0x46, 0x4D, 0x31, 0x00, 0x01];
const SERVER_MAC: [u8; 6] = [0x02, 0x53, 0x52, 0x56, 0x00, 0x01];
const STA_IP: [u8; 4] = [192, 168, 4, 20];
const SERVER_IP: [u8; 4] = [192, 168, 4, 1];
/// The unit's measured HTTP throughput, bytes a millisecond; and each way's delay.
const BYTES_PER_MS: i64 = 650;
const ONE_WAY_US: i64 = 3_000;

fn leak<T>(v: Vec<T>) -> &'static mut [T] {
    Box::leak(v.into_boxed_slice())
}

// ---- the catalog's server: smoltcp, HTTP/1.1 with keep-alive on 8080, DNS on 53 ----

#[derive(Default)]
struct QDev {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}

struct QRx(Vec<u8>);
struct QTx<'a>(&'a mut VecDeque<Vec<u8>>);

impl smoltcp::phy::RxToken for QRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl smoltcp::phy::TxToken for QTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0u8; len];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}

impl Device for QDev {
    type RxToken<'a> = QRx;
    type TxToken<'a> = QTx<'a>;
    fn receive(&mut self, _: Instant) -> Option<(QRx, QTx<'_>)> {
        let f = self.rx.pop_front()?;
        Some((QRx(f), QTx(&mut self.tx)))
    }
    fn transmit(&mut self, _: Instant) -> Option<QTx<'_>> {
        Some(QTx(&mut self.tx))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c
    }
}

#[derive(Default)]
struct Conn {
    req: Vec<u8>,
    resp: Vec<u8>,
    sent: usize,
    answered: bool,
    keep: bool,
}

struct Server {
    iface: Interface,
    sockets: SocketSet<'static>,
    dev: QDev,
    tcp: Vec<(SocketHandle, Conn)>,
    dns: SocketHandle,
    dir: String,
    /// Requests by path, and all of them in order: a thumbnail fetched again and again (the 2026-12-03 freeze) shows
    /// here.
    asked: HashMap<String, u32>,
    order: Vec<String>,
}

impl Server {
    fn new(dir: &str) -> Server {
        let mut dev = QDev::default();
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(SERVER_MAC)));
        cfg.random_seed = 7;
        let mut iface = Interface::new(cfg, &mut dev, Instant::from_micros(0));
        iface.update_ip_addrs(|a| {
            a.push(IpCidr::new(IpAddress::Ipv4(Ipv4Address::from(SERVER_IP)), 24)).unwrap();
        });
        let mut sockets = SocketSet::new(leak((0..8).map(|_| SocketStorage::EMPTY).collect()));
        let mut tcp = Vec::new();
        for _ in 0..4 {
            let rx = tcp::SocketBuffer::new(leak(vec![0u8; 4096]));
            let tx = tcp::SocketBuffer::new(leak(vec![0u8; 16384]));
            tcp.push((sockets.add(tcp::Socket::new(rx, tx)), Conn::default()));
        }
        let udp_rx = udp::PacketBuffer::new(leak((0..4).map(|_| udp::PacketMetadata::EMPTY).collect()), leak(vec![0u8; 2048]));
        let udp_tx = udp::PacketBuffer::new(leak((0..4).map(|_| udp::PacketMetadata::EMPTY).collect()), leak(vec![0u8; 2048]));
        let mut d = udp::Socket::new(udp_rx, udp_tx);
        d.bind(53).unwrap();
        let dns = sockets.add(d);
        Server { iface, sockets, dev, tcp, dns, dir: dir.to_string(), asked: HashMap::new(), order: Vec::new() }
    }

    fn respond(&mut self, path: &str) -> Vec<u8> {
        *self.asked.entry(path.to_string()).or_insert(0) += 1;
        self.order.push(path.to_string());
        if path.starts_with("/pwa/d.txt") {
            return b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        let name = path.trim_start_matches("/cat/");
        // SLOPPY_DEMO_PORTAL=html:N or 302:N: the first N requests meet a WiFi's sign-in page instead (its HTML, or a
        // redirect to it), as a hotel's network before anyone has signed in.
        if let Some((how, n)) = std::env::var("SLOPPY_DEMO_PORTAL").ok().and_then(|v| v.split_once(':').map(|(a, b)| (a.to_string(), b.parse::<usize>().unwrap_or(0)))) {
            if self.order.len() <= n {
                return if how == "302" {
                    b"HTTP/1.1 302 Found\r\nLocation: http://login.example/\r\nContent-Length: 0\r\n\r\n".to_vec()
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 39\r\n\r\n\n<html><body>Sign in here</body></html>".to_vec()
                };
            }
        }
        // SLOPPY_DEMO_FAIL=a.qoi,b.qoi: each of these fails its first two requests (a server error), as a network
        // that drops one: the picker must ask again by itself.
        // SLOPPY_DEMO_DOWN=picker-fm1: every request for a file whose name has this in it gets no answer at all (the
        // connection closed with nothing), as a network that drops between the catalog and the picker's keep.
        if std::env::var("SLOPPY_DEMO_DOWN").is_ok_and(|d| !d.is_empty() && name.contains(d.as_str())) {
            return Vec::new();
        }
        let fail = std::env::var("SLOPPY_DEMO_FAIL").unwrap_or_default();
        if fail.split(',').any(|f| f == name) && self.asked[path] <= 2 {
            return b"HTTP/1.1 503 Busy\r\nContent-Length: 4\r\n\r\nbusy".to_vec();
        }
        match std::fs::read(format!("{}/{name}", self.dir)) {
            Ok(b) if !name.contains('/') && !name.starts_with('.') => {
                let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len()).into_bytes();
                r.extend_from_slice(&b);
                r
            }
            _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nnot found".to_vec(),
        }
    }

    fn dns_answer(q: &[u8]) -> Option<Vec<u8>> {
        let mut at = 12;
        while at < q.len() && q[at] != 0 {
            at += 1 + q[at] as usize;
        }
        let question = q.get(12..at + 5)?;
        let mut r = Vec::new();
        r.extend_from_slice(&q[0..2]);
        r.extend_from_slice(&[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        r.extend_from_slice(question);
        r.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        r.extend_from_slice(&SERVER_IP);
        Some(r)
    }

    fn poll(&mut self, now_us: i64) {
        let now = Instant::from_micros(now_us);
        self.iface.poll(now, &mut self.dev, &mut self.sockets);
        for i in 0..self.tcp.len() {
            let (h, _) = self.tcp[i];
            let s = self.sockets.get_mut::<tcp::Socket>(h);
            if !s.is_open() {
                s.listen(8080).unwrap();
                self.tcp[i].1 = Conn::default();
                continue;
            }
            if s.can_recv() {
                let c = &mut self.tcp[i].1;
                s.recv(|b| {
                    c.req.extend_from_slice(b);
                    (b.len(), ())
                })
                .unwrap();
            }
            let c = &self.tcp[i].1;
            if !c.answered && c.req.windows(4).any(|w| w == b"\r\n\r\n") {
                let text = String::from_utf8_lossy(&c.req).to_string();
                let path = text.lines().next().unwrap_or("").split(' ').nth(1).unwrap_or("/").to_string();
                let resp = self.respond(&path);
                let keep = text.to_ascii_lowercase().contains("connection: keep-alive");
                let c = &mut self.tcp[i].1;
                (c.resp, c.answered, c.keep) = (resp, true, keep);
            }
            let s = self.sockets.get_mut::<tcp::Socket>(h);
            let c = &mut self.tcp[i].1;
            if c.answered && c.sent < c.resp.len() && s.can_send() {
                c.sent += s.send_slice(&c.resp[c.sent..]).unwrap();
            }
            if c.answered && c.sent == c.resp.len() && s.send_queue() == 0 && s.may_send() {
                if c.keep {
                    let end = c.req.windows(4).position(|w| w == b"\r\n\r\n").map_or(c.req.len(), |p| p + 4);
                    let rest = c.req[end..].to_vec();
                    *c = Conn { req: rest, ..Conn::default() };
                } else {
                    s.close();
                }
            }
        }
        let d = self.sockets.get_mut::<udp::Socket>(self.dns);
        while let Ok((q, meta)) = d.recv() {
            let (q, ep) = (q.to_vec(), meta.endpoint);
            if let Some(a) = Server::dns_answer(&q) {
                d.send_slice(&a, ep).unwrap();
            }
        }
        self.iface.poll(now, &mut self.dev, &mut self.sockets);
    }
}

// ---- the simulated unit ----

/// A key or knob from the script, and the model time it's due.
#[derive(Clone)]
enum Act {
    Wait(f64),
    Turn(usize, i8),
    Press(u32),
    Hold(u32, f64),
    Piano(u32),
    Speed(f64),
}

struct Unit {
    /// Every erase and program: (model ms, 'E'/'P', address), for SLOPPY_DEMO_FLASH_OUT's ops file.
    ops: Vec<(i64, char, u32)>,
    /// Model time (us); the video's time (ms), which `speed` runs faster.
    now_us: i64,
    video_ms: f64,
    speed: f64,
    out: String,
    frames: Vec<(String, u64)>,
    events: Vec<String>,
    script: VecDeque<Act>,
    /// When the next scripted key is due (model us), the first counted from the picker's first scan.
    due_us: Option<i64>,
    /// A button held until this (model us).
    held: Option<(u32, i64)>,
    flash: Vec<u8>,
    server: Server,
    /// Frames on their way: (when they arrive, frame).
    to_unit: VecDeque<(i64, Vec<u8>)>,
    to_server: VecDeque<(i64, Vec<u8>)>,
    /// When the server's last frame reaches the unit (frames queue behind each other at the link's speed).
    wire_free_us: i64,
    /// The previews by their SHA-256, to name the one playing.
    previews: HashMap<[u8; 32], String>,
    playing: Option<String>,
    /// Each preview's sound as the DAC got it (i32 stereo frames), and what its end found: (id, frames, halves the DAC
    /// played again unfilled, directory and TCP buffers as at its start).
    played: Vec<(String, Vec<i32>)>,
    preview_checks: Vec<(String, usize, u64, bool)>,
    /// A test build's key script (keys= in the settings: the script file's first line `keys: ...`), run as the unit
    /// runs it (keyscript.rs), and what it holds and has turned.
    ks: Option<keyscript::Script<'static>>,
    forced: (u32, u32),
    /// What the last scan saw held (hw::pending is a press not yet scanned, as kit::keys::pending on the unit).
    scanned: (u32, u32),
    turns: [i16; 7],
    ks_done_at: Option<i64>,
}

thread_local! {
    static UNIT: RefCell<Option<Unit>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Unit) -> R) -> R {
    UNIT.with(|u| f(u.borrow_mut().as_mut().expect("the unit")))
}

impl Unit {
    /// SLOPPY_DEMO_CUT=N: the power goes before the flash operation numbered N (0 = the first erase or program): the
    /// flash as the N operations before it left it (FLASH_OUT), for a power-cut sweep over everything a run writes.
    fn cut_before_op(&mut self) {
        if std::env::var("SLOPPY_DEMO_CUT").ok().and_then(|c| c.parse::<usize>().ok()) == Some(self.ops.len()) {
            println!("power cut before flash operation {}", self.ops.len());
            finish(self, "power cut");
        }
    }

    /// Model time passing: the world runs (the server, frames in flight), and the video's clock with it.
    fn pass(&mut self, us: i64) {
        let end = self.now_us + us;
        while self.now_us < end {
            let step = (end - self.now_us).min(500);
            self.now_us += step;
            self.video_ms += step as f64 / 1000.0 / self.speed;
            self.world();
        }
    }

    fn world(&mut self) {
        while self.to_server.front().is_some_and(|f| f.0 <= self.now_us) {
            let (_, f) = self.to_server.pop_front().unwrap();
            self.server.dev.rx.push_back(f);
        }
        self.server.poll(self.now_us);
        while let Some(f) = self.server.dev.tx.pop_front() {
            let start = self.wire_free_us.max(self.now_us);
            self.wire_free_us = start + f.len() as i64 * 1000 / BYTES_PER_MS;
            self.to_unit.push_back((self.wire_free_us + ONE_WAY_US, f));
        }
    }

    /// A frame, sent in `us` (a whole screen over SPI: 18 ms).
    fn frame(&mut self, c: &mut kit::canvas::Canvas, us: i64) {
        let name = format!("{:05}.ppm", self.frames.len());
        let mut out = b"P6 240 240 255\n".to_vec();
        for row in &c.fb {
            for &p in row {
                out.extend_from_slice(&[((p >> 11) << 3) as u8, (((p >> 5) & 63) << 2) as u8, ((p & 31) << 3) as u8]);
            }
        }
        std::fs::write(format!("{}/frames/{name}", self.out), out).expect("a frame");
        self.frames.push((name, self.video_ms as u64));
        self.pass(us);
    }

    fn event(&mut self, what: String) {
        self.events.push(format!("{} {what}", self.video_ms as u64));
    }
}

/// What picker.rs uses of the unit (main.rs `hw` on the FM-1).
mod hw {
    use super::*;
    pub use kit::log;
    use kit::keys::{self, Keys};

    pub const DIR_BYTES: usize = 46 * 1024;

    pub fn ms() -> u32 {
        with(|u| (u.now_us / 1000) as u32)
    }

    pub fn hal_delay_us(us: u32) {
        with(|u| u.pass(i64::from(us)));
    }

    pub fn feed() {}

    /// The MASTER pot, all the way up (main.rs reads kit/master.rs).
    pub fn master() -> Option<u16> {
        Some(1023)
    }

    pub fn poll() {
        with(|u| ks_tick(u));
    }

    pub fn home_painted() {
        with(|u| {
            let now = (u.now_us / 1000) as u32;
            if let Some(ks) = u.ks.as_mut() {
                ks.event(keyscript::Gate::Home, now);
            }
        });
    }

    pub fn idle() {
        with(|u| {
            let now = (u.now_us / 1000) as u32;
            if let Some(ks) = u.ks.as_mut() {
                ks.event(keyscript::Gate::Idle, now);
            }
        });
    }

    /// A test build's key script, as main.rs `hw::script`.
    pub fn script(text: &[u8]) {
        let text: &'static [u8] = leak(text.to_vec());
        with(|u| u.ks = Some(keyscript::Script::new(text)));
        println!("keys: a script, {} B", text.len());
    }

    /// The script's next event, as main.rs `script_tick` (into what the keys hold and the encoders have turned).
    fn ks_tick(u: &mut super::Unit) {
        let now = (u.now_us / 1000) as u32;
        let Some(ks) = u.ks.as_mut() else { return };
        match ks.tick(now) {
            Some((keyscript::Ev::Hold(b, p), item)) => {
                u.forced = (b, p);
                if !item.is_empty() {
                    println!("keys @{now}: {}", String::from_utf8_lossy(item));
                }
            }
            Some((keyscript::Ev::Turn(e, n), item)) => {
                u.turns[e] += n;
                println!("keys @{now}: {}", String::from_utf8_lossy(item));
            }
            None => {}
        }
        if ks.done && u.ks_done_at.is_none() {
            u.ks_done_at = Some(u.now_us);
        }
    }

    pub fn keep_summary(_: &[u8]) {}

    /// Whether the script's next key is due (a thumbnail's download stops for it, as for a real one).
    /// Any input waiting. SLOPPY_DEMO_NOISE=1: as a unit whose KNOB 1 always has a detent waiting (contact noise on an
    /// encoder the store doesn't use): it must hold back nothing the store does (hw::waiting).
    pub fn pending() -> bool {
        waiting() || std::env::var_os("SLOPPY_DEMO_NOISE").is_some()
    }

    /// Input the store's screens act on waiting (main.rs: a press, SELECT, ALGO, PRESET).
    pub fn waiting() -> bool {
        if with(|u| u.ks.is_some()) {
            return with(|u| u.forced.0 & !u.scanned.0 != 0 || u.forced.1 & !u.scanned.1 != 0 || u.turns.iter().any(|&t| t != 0));
        }
        with(|u| u.due_us.is_some_and(|d| u.now_us >= d) && u.script.front().is_some_and(|a| !matches!(a, Act::Wait(_) | Act::Speed(_))))
    }

    /// The keys: the script's next one, once its wait is over (counted from the last; the first from the first scan).
    pub fn scan(k: &mut Keys) -> Option<u32> {
        let mut fired = None;
        k.buttons_pressed = 0;
        k.piano_pressed = 0;
        k.turned = [0; keys::ENCODERS];
        // A test build's key script: the keys it holds, edges as kit/keys.rs makes them, and its detents.
        let scripted = with(|u| {
            if u.ks.is_none() {
                return false;
            }
            u.pass(200);
            ks_tick(u);
            let (b, p) = u.forced;
            u.scanned = (b, p);
            k.buttons_pressed = b & !k.buttons;
            k.piano_pressed = p & !k.piano;
            (k.buttons, k.piano) = (b, p);
            for (t, n) in k.turned.iter_mut().zip(u.turns.iter_mut()) {
                *t = core::mem::take(n) as i8;
            }
            if k.buttons_pressed != 0 || k.piano_pressed != 0 || k.turned.iter().any(|&t| t != 0) {
                fired = Some((u.now_us / 1000) as u32);
            }
            // Two minutes after the script's end with nothing ending the picker: stuck (the unit would be too).
            if u.ks_done_at.is_some_and(|t| u.now_us - t > 120_000_000) {
                finish(u, "STUCK: two minutes after the script, the picker still runs");
            }
            if u.now_us > 900_000_000 {
                finish(u, "STUCK: 15 minutes");
            }
            true
        });
        if scripted {
            return fired;
        }
        with(|u| {
            // A scan takes a little time on the unit too.
            u.pass(200);
            if let Some((b, until)) = u.held {
                if u.now_us >= until {
                    k.buttons &= !b;
                    u.held = None;
                }
            }
            let now = u.now_us;
            let due = *u.due_us.get_or_insert(now);
            if now < due {
                return;
            }
            let ms_now = (now / 1000) as u32;
            let Some(a) = u.script.pop_front() else {
                if u.held.is_none() {
                    // The script is done and nothing more happens: the recording ends.
                    finish(u, "script done");
                }
                return;
            };
            if !matches!(a, Act::Wait(_) | Act::Speed(_)) {
                fired = Some(ms_now);
            }
            match a {
                Act::Wait(ms) => u.due_us = Some(now + (ms * 1000.0) as i64),
                Act::Turn(enc, d) => k.turned[enc] = d,
                Act::Press(b) => k.buttons_pressed = b,
                Act::Hold(b, speed) => {
                    k.buttons |= b;
                    k.buttons_pressed = b;
                    u.held = Some((b, now + 1_300_000));
                    // The install that follows, `speed` times faster in the video (back to 1 at the reset).
                    u.speed = speed;
                }
                Act::Piano(bits) => k.piano_pressed = bits,
                Act::Speed(s) => u.speed = s,
            }
        });
        fired
    }

    pub fn send(c: &mut kit::canvas::Canvas) {
        // A small part (a page's sound strip) costs its share of a whole screen's 18 ms.
        let px = c.marked_pixels();
        let us = if px != 0 && px < 240 * 240 / 8 { i64::from(18_000 * px / (240 * 240)).max(300) } else { 18_000 };
        with(|u| u.frame(c, us));
        c.forget();
    }

    pub fn show(c: &mut kit::canvas::Canvas) {
        send(c);
    }

    pub fn high_thumbs() -> usize {
        static ROOM: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *ROOM.get_or_init(|| leak(vec![0u8; 4 * 4096]).as_mut_ptr() as usize)
    }

    pub fn dir_buf() -> &'static mut [u8] {
        let d = leak(vec![0u8; DIR_BYTES]);
        let _ = super::DIR_AT.set((d.as_ptr() as usize, d.len()));
        d
    }

    /// The DAC's half buffer: 640 frames at 24 MHz / 544 (us).
    const HALF_US: f64 = preview::HALF_FRAMES as f64 * kit::audio::RATE_DEN as f64 / 24.0;

    /// The sound out, in model time: a half comes free every HALF_US from the start (both silent first, as
    /// kit::audio::start_in leaves them); what's filled is kept for OUT_DIR/preview-ID.raw.
    pub struct Sound {
        start_us: i64,
        given: u64,
        late: u64,
        half: Vec<i32>,
        frames: Vec<i32>,
        id: String,
        before: u64,
    }

    pub fn sound(clip: &[u8]) -> Option<Sound> {
        let sha = sha256::sha256(clip);
        with(|u| {
            let id = u.previews.get(&sha).cloned().unwrap_or_else(|| "unknown".to_string());
            u.event(format!("preview_start {id}"));
            u.playing = Some(id.clone());
            Some(Sound { start_us: u.now_us, given: 0, late: 0, half: vec![0; 2 * preview::HALF_FRAMES], frames: vec![], id, before: super::kept_hash() })
        })
    }

    impl Sound {
        pub fn free_half(&mut self) -> Option<usize> {
            let done = with(|u| ((u.now_us - self.start_us) as f64 / HALF_US) as u64);
            if done <= self.given {
                return None;
            }
            // The DAC has played the other half again meanwhile: a glitch on the unit.
            self.late += done - self.given - 1;
            self.given = done;
            Some((done % 2) as usize)
        }

        pub fn half(&mut self, _which: usize) -> &mut [i32] {
            &mut self.half
        }

        pub fn filled(&mut self) {
            self.frames.extend_from_slice(&self.half);
        }
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            let same = super::kept_hash() == self.before;
            let frames = core::mem::take(&mut self.frames);
            with(|u| {
                let id = u.playing.take().unwrap_or_default();
                u.event(format!("preview_stop {id}"));
                u.preview_checks.push((self.id.clone(), frames.len() / 2, self.late, same));
                u.played.push((self.id.clone(), frames));
            });
        }
    }

    /// A newer unit: the UC25HQ80, chip key 0x980F.
    pub fn flash() -> Option<(u32, u16)> {
        Some((catalog::JEDEC_UC25HQ80, 0x980F))
    }

    /// Joining takes what it does on the unit (about 3 s). SLOPPY_DEMO_JOIN=4,13,0: the first joins fail with these
    /// why.rs codes (0: joins), in turn; then every one joins.
    pub fn join(ssid: &[u8], password: &[u8], step: &mut dyn FnMut(u8)) -> (Result<(Link, netstack::Lease, u64), why::Why>, why::Heard) {
        static JOINS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = JOINS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for s in 0..network::STEPS {
            step(s);
        }
        hal_delay_us(3_000_000);
        println!("join {n}: {:?} with a {}-byte password", String::from_utf8_lossy(ssid), password.len());
        let code = std::env::var("SLOPPY_DEMO_JOIN").unwrap_or_default().split(',').nth(n).and_then(|c| c.trim().parse::<u8>().ok()).unwrap_or(0);
        let heard = why::Heard { rssi: -52, channel: 6, step: network::STEPS, refused: (0, 0) };
        if (1..=why::Why::BadList as u8).contains(&code) {
            // Safety: Why is repr(u8) and every value up to BadList is one of it.
            return (Err(unsafe { core::mem::transmute::<u8, why::Why>(code) }), heard);
        }
        let ip = |a: [u8; 4]| u32::from_be_bytes(a);
        (Ok((Link, netstack::Lease { mac: STA, ip: ip(STA_IP), netmask: 0xFFFF_FF00, gateway: ip(SERVER_IP), dns: ip(SERVER_IP) }, 77)), heard)
    }

    pub fn radio_off(_: &mut Link) {}

    /// USB: SLOPPY_DEMO_USB=PORT connects to a page's stand-in on 127.0.0.1:PORT (tools/sloppy_wifi_usb.py's test),
    /// raw MIDI bytes both ways (whole F0..F7 messages), as the unit's USB-MIDI carries them. While it's there, a
    /// look for a message that finds none waits 2 ms of real time (the model's 10 ms poll), so the page keeps up.
    struct UsbPipe {
        s: std::net::TcpStream,
        got: Vec<u8>,
    }

    fn usb_pipe<R>(f: impl FnOnce(&mut UsbPipe) -> R) -> Option<R> {
        use std::sync::{Mutex, OnceLock};
        static PIPE: OnceLock<Option<Mutex<UsbPipe>>> = OnceLock::new();
        let p = PIPE.get_or_init(|| {
            let port = std::env::var("SLOPPY_DEMO_USB").ok()?;
            let s = std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().ok()?)).ok()?;
            s.set_nonblocking(true).ok()?;
            println!("usb: a page on port {port}");
            Some(Mutex::new(UsbPipe { s, got: vec![] }))
        });
        p.as_ref().map(|m| f(&mut m.lock().unwrap()))
    }

    fn usb_read(p: &mut UsbPipe) {
        use std::io::Read;
        let mut b = [0u8; 1024];
        loop {
            match p.s.read(&mut b) {
                Ok(0) => break,
                Ok(n) => p.got.extend_from_slice(&b[..n]),
                Err(_) => break,
            }
        }
    }

    /// The whole message at the front, its end's index.
    fn usb_whole(p: &UsbPipe) -> Option<(usize, usize)> {
        let s = p.got.iter().position(|&b| b == 0xF0)?;
        let e = s + p.got[s..].iter().position(|&b| b == 0xF7)?;
        Some((s, e))
    }

    pub fn usb_take(out: &mut [u8]) -> usize {
        usb_pipe(|p| {
            usb_read(p);
            let Some((s, e)) = usb_whole(p) else {
                std::thread::sleep(std::time::Duration::from_millis(2));
                return 0;
            };
            let n = (e - s - 1).min(out.len());
            out[..n].copy_from_slice(&p.got[s + 1..s + 1 + n]);
            p.got.drain(..=e);
            n
        })
        .unwrap_or(0)
    }

    pub fn usb_send(m: &[u8]) {
        use std::io::Write;
        usb_pipe(|p| {
            let _ = p.s.set_nonblocking(false);
            let _ = p.s.write_all(m);
            let _ = p.s.set_nonblocking(true);
        });
    }

    pub fn usb_waiting() -> bool {
        usb_pipe(|p| {
            usb_read(p);
            usb_whole(p).is_some()
        })
        .unwrap_or(false)
    }

    /// The networks heard: a few made up (joining takes any), strongest first as net.rs sorts them.
    pub fn scan_networks(each: &mut dyn FnMut(&[u8], u8, i8, u8)) {
        hal_delay_us(2_000_000);
        for (name, security, rssi, channel) in
            [(&b"studio"[..], network::WPA2, -48, 6), (b"Neighbours", network::WPA2, -71, 1), (b"Cafe free WiFi", network::OPEN, -80, 11), (b"Office", network::OTHER, -88, 13)]
        {
            each(name, security, rssi, channel);
        }
    }

    /// Started by the bootloader from a slot: SLOPPY_DEMO_FROM=0x9F000 (main.rs reads the retained area).
    pub fn boot_from() -> Option<u32> {
        std::env::var("SLOPPY_DEMO_FROM").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
    }

    pub fn unit_id() -> [u8; 8] {
        *b"DEMOUNIT"
    }

    /// As main.rs: a reset back into the picker (an update); the demo ends there.
    pub fn restart_picker(_: Option<&[u8; super::config::SIZE]>) -> ! {
        with(|u| {
            u.event("restart into the picker".to_string());
            println!("restart into the picker (SLPYNEXT)");
            finish(u, "restart into the picker")
        })
    }

    pub fn reset() -> ! {
        with(|u| {
            u.speed = 1.0;
            u.pass(300_000);
            u.event("reset".to_string());
            finish(u, "reset after the install")
        })
    }

    /// The link to the server: frames over the simulated air.
    pub struct Link;

    impl netstack::Link for Link {
        fn recv(&mut self, buf: &mut [u8]) -> usize {
            // As main.rs RadioLink: the preview filled from the network's wait too.
            preview::pump();
            with(|u| {
                if !u.to_unit.front().is_some_and(|f| f.0 <= u.now_us) {
                    return 0;
                }
                let (_, f) = u.to_unit.pop_front().unwrap();
                buf[..f.len()].copy_from_slice(&f);
                f.len()
            })
        }
        fn send(&mut self, frame: &[u8]) {
            with(|u| {
                let at = u.now_us + ONE_WAY_US;
                u.to_server.push_back((at, frame.to_vec()));
            });
        }
        fn now_us(&mut self) -> i64 {
            with(|u| u.now_us)
        }
        fn idle(&mut self) {
            with(|u| u.pass(100));
        }
    }

    /// The flash chip, in memory.
    pub struct Unit;

    impl install::Nor for Unit {
        fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
            with(|u| {
                buf.copy_from_slice(&u.flash[at as usize..at as usize + buf.len()]);
                u.pass(1_000 * buf.len().div_ceil(4096) as i64);
            });
            true
        }
        fn erase(&mut self, at: u32) -> bool {
            with(|u| {
                u.cut_before_op();
                u.flash[at as usize..at as usize + 4096].fill(0xFF);
                u.ops.push((u.now_us / 1000, 'E', at));
                u.pass(45_000);
            });
            true
        }
        fn program(&mut self, at: u32, data: &[u8]) -> bool {
            with(|u| {
                u.cut_before_op();
                for (m, &d) in u.flash[at as usize..].iter_mut().zip(data) {
                    *m &= d;
                }
                u.ops.push((u.now_us / 1000, 'P', at));
                u.pass(12_000);
            });
            true
        }
    }
}

/// The directory's room (hw::dir_buf) and smoltcp's storage, for the preview's check.
static DIR_AT: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
static STORAGE_AT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// A hash of what a preview must never touch: the directory's room, and smoltcp's TCP buffers.
fn kept_hash() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(&(at, n)) = DIR_AT.get() {
        // Safety: the leaked directory buffer, read while nothing writes it (one thread).
        unsafe { core::slice::from_raw_parts(at as *const u8, n) }.hash(&mut h);
    }
    if let Some(&at) = STORAGE_AT.get() {
        // Safety: the leaked storage, as above.
        let st = unsafe { &*(at as *const netstack::Storage<'static>) };
        st.tcp_rx.hash(&mut h);
        st.tcp_tx.hash(&mut h);
    }
    h.finish()
}

fn finish(u: &mut Unit, why: &str) -> ! {
    use std::io::Write;
    let mut f = std::fs::File::create(format!("{}/frames.txt", u.out)).expect("frames.txt");
    for (name, t) in &u.frames {
        writeln!(f, "{name} {t}").expect("write");
    }
    std::fs::write(format!("{}/events.txt", u.out), u.events.join("\n") + "\n").expect("events");
    // The previews: what each sent the DAC, and whether the directory and the TCP buffers stayed as they were.
    for (id, frames) in &u.played {
        let bytes: Vec<u8> = frames.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(format!("{}/preview-{id}.raw", u.out), bytes).expect("preview raw");
    }
    for (id, frames, late, same) in &u.preview_checks {
        println!("preview {id}: {frames} frames, {late} halves late, directory and TCP buffers {}", if *same { "untouched" } else { "CHANGED" });
        if !same {
            println!("FAILED: a preview changed the directory or the TCP buffers");
            std::process::exit(1);
        }
    }
    // A picker kept in a slot: does it check as the bootloader checks it, and what settings does it start with?
    struct Mem<'a>(&'a [u8]);
    impl install::Nor for Mem<'_> {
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
    let mut buf = [0u8; 4096];
    let flash = u.flash.clone();
    let mut fl = Mem(&flash);
    for (k, &base) in relocate::SLOTS.iter().enumerate() {
        // Boot v2: each copy's head as the bootloader reads it, and the boot settings beside it.
        if let Some(h) = relocate::stored(&mut fl, base) {
            println!("slot {k} head: generation {}, version {}, {}, tries used {}", h.generation, h.version,
                if h.trial { "on trial" } else { "confirmed" }, h.used);
            if let Some(at) = relocate::keep_at(base, h.size) {
                let r = &u.flash[at as usize + relocate::KEEP_BOOT..at as usize + relocate::KEEP_BOOT + relocate::BOOT_PREFS];
                if let Some(p) = relocate::Prefs::parse(r) {
                    println!("slot {k} boot settings: splash {}, early {}, failed {}", p.splash, p.early, p.failed);
                }
            }
        }
        if relocate::valid(&mut fl, base, &mut buf) {
            let n = relocate::stored_size(&mut fl, base).unwrap_or(0) as usize;
            let app = &u.flash[base as usize + 16..base as usize + 16 + n];
            let ssid = (0..app.len().saturating_sub(config::SIZE)).filter(|&at| &app[at..at + 8] == config::MAGIC)
                .find_map(|at| config::parse(&app[at..at + config::SIZE]).ok())
                .map(|c| String::from_utf8_lossy(c.ssid).to_string());
            println!("kept picker: slot {k} ({base:#x}) checks as the bootloader checks it, {n} B, settings ssid {ssid:?}");
            if let Some(at) = relocate::settings_at(base, n as u32) {
                let r = &u.flash[at as usize..at as usize + config::SIZE];
                if let Ok(c) = config::parse(r) {
                    println!("kept network beside it ({at:#x}): ssid {:?}", String::from_utf8_lossy(c.ssid));
                }
            }
        }
    }
    // Boot v2 (fm1-mboot flashapp.rs): present() = a copy's head checks (the splash and SloppyLoops in the PLAY menu);
    // load() = the copy a picker start runs (none: plain m-bootloader behaviour).
    let present = relocate::SLOTS.iter().any(|&b| relocate::stored(&mut fl, b).is_some());
    let pick = relocate::boot_pick(&mut fl, &mut buf);
    println!("boot v2: present {present}, picker start {}", pick.map_or("none".to_string(), |s| format!("slot {s}")));
    let (log, n) = kit::log::text();
    std::fs::write(format!("{}/log.txt", u.out), &log[..n]).expect("log");
    // SLOPPY_DEMO_FLASH_OUT=FILE: the flash as the picker left it (FILE), every erase and program (FILE.ops: "ms E|P addr"),
    // for a next start (SLOPPY_DEMO_FLASH_IN) and the tests that count writes.
    if let Ok(p) = std::env::var("SLOPPY_DEMO_FLASH_OUT") {
        std::fs::write(&p, &u.flash).expect("flash out");
        let ops: String = u.ops.iter().map(|(t, k, a)| format!("{t} {k} {a:#07x}\n")).collect();
        std::fs::write(format!("{p}.ops"), ops).expect("flash ops");
    }
    println!("flash ops: {} erases, {} programs", u.ops.iter().filter(|o| o.1 == 'E').count(), u.ops.iter().filter(|o| o.1 == 'P').count());
    println!("demo: {} frames, {} audio events, {:.1} s of video ({why})", u.frames.len(), u.events.len(), u.video_ms / 1000.0);
    let total: u32 = u.server.asked.values().sum();
    let most = u.server.asked.iter().max_by_key(|a| *a.1).map(|(p, n)| format!("{p} {n} times")).unwrap_or_default();
    println!("requests: {total}, the most for one file: {most}");
    // OUT_DIR/requests.txt: every path asked for, in order (what a list showed: its thumbnails; what a page opened).
    std::fs::write(format!("{}/requests.txt", u.out), u.server.order.join("\n") + "\n").expect("requests");
    // The metrics (/pwa/d.txt?ev=...): one a event at most, and none with anything that names the unit or its network.
    let metrics: Vec<&String> = u.server.asked.keys().filter(|p| p.starts_with("/pwa/d.txt")).collect();
    println!("metrics: {metrics:?}");
    if u.server.asked.iter().any(|(p, &n)| p.starts_with("/pwa/d.txt") && (n > 1 || p.contains("studio") || p.contains("192.168"))) {
        println!("FAILED: a metric sent twice, or naming the unit");
        std::process::exit(1);
    }
    // A thumbnail fetched a third time within 12 requests: fetched round and round (the freeze had three thumbnails
    // in turn). The carousel fetches one again legitimately when its page comes back after others (each page wants
    // up to the 7 slots' worth of new ones).
    let looped = u.server.order.iter().enumerate().find(|(k, p)| {
        p.ends_with(".qoi") && u.server.order[*k..(*k + 12).min(u.server.order.len())].iter().filter(|q| q == p).count() > 2
    });
    if let Some((_, p)) = looped {
        println!("FAILED: thumbnail {p} fetched three times within 12 requests");
        std::process::exit(1);
    }
    std::process::exit(0)
}

/// The script (tools/sloppy_demo.txt): one command a line.
fn script(text: &str) -> VecDeque<Act> {
    use kit::keys::*;
    let mut out = VecDeque::new();
    for (n, raw) in text.lines().enumerate() {
        let w: Vec<&str> = raw.split('#').next().unwrap_or("").split_whitespace().collect();
        let num = |i: usize, d: f64| w.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(d);
        let key = |s: Option<&&str>| match s.copied() {
            Some("PLAY") => PLAY,
            Some("REC") => REC,
            Some("NEXT") | Some("+") => NEXT,
            Some("PREV") | Some("-") => PREV,
            other => panic!("line {}: no button {other:?}", n + 1),
        };
        match w.first().copied() {
            None | Some("power") => {}
            Some("wait") => out.push_back(Act::Wait(num(1, 0.0))),
            Some("speed") => out.push_back(Act::Speed(num(1, 1.0).max(0.01))),
            Some("turn") => {
                let enc = match w.get(1).copied() {
                    Some("SELECT") => ENC_SELECT,
                    Some("PRESET") => ENC_PRESET,
                    Some("ALGO") => ENC_ALGO,
                    other => panic!("line {}: no encoder {other:?}", n + 1),
                };
                let steps = num(2, 1.0) as i32;
                for s in 0..steps.abs() {
                    if s > 0 {
                        out.push_back(Act::Wait(220.0));
                    }
                    out.push_back(Act::Turn(enc, steps.signum() as i8));
                }
            }
            Some("press") => {
                for s in 0..num(2, 1.0) as usize {
                    if s > 0 {
                        out.push_back(Act::Wait(220.0));
                    }
                    out.push_back(Act::Press(key(w.get(1))));
                }
            }
            Some("hold") => out.push_back(Act::Hold(key(w.get(1)), num(2, 1.0).max(0.01))),
            Some("type") => {
                for (s, ch) in w.get(1).copied().unwrap_or("").chars().enumerate() {
                    if s > 0 {
                        out.push_back(Act::Wait(300.0));
                    }
                    // kit/textentry.rs: the piano keys from F3 type a..z, and G5 (key 26) deletes.
                    let lower = ch.to_ascii_lowercase() as u8;
                    let bits = if ch == '<' {
                        1 << 26
                    } else {
                        (0..26).find(|&k| kit::textentry::char_for(k, kit::textentry::LOWER) == lower).map_or(0, |k| 1u32 << k)
                    };
                    assert!(bits != 0, "line {}: no key types {ch:?}", n + 1);
                    out.push_back(Act::Piano(bits));
                }
            }
            Some(other) => panic!("line {}: no command {other}", n + 1),
        }
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 4 && a.len() != 5 {
        eprintln!("sloppy_demo_host SERVE_DIR SCRIPT OUT_DIR [PICKER_SFX]");
        std::process::exit(2);
    }
    let (serve, out) = (&a[1], &a[3]);
    std::fs::create_dir_all(format!("{out}/frames")).expect("out");
    for e in std::fs::read_dir(format!("{out}/frames")).expect("frames").flatten() {
        let _ = std::fs::remove_file(e.path());
    }
    // The flash as on a test unit: SLOOP installed, its data in VM, the picker in its third slot.
    let mut flash = vec![0xFFu8; 0x10_0000];
    // SLOPPY_DEMO_FW=ID: that firmware's image installed instead (no SLOOP data in VM).
    let fw = std::env::var("SLOPPY_DEMO_FW").ok();
    // (With SLOPPY_DEMO_FLASH_IN, below, the flash is that file's: no image needed, e.g. an identify-only record's.)
    let flash_in = std::env::var_os("SLOPPY_DEMO_FLASH_IN").is_some();
    let sloop = std::fs::read(format!("{serve}/{}.img", fw.as_deref().unwrap_or("sloop")))
        .or_else(|e| if flash_in { Ok(Vec::new()) } else { Err(e) }).expect("firmware image");
    flash[0x4000..0x4000 + sloop.len().min(0x8F000)].copy_from_slice(&sloop[..sloop.len().min(0x8F000)]);
    if fw.is_none() {
        for (k, b) in flash[0x97000..0xA0000].iter_mut().enumerate() {
            *b = (k * 7 % 251) as u8;
        }
    }
    if let Some(sfx) = a.get(4).and_then(|p| std::fs::read(p).ok()) {
        let at = relocate::SLOTS[1] as usize;
        // SLOPPY_DEMO_TRIAL=1: as an update left it, on trial (fm1-bootloader), its first start counted.
        let trial = std::env::var_os("SLOPPY_DEMO_TRIAL").is_some();
        let mut h = relocate::head(sfx.len() as u32, 2, 13, !trial);
        if trial {
            h[11] = 0xFE;
        }
        flash[at..at + 16].copy_from_slice(&h);
        flash[at + 16..at + 16 + sfx.len()].copy_from_slice(&sfx);
        // SLOPPY_DEMO_FALLBACK=1: the copy before an update in slot A too (generation 1, confirmed), as a self-update
        // leaves it until the new one confirms (no SLOOP data there then).
        if std::env::var_os("SLOPPY_DEMO_FALLBACK").is_some() {
            let a = relocate::SLOTS[0] as usize;
            flash[a..relocate::SLOTS[1] as usize].fill(0xFF);
            flash[a..a + 16].copy_from_slice(&relocate::head(sfx.len() as u32, 1, 13, true));
            flash[a + 16..a + 16 + sfx.len()].copy_from_slice(&sfx);
        }
    }
    // SLOPPY_DEMO_FLASH_IN=FILE: a whole 1 MiB flash (a unit's dump, or SLOPPY_DEMO_FLASH_OUT's) instead of the above.
    if let Ok(p) = std::env::var("SLOPPY_DEMO_FLASH_IN") {
        flash = std::fs::read(p).expect("flash in");
        assert_eq!(flash.len(), 0x10_0000, "SLOPPY_DEMO_FLASH_IN: not 1 MiB");
    }
    let mut previews = HashMap::new();
    for e in std::fs::read_dir(serve).expect("serve").flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(id) = name.strip_suffix(".mp3") {
            previews.insert(sha256::sha256(&std::fs::read(e.path()).expect("mp3")), id.to_string());
        }
    }
    let text = std::fs::read_to_string(&a[2]).expect("script");
    UNIT.with(|u| {
        *u.borrow_mut() = Some(Unit {
            now_us: 0,
            video_ms: 0.0,
            speed: 1.0,
            out: out.clone(),
            frames: vec![],
            events: vec![],
            script: if text.lines().any(|l| l.starts_with("keys:")) {
                VecDeque::new()
            } else {
                script(&text.lines().filter(|l| !l.starts_with("settings:")).collect::<Vec<_>>().join("\n"))
            },
            due_us: None,
            held: None,
            flash,
            ops: vec![],
            server: Server::new(serve),
            to_unit: VecDeque::new(),
            to_server: VecDeque::new(),
            wire_free_us: 0,
            previews,
            playing: None,
            played: vec![],
            preview_checks: vec![],
            ks: None,
            forced: (0, 0),
            scanned: (0, 0),
            turns: [0; 7],
            ks_done_at: None,
        })
    });
    // The settings, as tools/sloppy_cfg.py writes them.
    // A first line `keys: ...` is a test build's key script (keys= in the settings), run by keyscript.rs.
    let keys_line = text.lines().find_map(|l| l.strip_prefix("keys:")).map(|k| k.trim().to_string());
    // `settings: k=v` lines go into the settings too (install=1: keep the picker without asking).
    let extra: String = text.lines().filter_map(|l| l.strip_prefix("settings:")).map(|l| format!("{}\n", l.trim())).collect();
    // `settings: nossid`: no network named (it's chosen on the unit).
    let named = if extra.contains("nossid") { "" } else { "ssid=studio\npassword=not-a-real-one\n" };
    let extra = extra.replace("nossid\n", "");
    let settings_text = format!("{named}url=http://catalog.test:8080/cat/index.sig\n{}{extra}",
        keys_line.map_or(String::new(), |k| format!("keys={k}\n")));
    let settings = settings_text.as_bytes();
    // Zeros, as main.rs has them (Fit's 0 is Ok).
    let b: &'static mut picker::Bufs = Box::leak(unsafe { Box::<picker::Bufs>::new_zeroed().assume_init() });
    b.record[..8].copy_from_slice(config::MAGIC);
    b.record[8..10].copy_from_slice(&(settings.len() as u16).to_le_bytes());
    b.record[12..16].copy_from_slice(&config::crc32(0, settings).to_le_bytes());
    b.record[16..16 + settings.len()].copy_from_slice(settings);
    let storage: &'static mut netstack::Storage<'static> = Box::leak(Box::new(netstack::Storage::new()));
    let _ = STORAGE_AT.set(storage as *mut netstack::Storage<'static> as usize);
    // The preview's decoder RAM (main.rs: .dma and .bss on the unit), zeros.
    let room: &'static mut preview::Room = Box::leak(unsafe { Box::<preview::Room>::new_zeroed().assume_init() });
    let work: &'static mut minimp3::Work = Box::leak(unsafe { Box::<minimp3::Work>::new_zeroed().assume_init() });
    preview::give(room, work);
    // Safety: the only use of it.
    let c = unsafe { kit::canvas::claim() };
    c.forget();
    let code = picker::run(c, b, storage);
    with(|u| finish(u, &format!("the picker returned {code}")));
}
