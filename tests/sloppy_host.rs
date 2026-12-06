// SPDX-License-Identifier: MIT
//! apps/sloppy on a computer: the seam between 802.11 and Ethernet, HTTP, the settings record, and smoltcp fetching
//! over a simulated network: an access point that turns the station's 802.11 data frames into Ethernet for a server
//! (smoltcp too, with an HTTP and a DNS server on it) and back, losing, repeating and mixing in frames as the air
//! does. The client side is the app's own code (seam.rs, netstack.rs, http.rs) as the unit runs it, but for the radio.
//!
//! `sloppy_host` runs everything; `sloppy_host --record FILE` prints the settings in a record sloppy_cfg.py wrote;
//! `sloppy_host --catalog DIR KEY` checks a catalog sloppy_catalog.py made (signed with KEY's private half), first from
//! its files, then fetched over the simulated network as the unit would, every image sector by sector.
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
#[path = "../apps/sloppy/relocate.rs"]
mod relocate;
#[allow(dead_code)]
#[path = "../apps/sloppy/selfinstall.rs"]
mod selfinstall;
#[allow(dead_code)]
#[path = "../apps/sloppy/seam.rs"]
mod seam;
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
mod wire;

#[path = "../apps/wifi/frames.rs"]
#[allow(dead_code)]
mod frames;

#[path = "../apps/wifi/network.rs"]
#[allow(dead_code)]
mod network;

use netstack::{Error, Lease, Link, Net, Storage};
use seam::{Drop, Station};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet, SocketStorage};
use smoltcp::phy::{Device, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

macro_rules! check {
    ($x:expr) => {
        if !($x) {
            println!("{}:{}: {}", file!(), line!(), stringify!($x));
            FAILED.store(true, Ordering::Relaxed);
        }
    };
}

const STA: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const BSSID: [u8; 6] = [0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE];
const SERVER_MAC: [u8; 6] = [0x02, 0x5E, 0x00, 0x00, 0x00, 0x01];
const OTHER: [u8; 6] = [0x02, 0x99, 0x99, 0x99, 0x99, 0x99];
const SERVER_IP: [u8; 4] = [192, 168, 4, 1];
const STA_IP: [u8; 4] = [192, 168, 4, 23];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The bodies the server has, by path: deterministic bytes of a given length.
fn body(len: usize, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed | 1);
    (0..len).map(|_| r.next() as u8).collect()
}

// ---- the access point's side of the seam: what an AP does with a station's frame, and to send it one ----

/// A station's ToDS data frame as the AP bridges it onto the wire: Ethernet II, or None.
fn ap_from_station(f: &[u8]) -> Option<Vec<u8>> {
    if f.len() < 32 || f[0] != 0x08 || f[1] & 0x03 != 0x01 || f[4..10] != BSSID || f[10..16] != STA {
        return None;
    }
    if f[24..30] != [0xAA, 0xAA, 0x03, 0, 0, 0] {
        return None;
    }
    let mut e = Vec::with_capacity(f.len() - 18);
    e.extend_from_slice(&f[16..22]);
    e.extend_from_slice(&f[10..16]);
    e.extend_from_slice(&f[30..32]);
    e.extend_from_slice(&f[32..]);
    Some(e)
}

/// An Ethernet frame for the station as the AP sends it: FromDS, in one of the header forms (0 data, 1 QoS data, 2
/// QoS data with HT control), protected or not.
fn ap_to_station(e: &[u8], form: u8, seq: u16, protected: bool) -> Vec<u8> {
    let mut f = vec![0u8; 24];
    f[0] = if form == 0 { 0x08 } else { 0x88 };
    f[1] = 0x02 | if protected { 0x40 } else { 0 } | if form == 2 { 0x80 } else { 0 };
    f[4..10].copy_from_slice(&e[0..6]);
    f[10..16].copy_from_slice(&BSSID);
    f[16..22].copy_from_slice(&e[6..12]);
    f[22] = (seq << 4) as u8;
    f[23] = (seq >> 4) as u8;
    if form >= 1 {
        f.extend_from_slice(&[0x00, 0x00]);
    }
    if form == 2 {
        f.extend_from_slice(&[0, 0, 0, 0]);
    }
    f.extend_from_slice(&[0xAA, 0xAA, 0x03, 0, 0, 0]);
    f.extend_from_slice(&e[12..14]);
    f.extend_from_slice(&e[14..]);
    f
}

// ---- the server: smoltcp on a device of two queues, with HTTP on 8080 and DNS on 53 ----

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

/// One server connection's progress.
#[derive(Default)]
struct Conn {
    req: Vec<u8>,
    resp: Vec<u8>,
    sent: usize,
    /// Reset the connection once this much is sent (a server dying mid-body).
    cut_at: Option<usize>,
    answered: bool,
    /// The client asked to keep the connection, and this response allows it.
    keep: bool,
    /// When it last did anything (for closing a kept connection left idle).
    last_us: i64,
}

struct Server {
    iface: Interface,
    sockets: SocketSet<'static>,
    dev: QDev,
    tcp: Vec<(SocketHandle, Conn)>,
    dns: SocketHandle,
    rng: Rng,
    requests: Vec<Vec<u8>>,
    /// More to serve: /cat/<name>.
    files: HashMap<String, Vec<u8>>,
    /// HTTP/1.1 keep-alive: a connection kept for the next request when the client asks; and closed after this long
    /// idle, if set (as real servers drop idle ones).
    keep_alive: bool,
    idle_close_us: Option<i64>,
    /// Says `Connection: close` when it won't keep a connection (as it should; off: a server that closes unannounced).
    says_close: bool,
    /// Connections accepted, and the sockets listening at the last poll.
    accepts: u32,
    listening: [bool; 4],
    now_us: i64,
}

/// A buffer that lives as long as the test: smoltcp is built without alloc, as on the unit.
fn leak<T>(v: Vec<T>) -> &'static mut [T] {
    Box::leak(v.into_boxed_slice())
}

fn chunked(b: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < b.len() {
        let n = (1 + rng.below(5000) as usize).min(b.len() - at);
        // Upper and lower hex, and an extension now and then.
        let size = if n % 2 == 0 { format!("{n:x}") } else { format!("{n:X};ext=1") };
        out.extend_from_slice(size.as_bytes());
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&b[at..at + n]);
        out.extend_from_slice(b"\r\n");
        at += n;
    }
    out.extend_from_slice(b"0\r\nX-Trailer: yes\r\n\r\n");
    out
}

impl Server {
    fn new(now: Instant) -> Server {
        let mut dev = QDev::default();
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(SERVER_MAC)));
        cfg.random_seed = 7;
        let mut iface = Interface::new(cfg, &mut dev, now);
        iface.update_ip_addrs(|a| {
            a.push(IpCidr::new(IpAddress::Ipv4(Ipv4Address::from(SERVER_IP)), 24)).unwrap();
        });
        let storage: &'static mut [SocketStorage<'static>] = leak((0..8).map(|_| SocketStorage::EMPTY).collect());
        let mut sockets = SocketSet::new(storage);
        let mut tcp = Vec::new();
        for _ in 0..4 {
            let rx = tcp::SocketBuffer::new(leak(vec![0u8; 4096]));
            let tx = tcp::SocketBuffer::new(leak(vec![0u8; 8192]));
            tcp.push((sockets.add(tcp::Socket::new(rx, tx)), Conn::default()));
        }
        let udp_rx = udp::PacketBuffer::new(leak((0..4).map(|_| udp::PacketMetadata::EMPTY).collect()), leak(vec![0u8; 2048]));
        let udp_tx = udp::PacketBuffer::new(leak((0..4).map(|_| udp::PacketMetadata::EMPTY).collect()), leak(vec![0u8; 2048]));
        let mut d = udp::Socket::new(udp_rx, udp_tx);
        d.bind(53).unwrap();
        let dns = sockets.add(d);
        Server { iface, sockets, dev, tcp, dns, rng: Rng(0x5eed), requests: Vec::new(), files: HashMap::new(), keep_alive: false,
            idle_close_us: None, says_close: true, accepts: 0, listening: [false; 4], now_us: 0 }
    }

    /// The response to a request's path.
    fn respond(&mut self, path: &str) -> (Vec<u8>, Option<usize>) {
        let ok = |b: &[u8]| {
            let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nServer: sim\r\nX-Long: {}\r\n\r\n", b.len(), "z".repeat(400)).into_bytes();
            r.extend_from_slice(b);
            r
        };
        if let Some(f) = path.strip_prefix("/cat/").and_then(|n| self.files.get(n)) {
            let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", f.len()).into_bytes();
            r.extend_from_slice(f);
            return (r, None);
        }
        match path {
            "/small" => (ok(b"hello"), None),
            "/empty" => (ok(b""), None),
            "/big" => (ok(&body(300_000, 1)), None),
            "/chunked" => {
                let c = chunked(&body(100_003, 2), &mut self.rng);
                let mut r = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
                r.extend_from_slice(&c);
                (r, None)
            }
            "/close" => {
                let mut r = b"HTTP/1.0 200 OK\r\ncontent-type: application/octet-stream\r\n\r\n".to_vec();
                r.extend_from_slice(&body(50_000, 3));
                (r, None)
            }
            "/trunc" => {
                let mut r = ok(&body(20_000, 4));
                let n = r.len() - 10_000;
                r.truncate(n);
                (r, Some(n))
            }
            _ => (b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nnot found".to_vec(), None),
        }
    }

    fn dns_answer(q: &[u8]) -> Option<Vec<u8>> {
        if q.len() < 12 {
            return None;
        }
        // The question's name, labels to the zero.
        let mut at = 12;
        let mut name = String::new();
        while at < q.len() && q[at] != 0 {
            let l = q[at] as usize;
            name.push_str(std::str::from_utf8(q.get(at + 1..at + 1 + l)?).ok()?);
            name.push('.');
            at += 1 + l;
        }
        let end = at + 5;
        let question = q.get(12..end)?;
        let known = name.eq_ignore_ascii_case("catalog.test.");
        let mut r = Vec::new();
        r.extend_from_slice(&q[0..2]);
        r.extend_from_slice(if known { &[0x81, 0x80] } else { &[0x81, 0x83] });
        r.extend_from_slice(&[0, 1, 0, u8::from(known), 0, 0, 0, 0]);
        r.extend_from_slice(question);
        if known {
            r.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            r.extend_from_slice(&SERVER_IP);
        }
        Some(r)
    }

    fn poll(&mut self, now: Instant) {
        self.now_us = now.total_micros();
        self.iface.poll(now, &mut self.dev, &mut self.sockets);
        for i in 0..self.tcp.len() {
            let (h, _) = self.tcp[i];
            let s = self.sockets.get_mut::<tcp::Socket>(h);
            if !s.is_open() {
                s.listen(8080).unwrap();
                self.tcp[i].1 = Conn { last_us: self.now_us, ..Conn::default() };
                self.listening[i] = true;
                continue;
            }
            let listening = s.state() == tcp::State::Listen;
            if self.listening[i] && !listening {
                self.accepts += 1;
                self.tcp[i].1.last_us = self.now_us;
            }
            self.listening[i] = listening;
            let mut got = vec![];
            if s.can_recv() {
                s.recv(|b| {
                    got.extend_from_slice(b);
                    (b.len(), ())
                })
                .unwrap();
            }
            if !got.is_empty() {
                self.tcp[i].1.last_us = self.now_us;
            }
            self.tcp[i].1.req.extend_from_slice(&got);
            let c = &self.tcp[i].1;
            if !c.answered && c.req.windows(4).any(|w| w == b"\r\n\r\n") {
                let req = c.req.clone();
                let line = String::from_utf8_lossy(&req).lines().next().unwrap_or("").to_string();
                let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                let (resp, cut) = self.respond(&path);
                let asked = String::from_utf8_lossy(&req).to_ascii_lowercase().contains("connection: keep-alive");
                // Kept only for a response with a length that doesn't say otherwise.
                let says_length = String::from_utf8_lossy(&resp).to_ascii_lowercase().contains("content-length")
                    && resp.starts_with(b"HTTP/1.1");
                let keep = self.keep_alive && asked && says_length && cut.is_none();
                // As an HTTP/1.1 server does when it won't keep the connection: it says so.
                let mut resp = resp;
                if !keep && resp.starts_with(b"HTTP/1.1") && self.says_close {
                    let at = resp.windows(2).position(|w| w == b"\r\n").unwrap_or(0) + 2;
                    resp.splice(at..at, b"Connection: close\r\n".iter().copied());
                }
                self.requests.push(req);
                let c = &mut self.tcp[i].1;
                (c.resp, c.cut_at, c.answered, c.keep) = (resp, cut, true, keep);
            }
            let s = self.sockets.get_mut::<tcp::Socket>(h);
            let c = &mut self.tcp[i].1;
            if c.answered && c.sent < c.resp.len() && s.can_send() {
                // Pieces of any size, so the client's parser meets every split.
                let most = 1 + self.rng.below(3000) as usize;
                let end = (c.sent + most).min(c.resp.len()).min(c.cut_at.unwrap_or(usize::MAX));
                c.sent += s.send_slice(&c.resp[c.sent..end]).unwrap();
            }
            if c.answered && c.cut_at == Some(c.sent) {
                s.abort();
            } else if c.answered && c.sent == c.resp.len() && s.send_queue() == 0 && s.may_send() {
                if c.keep {
                    // Kept: ready for the next request on it (what came after this one's headers is its start).
                    let end = c.req.windows(4).position(|w| w == b"\r\n\r\n").map_or(c.req.len(), |p| p + 4);
                    let rest = c.req[end..].to_vec();
                    *c = Conn { req: rest, last_us: self.now_us, ..Conn::default() };
                } else {
                    s.close();
                }
            } else if !c.answered && self.idle_close_us.is_some_and(|t| self.now_us - c.last_us > t) && s.may_send() {
                s.close();
            }
            // As a real server: a connection half closed by us, whose FIN the client never answered, is dropped after a
            // while (Linux's tcp_fin_timeout is 60 s).
            if s.state() == tcp::State::FinWait2 && self.now_us - c.last_us > 30_000_000 {
                s.abort();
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

/// A frame's TCP summary for a trace (SLOPPY_TRACE=1): ports, flags, seq, ack, payload bytes.
fn tcp_summary(dir: &str, e: &[u8], now: i64) {
    if std::env::var("SLOPPY_TRACE").is_err() || e.len() < 14 + 20 + 20 || e[12..14] != [8, 0] || e[14 + 9] != 6 {
        return;
    }
    let ip = &e[14..];
    let ihl = usize::from(ip[0] & 15) * 4;
    let total = usize::from(u16::from_be_bytes([ip[2], ip[3]]));
    let t = &ip[ihl..];
    let off = usize::from(t[12] >> 4) * 4;
    let f = t[13];
    let flags: String = [(0x02, 'S'), (0x10, 'A'), (0x01, 'F'), (0x04, 'R'), (0x08, 'P')].iter().filter(|(b, _)| f & b != 0).map(|(_, c)| *c).collect();
    println!("    {:>8} {dir} {}->{} {flags:5} seq {} ack {} len {}", now / 1000, u16::from_be_bytes([t[0], t[1]]), u16::from_be_bytes([t[2], t[3]]),
        u32::from_be_bytes([t[4], t[5], t[6], t[7]]), u32::from_be_bytes([t[8], t[9], t[10], t[11]]), total - ihl - off);
}

// ---- the world: the air between the station and the AP, the AP, and the server ----

#[derive(Default)]
struct Air {
    /// Frames lost and repeated on purpose, frames that weren't data for us mixed in.
    lost: u32,
    repeated: u32,
    noise: u32,
}

struct World {
    now_us: i64,
    rng: Rng,
    /// Per mille of frames lost each way; and repeated.
    loss: u64,
    repeat: u64,
    noise: bool,
    to_sta: VecDeque<Vec<u8>>,
    server: Server,
    ap_seq: u16,
    air: Air,
}

/// The app's link as main.rs's RadioLink is, over the simulated air rather than the radio.
struct SimLink {
    w: World,
    st: Station,
    drops: [u32; 6],
    sent: u32,
    received: u32,
}

impl World {
    fn new(loss: u64, repeat: u64, noise: bool) -> World {
        World {
            now_us: 1_000_000,
            rng: Rng(0x1234_5678_9abc),
            loss,
            repeat,
            noise,
            to_sta: VecDeque::new(),
            server: Server::new(Instant::from_micros(1_000_000)),
            ap_seq: 0,
            air: Air::default(),
        }
    }

    fn lose(&mut self) -> bool {
        let l = self.rng.below(1000) < self.loss;
        self.air.lost += u32::from(l);
        l
    }

    /// Frames that aren't data for us: a beacon, another network's data, a null frame, an EAPOL message, our own
    /// broadcast echoed.
    fn noise_frame(&mut self) -> Vec<u8> {
        let e = {
            let mut e = vec![0xFFu8; 6];
            e.extend_from_slice(&SERVER_MAC);
            e.extend_from_slice(&[0x08, 0x06]);
            e.extend_from_slice(&[0u8; 28]);
            e
        };
        match self.rng.below(5) {
            0 => {
                let mut b = vec![0x80, 0, 0, 0];
                b.extend_from_slice(&[0xFF; 6]);
                b.extend_from_slice(&BSSID);
                b.extend_from_slice(&BSSID);
                b.extend_from_slice(&[0; 40]);
                b
            }
            1 => {
                let mut f = ap_to_station(&e, 0, 1, false);
                f[10..16].copy_from_slice(&OTHER);
                f
            }
            2 => {
                let mut f = ap_to_station(&e, 1, 1, false);
                f[0] = 0xC8;
                f.truncate(26);
                f
            }
            3 => {
                let mut eapol = vec![0u8; 12];
                eapol[..6].copy_from_slice(&STA);
                eapol[6..12].copy_from_slice(&BSSID);
                eapol.extend_from_slice(&[0x88, 0x8E, 2, 3, 0, 95]);
                eapol.extend_from_slice(&[0u8; 95]);
                ap_to_station(&eapol, 1, 2, true)
            }
            _ => {
                let mut echo = e.clone();
                echo[6..12].copy_from_slice(&STA);
                ap_to_station(&echo, 0, 3, false)
            }
        }
    }

    /// The world moves on by 200 us: the server runs, and what it sent goes over the air to the station.
    fn step(&mut self) {
        self.now_us += 200;
        self.server.poll(Instant::from_micros(self.now_us));
        while let Some(e) = self.server.dev.tx.pop_front() {
            if self.lose() {
                continue;
            }
            tcp_summary("S>C", &e, self.now_us);
            let form = self.rng.below(3) as u8;
            self.ap_seq = self.ap_seq.wrapping_add(1);
            let f = ap_to_station(&e, form, self.ap_seq, true);
            if self.rng.below(1000) < self.repeat {
                self.air.repeated += 1;
                self.to_sta.push_back(f.clone());
            }
            self.to_sta.push_back(f);
        }
        if self.noise && self.rng.below(20) == 0 {
            self.air.noise += 1;
            let n = self.noise_frame();
            self.to_sta.push_back(n);
        }
    }
}

impl Link for SimLink {
    fn recv(&mut self, buf: &mut [u8]) -> usize {
        for _ in 0..8 {
            let Some(f) = self.w.to_sta.pop_front() else { return 0 };
            match seam::to_ethernet(&self.st, &f, buf) {
                Ok(n) => {
                    self.received += 1;
                    return n;
                }
                Err(d) => self.drops[d as usize] += 1,
            }
        }
        0
    }

    fn send(&mut self, frame: &[u8]) {
        let mut out = [0u8; 1600];
        let n = self.st.to_dot11(frame, &mut out);
        check!(n > 0);
        self.sent += 1;
        if self.w.lose() {
            return;
        }
        match ap_from_station(&out[..n]) {
            Some(e) => {
                tcp_summary("C>S", &e, self.w.now_us);
                check!(e == frame);
                self.w.server.dev.rx.push_back(e);
            }
            None => check!(false),
        }
    }

    fn now_us(&mut self) -> i64 {
        self.w.now_us
    }

    fn idle(&mut self) {
        self.w.step();
    }
}

// ---- the tests ----

fn seam_tests() {
    let mut st = Station { mac: STA, bssid: BSSID, protect: true, seq: 0xFFF };
    let mut e = vec![];
    e.extend_from_slice(&STA);
    e.extend_from_slice(&SERVER_MAC);
    e.extend_from_slice(&[0x08, 0x00]);
    e.extend((0..100u8).map(|i| i ^ 0x5A));
    let mut out = [0u8; 1600];
    for form in 0..3 {
        let f = ap_to_station(&e, form, 9, form == 1);
        let r = seam::to_ethernet(&st, &f, &mut out);
        check!(r.ok() == Some(e.len()));
        check!(out[..e.len()] == e[..]);
        // Too small an out, and cut short.
        check!(seam::to_ethernet(&st, &f, &mut out[..50]) == Err(Drop::Size));
        check!(seam::to_ethernet(&st, &f[..f.len() - 100 - 8 - 2], &mut out).is_err());
    }
    // Broadcast and multicast are ours too; another station's unicast isn't, nor our own echoed back.
    let mut b = e.clone();
    b[..6].fill(0xFF);
    check!(seam::to_ethernet(&st, &ap_to_station(&b, 0, 1, false), &mut out).is_ok());
    b[..6].copy_from_slice(&[0x01, 0x00, 0x5E, 0, 0, 1]);
    check!(seam::to_ethernet(&st, &ap_to_station(&b, 0, 1, false), &mut out).is_ok());
    b[..6].copy_from_slice(&OTHER);
    check!(seam::to_ethernet(&st, &ap_to_station(&b, 0, 1, false), &mut out) == Err(Drop::NotToUs));
    b[..6].fill(0xFF);
    b[6..12].copy_from_slice(&STA);
    check!(seam::to_ethernet(&st, &ap_to_station(&b, 0, 1, false), &mut out) == Err(Drop::NotToUs));
    // Another network's; ToDS; a null frame; an A-MSDU; no SNAP; EAPOL; too big.
    let mut f = ap_to_station(&e, 0, 1, false);
    f[10..16].copy_from_slice(&OTHER);
    check!(seam::to_ethernet(&st, &f, &mut out) == Err(Drop::NotOurs));
    let mut f = ap_to_station(&e, 0, 1, false);
    f[1] = 0x01;
    check!(seam::to_ethernet(&st, &f, &mut out) == Err(Drop::NotOurs));
    let mut f = ap_to_station(&e, 1, 1, false);
    f[0] = 0xC8;
    check!(seam::to_ethernet(&st, &f, &mut out) == Err(Drop::NotData));
    let mut f = ap_to_station(&e, 1, 1, false);
    f[24] = 0x80;
    check!(seam::to_ethernet(&st, &f, &mut out) == Err(Drop::Encapsulation));
    let mut f = ap_to_station(&e, 0, 1, false);
    f[24] = 0x42;
    check!(seam::to_ethernet(&st, &f, &mut out) == Err(Drop::Encapsulation));
    let mut x = e.clone();
    x[12..14].copy_from_slice(&[0x88, 0x8E]);
    check!(seam::to_ethernet(&st, &ap_to_station(&x, 1, 1, true), &mut out) == Err(Drop::Eapol));
    let mut big = e[..14].to_vec();
    big.extend(std::iter::repeat_n(7u8, 1501));
    check!(seam::to_ethernet(&st, &ap_to_station(&big, 0, 1, false), &mut out) == Err(Drop::Size));
    check!(seam::to_ethernet(&st, &[0x88, 0x02], &mut out) == Err(Drop::Size));
    // Out: the sequence number wraps at 12 bits; Protected as told; a frame the AP takes back as it was.
    let mut back = e.clone();
    back[..6].copy_from_slice(&SERVER_MAC);
    back[6..12].copy_from_slice(&STA);
    let n = st.to_dot11(&back, &mut out);
    check!(n == back.len() - 14 + 32);
    check!(out[1] == 0x41 && out[22] == 0xF0 && out[23] == 0xFF && st.seq == 0);
    check!(ap_from_station(&out[..n]).as_deref() == Some(&back[..]));
    st.protect = false;
    let n = st.to_dot11(&back, &mut out);
    check!(out[1] == 0x01 && out[22] == 0 && n > 0);
    check!(st.to_dot11(&back[..10], &mut out) == 0);
    check!(st.to_dot11(&back, &mut out[..40]) == 0);
    // Whatever comes in, nothing panics.
    let mut r = Rng(99);
    for _ in 0..20000 {
        let len = r.below(200) as usize;
        let mut f: Vec<u8> = (0..len).map(|_| r.next() as u8).collect();
        if len > 22 && r.below(2) == 0 {
            f[1] = 0x02;
            f[10..16].copy_from_slice(&BSSID);
        }
        let _ = seam::to_ethernet(&st, &f, &mut out);
    }
    println!("seam OK");
}

/// The body, fed in pieces of the sizes given in turn (cycling), or an error.
fn feed_all(text: &[u8], sizes: &[usize]) -> Result<Vec<u8>, http::Error> {
    let mut r = http::Response::new();
    let mut got = Vec::new();
    let mut at = 0;
    let mut i = 0;
    while at < text.len() {
        let n = sizes[i % sizes.len()].min(text.len() - at);
        r.feed(&text[at..at + n], &mut |b| {
            got.extend_from_slice(b);
            true
        })?;
        at += n;
        i += 1;
    }
    if !r.done() {
        r.closed()?;
    }
    check!(r.received as usize == got.len());
    Ok(got)
}

fn http_tests() {
    let u = http::parse_url(b"http://catalog.test:8080/fm1/index.bin?v=2").unwrap();
    check!(u.host == b"catalog.test" && u.port == 8080 && u.path == b"/fm1/index.bin?v=2");
    let u = http::parse_url(b"http://10.0.0.1").unwrap();
    check!(u.host == b"10.0.0.1" && u.port == 80 && u.path == b"/");
    let u = http::parse_url(b"http://h?x").unwrap();
    check!(u.path == b"?x");
    for bad in [&b"https://a/"[..], b"http://", b"http://:80/", b"http://a:0/", b"http://a:65536/", b"http://a:8x/",
        b"http://u@a/", b"http://[::1]/", b"http://a/b c", b"ftp://a/", b"http://a b/"]
    {
        check!(http::parse_url(bad).is_none());
    }
    check!(http::parse_ipv4(b"192.168.4.1") == Some([192, 168, 4, 1]));
    for bad in [&b"192.168.4"[..], b"1.2.3.4.5", b"256.1.1.1", b"1..2.3", b"a.b.c.d", b"0001.1.1.1"] {
        check!(http::parse_ipv4(bad).is_none());
    }
    let mut req = [0u8; 320];
    let n = http::request(&http::parse_url(b"http://h.test:8080/a").unwrap(), &mut req, false).unwrap();
    let text = std::str::from_utf8(&req[..n]).unwrap();
    check!(text.starts_with("GET /a HTTP/1.1\r\nHost: h.test:8080\r\n"));
    check!(text.ends_with("Connection: close\r\n\r\n"));
    let n = http::request(&http::parse_url(b"http://h.test/").unwrap(), &mut req, true).unwrap();
    check!(std::str::from_utf8(&req[..n]).unwrap().contains("\r\nHost: h.test\r\n"));
    check!(http::request(&http::parse_url(b"http://h.test/").unwrap(), &mut req[..40], true).is_none());

    let all = [&[1usize][..], &[2, 3, 5, 7], &[4096]];
    let b = body(10_000, 5);
    let mut cl = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nSet-Cookie: {}\r\n\r\n", b.len(), "c".repeat(900)).into_bytes();
    cl.extend_from_slice(&b);
    let mut ch = b"HTTP/1.1 100 Continue\nX: y\n\nHTTP/1.1 200 OK\r\nTRANSFER-ENCODING:  chunked \r\n\r\n".to_vec();
    ch.extend_from_slice(&chunked(&b, &mut Rng(3)));
    // Bytes after the end are not body.
    ch.extend_from_slice(b"garbage");
    let mut close = b"HTTP/1.0 200 OK\r\n\r\n".to_vec();
    close.extend_from_slice(&b);
    for sizes in all {
        check!(feed_all(&cl, sizes).ok().as_ref() == Some(&b));
        check!(feed_all(&ch, sizes).ok().as_ref() == Some(&b));
        check!(feed_all(&close, sizes).ok().as_ref() == Some(&b));
        check!(feed_all(&cl[..cl.len() - 1], sizes) == Err(http::Error::Truncated));
        check!(feed_all(&ch[..ch.len() - 30], sizes) == Err(http::Error::Truncated));
    }
    check!(feed_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", &[3]).ok() == Some(vec![]));
    check!(feed_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\n\r\nno!", &[1]) == Err(http::Error::Status(404)));
    check!(feed_all(b"HTTP/1.1 301 Moved\r\nLocation: x\r\n\r\n", &[1]) == Err(http::Error::Status(301)));
    check!(feed_all(b"HTTP/2 200\r\n\r\n", &[1]) == Err(http::Error::BadStatusLine));
    check!(feed_all(b"SSH-2.0-OpenSSH\r\n", &[1]) == Err(http::Error::BadStatusLine));
    check!(feed_all(b"HTTP/1.1 2000 OK\r\n\r\n", &[1]) == Err(http::Error::BadStatusLine));
    check!(feed_all(b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n", &[1]) == Err(http::Error::BadHeader));
    check!(feed_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab", &[1]) == Err(http::Error::BadHeader));
    check!(feed_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n", &[1]) == Err(http::Error::BadHeader));
    check!(feed_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", &[1]) == Err(http::Error::BadChunk));
    check!(feed_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabX\r\n", &[1]) == Err(http::Error::BadChunk));
    check!(feed_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFF\r\n", &[1]) == Err(http::Error::BadChunk));
    let mut r = http::Response::new();
    check!(r.feed(&cl, &mut |_| false) == Err(http::Error::Stopped));
    // Whatever comes in, nothing panics.
    let mut g = Rng(42);
    for _ in 0..3000 {
        let mut t = if g.below(2) == 0 { cl[..g.below(cl.len() as u64) as usize].to_vec() } else { ch[..200].to_vec() };
        for _ in 0..g.below(8) {
            let i = g.below(t.len() as u64 + 1) as usize;
            if i < t.len() {
                t[i] = g.next() as u8;
            }
        }
        let _ = feed_all(&t, &[1 + g.below(64) as usize]);
    }
    println!("http OK");
}

fn config_tests() {
    // No network named: fine (it's chosen on the unit), the URL still needed.
    let mut rec = [0u8; config::SIZE];
    check!(config::build(b"url=http://a/b/index.sig\n", &mut rec).is_some() && config::parse(&rec).is_ok_and(|c| c.ssid.is_empty()));
    let mut rec = [0u8; config::SIZE];
    config::build(b"# comment\r\nssid=Home Net\r\npassword=correct horse\r\nurl=http://192.168.1.5:8080/c.bin\r\nx=y\r\n", &mut rec).unwrap();
    let c = config::parse(&rec).ok().unwrap();
    check!(c.ssid == b"Home Net" && c.password == b"correct horse" && c.url == b"http://192.168.1.5:8080/c.bin");
    let mut bad = rec;
    bad[20] ^= 1;
    check!(config::parse(&bad).err() == Some(config::Problem::Damaged));
    let mut bad = rec;
    bad[8] = 0xFF;
    check!(config::parse(&bad).err() == Some(config::Problem::Damaged));
    let mut empty = [0u8; config::SIZE];
    empty[..8].copy_from_slice(config::EMPTY);
    check!(config::parse(&empty).err() == Some(config::Problem::None));
    let cases: [(&[u8], config::Problem); 3] = [
        (b"ssid=a\npassword=short\nurl=http://a/", config::Problem::Password),
        (b"ssid=a\nurl=https://a/", config::Problem::Url),
        (b"ssid=012345678901234567890123456789012\nurl=http://a/", config::Problem::Ssid),
    ];
    for (t, p) in cases {
        config::build(t, &mut rec).unwrap();
        check!(config::parse(&rec).err() == Some(p));
    }
    // Open: no password.
    config::build(b"ssid=Cafe\nurl=http://a/", &mut rec).unwrap();
    check!(config::parse(&rec).ok().is_some_and(|c| c.password.is_empty()));
    check!(config::build(&[b'x'; 497], &mut rec).is_none());
    check!(config::crc32(0, b"123456789") == 0xCBF4_3926);
    check!(config::crc32(config::crc32(0, b"1234"), b"56789") == 0xCBF4_3926);
    println!("config OK");
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_tests() {
    check!(hex(&sha256::sha256(b"")) == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    check!(hex(&sha256::sha256(b"abc")) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let m = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    check!(hex(&sha256::sha256(m)) == "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    // A million a's, in pieces of every size up to 200.
    let mut h = sha256::Sha256::new();
    let (mut left, mut n) = (1_000_000usize, 1);
    while left > 0 {
        let k = n.min(left);
        h.update(&vec![b'a'; k]);
        left -= k;
        n = n % 200 + 1;
    }
    check!(hex(&h.finish()) == "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    println!("sha256 OK");
}

/// Checks a catalog's files: the index, each manifest and each image. The firmwares' count.
fn check_catalog_files(dir: &str, key: &[u8; 32]) -> usize {
    let read = |n: &str| std::fs::read(format!("{dir}/{n}")).unwrap_or_default();
    let index = read("index.sig");
    let ix = match catalog::open(&index, &[*key], sig::verify).and_then(catalog::Index::parse) {
        Ok(ix) => ix,
        Err(e) => {
            println!("index refused: {}", e as u32);
            check!(false);
            return 0;
        }
    };
    // Tampered, or another key: refused.
    let mut bad = index.clone();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    check!(catalog::open(&bad, &[*key], sig::verify).err() == Some(catalog::Error::Signature));
    let mut bad = index.clone();
    bad[20] ^= 1;
    check!(catalog::open(&bad, &[*key], sig::verify).err() == Some(catalog::Error::Signature));
    let mut other = *key;
    other[0] ^= 1;
    check!(catalog::open(&index, &[other], sig::verify).err() == Some(catalog::Error::Key));
    check!(catalog::open(&index[..index.len() - 1], &[*key], sig::verify).err() == Some(catalog::Error::Format));
    for i in 0..ix.count {
        let e = ix.entry(i);
        let id = String::from_utf8_lossy(e.id).to_string();
        let man = read(&format!("{id}.man"));
        check!(man.len() == e.manifest_bytes as usize && sha256::sha256(&man)[..] == *e.manifest_sha256);
        let m = match catalog::open(&man, &[*key], sig::verify).and_then(catalog::Manifest::parse) {
            Ok(m) => m,
            Err(err) => {
                println!("{id}: manifest refused: {}", err as u32);
                check!(false);
                continue;
            }
        };
        check!(m.id == e.id && m.name == e.name && m.version == e.version && m.image_bytes == e.image_bytes);
        let img = read(&String::from_utf8_lossy(m.url));
        check!(img.len() == m.image_bytes as usize && sha256::sha256(&img)[..] == *m.image_sha256);
        for k in 0..m.sectors {
            let s = &img[k as usize * catalog::SECTOR..(k as usize + 1) * catalog::SECTOR];
            check!(sha256::sha256(s)[..] == *m.sector_sha256(k));
        }
        check!(m.sector_flash(0) == Some(0x4000) && m.sector_flash(m.sectors).is_none());
        // The installed-app hash is of the first extent, as the image has it.
        check!(e.app_bytes == m.extents[0].bytes && sha256::sha256(&img[..e.app_bytes as usize])[..] == *e.app_sha256);
        check!((e.flags & catalog::FLAG_NOT_UC25HQ80 != 0) == m.refuses(catalog::JEDEC_UC25HQ80));
        if e.media & catalog::MEDIA_THUMB != 0 {
            let t = read(&format!("{id}.qoi"));
            check!(t.len() == e.thumb_bytes as usize && sha256::sha256(&t)[..] == *e.thumb_sha256);
            // Decoded whole, and a sum of its pixels, which sloppy_test.py makes from the picture it encoded.
            let (mut n, mut sum) = (0u32, 0u32);
            let (w, h) = thumb::size(&t).unwrap_or((0, 0));
            check!(thumb::draw(&t, 1, false, |x, y, c| {
                n += 1;
                sum = sum.wrapping_add(u32::from(c).wrapping_mul((y as u32) * w + x as u32 + 1));
            }));
            check!(n == w * h);
            println!("  {id}: thumbnail {w}x{h}, {} B, pixel sum {sum:08x}", t.len());
            // Cut short or damaged, it stops inside the bytes given.
            for cut in [14, 30, t.len() / 2, t.len() - 9] {
                let _ = thumb::draw(&t[..cut], 2, true, |_, _, _| {});
            }
            let mut r = Rng(5);
            for _ in 0..200 {
                let mut bad = t.clone();
                let i = 14 + r.below(bad.len() as u64 - 14) as usize;
                bad[i] = r.next() as u8;
                let _ = thumb::draw(&bad, 1, false, |x, y, _| check!(x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h));
            }
        }
        let x = &m.extents[..m.extent_count];
        println!("  {id} {}: {} sectors, chip key {:#06x}, extents {}", String::from_utf8_lossy(m.version), m.sectors,
            m.chip_key, x.iter().map(|x| format!("{:#x}+{:#x}", x.flash, x.bytes)).collect::<Vec<_>>().join(" "));
    }
    ix.count
}

/// The same catalog fetched over the simulated network, as the unit will: the index, then each manifest, then each
/// image streamed, every 4 KiB sector checked against the manifest as it completes.
fn fetch_catalog(dir: &str, key: &[u8; 32]) {
    let mut link = SimLink { w: World::new(20, 5, true), st: Station { mac: STA, bssid: BSSID, protect: true, seq: 0 }, drops: [0; 6], sent: 0, received: 0 };
    for f in std::fs::read_dir(dir).unwrap() {
        let f = f.unwrap();
        link.w.server.files.insert(f.file_name().to_string_lossy().to_string(), std::fs::read(f.path()).unwrap());
    }
    let lease = Lease { mac: STA, ip: u32::from_be_bytes(STA_IP), netmask: 0xFFFF_FF00, gateway: u32::from_be_bytes(SERVER_IP), dns: u32::from_be_bytes(SERVER_IP) };
    let storage: &'static mut Storage<'static> = Box::leak(Box::new(Storage::new()));
    let mut net = Net::new(storage, &mut link, &lease, 77);
    let base = "http://catalog.test:8080/cat/";
    let (index, _) = fetch(&mut net, &mut link, &format!("{base}index.sig"));
    let Ok(index) = index else { check!(false); return };
    let Ok(ix) = catalog::open(&index, &[*key], sig::verify).and_then(catalog::Index::parse) else { check!(false); return };
    let t0 = link.w.now_us;
    let mut total = 0u64;
    for i in 0..ix.count {
        let e = ix.entry(i);
        let id = String::from_utf8_lossy(e.id).to_string();
        let (man, _) = fetch(&mut net, &mut link, &format!("{base}{id}.man"));
        let man = match man {
            Ok(m) => m,
            Err(e) => {
                println!("  {id}.man: error {} (why {}) at {} ms simulated, port {}", e.code(), net.why, link.w.now_us / 1000, net.next_port());
                check!(false);
                continue;
            }
        };
        check!(sha256::sha256(&man)[..] == *e.manifest_sha256);
        let Ok(m) = catalog::open(&man, &[*key], sig::verify).and_then(catalog::Manifest::parse) else { check!(false); continue };
        // Streamed: a sector at a time, checked when whole, as an install would before writing it.
        let mut sector = vec![0u8; catalog::SECTOR];
        let (mut fill, mut k, mut good, mut whole) = (0usize, 0u32, true, sha256::Sha256::new());
        let url = format!("{base}{}", String::from_utf8_lossy(m.url));
        let r = net.get(&mut link, url.as_bytes(), &mut |mut b: &[u8]| {
            whole.update(b);
            while !b.is_empty() {
                let n = (catalog::SECTOR - fill).min(b.len());
                sector[fill..fill + n].copy_from_slice(&b[..n]);
                fill += n;
                b = &b[n..];
                if fill == catalog::SECTOR {
                    if k >= m.sectors || sha256::sha256(&sector)[..] != *m.sector_sha256(k) {
                        good = false;
                        return false;
                    }
                    k += 1;
                    fill = 0;
                }
            }
            true
        });
        if r.ok() != Some(m.image_bytes) {
            println!("  {id}.img: {} after {k}/{} sectors, at {} ms simulated", r.err().map_or(0, |e| e.code()), m.sectors, link.w.now_us / 1000);
        }
        check!(r.ok() == Some(m.image_bytes) && good && k == m.sectors && fill == 0);
        check!(whole.finish()[..] == *m.image_sha256);
        total += u64::from(m.image_bytes);
    }
    let dt = (link.w.now_us - t0).max(1);
    println!("  fetched and checked {} firmwares, {} bytes, over 2% loss: {} ms simulated", ix.count, total, dt / 1000);
}

// ---- installing: a simulated flash, with power cuts ----

const FLASH: usize = 0x10_0000;
const SEC: usize = catalog::SECTOR;

/// A NOR flash in memory: erase sets a sector to 0xFF, program only clears bits. `cut_after`: the power goes after
/// this many erases and programs, half way through the next (a program leaves half its bytes, an erase half its
/// sector), and nothing works after that.
struct SimFlash {
    mem: Vec<u8>,
    ops: u32,
    cut_after: Option<u32>,
    dead: bool,
    /// Every sector erased or programmed, in order.
    touched: Vec<u32>,
}

impl SimFlash {
    fn new(mem: Vec<u8>) -> SimFlash {
        SimFlash { mem, ops: 0, cut_after: None, dead: false, touched: Vec::new() }
    }

    fn op(&mut self) -> bool {
        if self.dead {
            return false;
        }
        if self.cut_after == Some(self.ops) {
            self.dead = true;
        }
        self.ops += 1;
        true
    }
}

impl install::Nor for SimFlash {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> bool {
        if self.dead || at as usize + buf.len() > FLASH {
            return false;
        }
        buf.copy_from_slice(&self.mem[at as usize..at as usize + buf.len()]);
        true
    }

    fn erase(&mut self, at: u32) -> bool {
        check!(at as usize % SEC == 0);
        if !self.op() {
            return false;
        }
        self.touched.push(at);
        let n = if self.dead { SEC / 2 } else { SEC };
        self.mem[at as usize..at as usize + n].fill(0xFF);
        !self.dead
    }

    fn program(&mut self, at: u32, data: &[u8]) -> bool {
        check!(!data.is_empty() && at as usize / SEC == (at as usize + data.len() - 1) / SEC);
        if !self.op() {
            return false;
        }
        self.touched.push(at);
        let n = if self.dead { data.len() / 2 } else { data.len() };
        for (m, &d) in self.mem[at as usize..at as usize + n].iter_mut().zip(data) {
            *m &= d;
        }
        !self.dead
    }
}

/// A manifest body for an image of these extents (flash address, bytes, flags), as sloppy_catalog.py lays it out.
fn manifest_body(extents: &[(u32, Vec<u8>, u32)], refused: &[u32]) -> Vec<u8> {
    let image: Vec<u8> = extents.iter().flat_map(|e| e.1.clone()).collect();
    let sectors = (image.len() / SEC) as u32;
    let mut b = b"SLPYFWM1".to_vec();
    for v in [1u16, 0x980F, extents.len() as u16, 12] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    let field = |s: &[u8], n: usize, b: &mut Vec<u8>| {
        let mut f = s.to_vec();
        f.resize(n, 0);
        b.extend_from_slice(&f);
    };
    field(b"test-fw", 32, &mut b);
    field(b"Test", 32, &mut b);
    field(b"A test firmware", 64, &mut b);
    field(b"1.0", 16, &mut b);
    b.extend_from_slice(&sha256::sha256(&image));
    b.extend_from_slice(&(image.len() as u32).to_le_bytes());
    b.extend_from_slice(&sectors.to_le_bytes());
    b.extend_from_slice(&[7u8; 32]);
    let url = b"test-fw.img";
    b.extend_from_slice(&(url.len() as u16).to_le_bytes());
    b.extend_from_slice(&(refused.len() as u16).to_le_bytes());
    let mut first = 0u32;
    for (at, d, flags) in extents {
        for v in [*at, d.len() as u32, first, *flags] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        first += (d.len() / SEC) as u32;
    }
    for j in refused {
        b.extend_from_slice(&j.to_le_bytes());
    }
    // No footprint known.
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(url);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    for k in 0..sectors as usize {
        b.extend_from_slice(&sha256::sha256(&image[k * SEC..(k + 1) * SEC]));
    }
    b
}

/// Streams image into an install on flash, in pieces of `piece` bytes: the result.
fn run_install(m: &catalog::Manifest, flash: &mut SimFlash, image: &[u8], dry: bool, piece: usize) -> Result<install::Stats, install::Error> {
    let (mut a, mut b, mut c) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
    let mut inst = install::Install::new(m, dry, &mut a, &mut b, &mut c)?;
    for chunk in image.chunks(piece) {
        inst.feed(flash, chunk)?;
    }
    inst.finish(flash)
}

fn install_tests() {
    let mut r = Rng(0xF1A5);
    // The old firmware and the new: an app of 20 sectors from 0x4000, half of them the same, and a resource region
    // of 3 sectors at 0xCB000. The rest of the flash (boot area, VM, key_mac) has data that must never change.
    let mut old = vec![0u8; FLASH];
    old.iter_mut().for_each(|b| *b = r.next() as u8);
    let app_n = 20 * SEC;
    let mut app: Vec<u8> = old[0x4000..0x4000 + app_n].to_vec();
    for k in 0..20 {
        if k % 2 == 0 {
            app[k * SEC..(k + 1) * SEC].iter_mut().for_each(|b| *b = r.next() as u8);
        }
    }
    // A blank sector in the new image too (programmed as nothing, only erased).
    app[3 * SEC..4 * SEC].fill(0xFF);
    let res: Vec<u8> = (0..3 * SEC).map(|_| r.next() as u8).collect();
    let extents = vec![(0x4000u32, app.clone(), 0u32), (0xCB000, res.clone(), 1)];
    let image: Vec<u8> = app.iter().chain(res.iter()).copied().collect();
    let body = manifest_body(&extents, &[catalog::JEDEC_UC25HQ80]);
    let m = catalog::Manifest::parse(&body).ok().unwrap();
    check!(m.refuses(catalog::JEDEC_UC25HQ80) && !m.refuses(catalog::JEDEC_P25Q80));
    check!(install::allowed(&m));
    // The chip policy: a chip it can't save on takes it with a warning; an unknown chip or another key never.
    check!(install::policy(&m, catalog::JEDEC_P25Q80, 0x980F).ok() == Some(install::Takes::Fully));
    check!(install::policy(&m, catalog::JEDEC_UC25HQ80, 0x980F).ok() == Some(install::Takes::NoSaves));
    check!(install::policy(&m, 0xEF4014, 0x980F).err() == Some(install::Error::UnknownChip));
    check!(install::policy(&m, catalog::JEDEC_UC25HQ80, 0x1234).err() == Some(install::Error::ChipKey));
    let mut new = old.clone();
    new[0x4000..0x4000 + app_n].copy_from_slice(&app);
    new[0xCB000..0xCB000 + 3 * SEC].copy_from_slice(&res);
    let differ = (0..23).filter(|&k| {
        let at = m.sector_flash(k).unwrap() as usize;
        old[at..at + SEC] != new[at..at + SEC]
    }).count() as u32;
    // Only the extents may ever change.
    let outside_same = |mem: &[u8]| {
        mem[..0x4000] == old[..0x4000] && mem[0x4000 + app_n..0xCB000] == old[0x4000 + app_n..0xCB000]
            && mem[0xCB000 + 3 * SEC..] == old[0xCB000 + 3 * SEC..]
    };

    // A dry run: everything checked, nothing written.
    let mut f = SimFlash::new(old.clone());
    let s = run_install(&m, &mut f, &image, true, 1000);
    check!(s.ok() == Some(install::Stats { checked: 23, same: 23 - differ, changed: differ, written: 0 }));
    check!(f.ops == 0 && f.mem == old);

    // An install: what differs written, the head last, everything else as it was.
    let mut f = SimFlash::new(old.clone());
    let s = run_install(&m, &mut f, &image, false, 1460);
    check!(s.ok().is_some_and(|s| s.changed == differ && s.written == differ));
    check!(f.mem == new && outside_same(&f.mem));
    check!(f.touched.first() == Some(&0x4000) && f.touched.last() == Some(&0x4000));
    // Again: nothing to do.
    let s = run_install(&m, &mut f, &image, false, 4096);
    check!(s.ok() == Some(install::Stats { checked: 23, same: 23, changed: 0, written: 0 }));
    // Erase + program for each changed sector, but the blank one, which is only erased.
    let ops = 2 * differ - 1;
    check!(f.ops == ops);

    // The power cut at every erase and program, then the picker run again: it always finishes, the head is never
    // there over a partial app, and nothing outside the extents changes.
    let total = ops;
    let mut resumed_ops = 0;
    for cut in 0..total {
        let mut f = SimFlash::new(old.clone());
        f.cut_after = Some(cut);
        let s = run_install(&m, &mut f, &image, false, 3000);
        check!(s.is_err());
        let head = &f.mem[0x4000..0x5000];
        let whole_new = f.mem[0x4000..0x4000 + app_n] == app[..] && f.mem[0xCB000..0xCB000 + 3 * SEC] == res[..];
        let whole_old = f.mem == old;
        // A head (the bootloader's way in) only over one whole firmware: the old one untouched, or the new one
        // complete. Otherwise the head is gone or half there, which the bootloader's checked start refuses.
        check!((head != &app[..SEC] || whole_new) && (head != &old[0x4000..0x5000] || whole_old));
        check!(outside_same(&f.mem));
        // Power back: run again.
        f.dead = false;
        f.cut_after = None;
        let before = f.ops;
        let s = run_install(&m, &mut f, &image, false, 1);
        check!(s.is_ok() && f.mem == new);
        resumed_ops += f.ops - before;
    }
    println!("  power cut at each of {total} flash operations: all resumed, {resumed_ops} operations to finish them");

    // A tampered sector: refused before it's written. The first sector: nothing written at all.
    for bad in [0usize, 7, 21] {
        let mut t = image.clone();
        t[bad * SEC + 100] ^= 0x40;
        let mut f = SimFlash::new(old.clone());
        let s = run_install(&m, &mut f, &t, false, 1460);
        check!(s.err() == Some(install::Error::Hash));
        let at = m.sector_flash(bad as u32).unwrap();
        check!(!f.touched.contains(&at) || at == 0x4000);
        if bad == 0 {
            check!(f.ops == 0 && f.mem == old);
        }
        check!(outside_same(&f.mem));
    }
    // Too much, too little.
    let mut f = SimFlash::new(old.clone());
    let mut more = image.clone();
    more.push(0);
    check!(run_install(&m, &mut f, &more, true, 4096).err() == Some(install::Error::Length));
    check!(run_install(&m, &mut f, &image[..image.len() - 1], true, 4096).err() == Some(install::Error::Length));

    // Manifests naming flash an install may not write: refused before anything is read or written.
    let sec = |n: usize| vec![0x11u8; n * SEC];
    let bad_extents: Vec<Vec<(u32, Vec<u8>, u32)>> = vec![
        vec![(0x5000, sec(2), 0)],                         // the app not from 0x4000
        vec![(0x4000, sec(2), 1)],                         // the app marked a resource
        vec![(0x4000, sec(0x94), 0)],                      // the app past 0x97000
        vec![(0x4000, sec(2), 0), (0xF0000, sec(1), 1)],   // a resource in USR
        vec![(0x4000, sec(2), 0), (0x60000, sec(1), 1)],   // a resource inside the app area
        vec![(0x4000, sec(2), 0), (0xDF000, sec(2), 1)],   // a resource past 0xE0000
        vec![(0x4000, sec(2), 0), (0xCB000, sec(1), 0)],   // a second extent not marked a resource
    ];
    for x in &bad_extents {
        let body = manifest_body(x, &[]);
        match catalog::Manifest::parse(&body) {
            Ok(m) => {
                check!(!install::allowed(&m));
                check!(install::policy(&m, catalog::JEDEC_P25Q80, 0x980F).err() == Some(install::Error::Range));
                let mut f = SimFlash::new(old.clone());
                let img: Vec<u8> = x.iter().flat_map(|e| e.1.clone()).collect();
                check!(run_install(&m, &mut f, &img, false, 4096).err() == Some(install::Error::Range));
                check!(f.ops == 0 && f.mem == old);
            }
            Err(_) => {}
        }
    }
    // And those the parser refuses outright: the boot area, key_mac, overlapping.
    for x in [vec![(0x0u32, sec(1), 0u32)], vec![(0xFF000, sec(1), 0)], vec![(0x4000, sec(2), 0), (0x5000, sec(1), 1)]] {
        check!(catalog::Manifest::parse(&manifest_body(&x, &[])).is_err());
    }
    println!("install OK");
}

// ---- slot hopping: the picker's copy in flash moved out of a firmware's way ----

fn crc16x(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// A RAM app file as stage2.py makes it: body, then APP1, CRC16/XMODEM, board 1, format 1.
fn app_file(n: usize, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed);
    let mut a: Vec<u8> = (0..n - 8).map(|_| r.next() as u8).collect();
    let c = crc16x(&a);
    a.extend_from_slice(b"APP1");
    a.extend_from_slice(&c.to_le_bytes());
    a.extend_from_slice(&[1, 1]);
    a
}

/// The app the bootloader would run from this flash, as fm1-bootloader flashapp.rs `load` does (written here from
/// its code, apart from relocate.rs's): of the slots whose SLP2 head checks, not failed before failed, newest first,
/// then slot order; the first whose app checks.
fn boot_pick(mem: &[u8]) -> Option<(usize, Vec<u8>)> {
    let mut heads: Vec<(u32, usize, usize)> = vec![];
    for (i, &base) in relocate::SLOTS.iter().enumerate() {
        let b = base as usize;
        let h = &mem[b..b + 16];
        let crc2 = relocate::crc16(crc16x(&h[..10]), &h[12..14]);
        if &h[..4] != b"SLP2" || u16::from_le_bytes([h[14], h[15]]) != crc2 {
            continue;
        }
        let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
        if !(16..=0x4FD80).contains(&n) || b + 16 + n > FLASH {
            continue;
        }
        let used = u32::from(h[11] & 1 == 0) + u32::from(h[11] & 2 == 0);
        let failed = h[10] == 0xFF && used >= 2;
        heads.push((u32::from(!failed) << 16 | u32::from(u16::from_le_bytes([h[8], h[9]])), i, n));
    }
    heads.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (rank, i, n) in heads {
        if rank >> 16 == 0 {
            continue;
        }
        let b = relocate::SLOTS[i] as usize;
        let app = &mem[b + 16..b + 16 + n];
        let (body, t) = app.split_at(n - 8);
        if &t[..4] == b"APP1" && (t[6] == 0 || t[6] == 1) && t[7] == 1 && crc16x(body) == u16::from_le_bytes([t[4], t[5]]) {
            return Some((i, app.to_vec()));
        }
    }
    None
}

/// A copy erased (its footprint, head sector first; blank sectors left), as an update's old copy once retired.
fn retire(flash: &mut SimFlash, slot: usize) -> bool {
    let base = relocate::SLOTS[slot];
    let n = relocate::stored_size(flash, base).map_or(SEC as u32, relocate::footprint);
    let mut buf = [0u8; 256];
    let mut at = 0;
    while at < n {
        let blank = (0..SEC as u32).step_by(buf.len()).all(|k| install::Nor::read(flash, base + at + k, &mut buf) && buf.iter().all(|&b| b == 0xFF));
        if (at == 0 || !blank) && !install::Nor::erase(flash, base + at) {
            return false;
        }
        at += SEC as u32;
    }
    true
}

fn store_picker(mem: &mut [u8], slot: usize, app: &[u8]) {
    let b = relocate::SLOTS[slot] as usize;
    mem[b..b + 16].copy_from_slice(&relocate::head(app.len() as u32, 1, 13, true));
    mem[b + 16..b + 16 + app.len()].copy_from_slice(app);
}

/// Two copies of the picker (relocate::heal): a firmware installed later by cable (not through the picker) keeps its
/// saves where a copy is (SLOOP at 0x9F000, slot A's first sector): the bootloader passes over it for the other copy,
/// which never writes over the saves, and makes the second copy again only once slot A is blank (or ours) again.
fn heal_tests() {
    use install::Nor;
    use relocate::Heal;
    let (a0, b0) = (relocate::SLOTS[0], relocate::SLOTS[1]);
    let app = app_file(102_300, 21);
    let size = app.len() as u32;
    let n = relocate::footprint(size);
    let mut buf = [0u8; SEC];
    // SLOOP's writes (flashwrites.json: 0x97000, 0x9F000, 0xFC000) and its saves, as it writes them.
    let sloop = [(0x97000u32, 0x1000u32), (0x9F000, 0x1000), (0xFC000, 0x1000)];
    let sloop_saves = |f: &mut SimFlash| {
        let mut r = Rng(0x5100);
        for &(at, _) in &sloop {
            let save: Vec<u8> = (0..SEC).map(|_| r.next() as u8).collect();
            check!(f.erase(at) && f.program(at, &save));
        }
    };
    // Self-install on a fresh unit: slot B, with its keep sector (a history and a network).
    let mut mem = vec![0xFFu8; FLASH];
    check!(selfinstall::free_slot(&[], size + 16, None) == Some(1));
    store_picker(&mut mem, 1, &app);
    let mut f = SimFlash::new(mem);
    let mut img = [0xFFu8; SEC];
    let mut hist = [0u8; history::BYTES];
    history::push(&[0xFF; history::BYTES], b"sloop", b"2.8.4", &mut hist);
    img[..history::BYTES].copy_from_slice(&hist);
    let mut net = [0u8; config::SIZE];
    check!(config::keep_record(&mut net, b"studio", b"secret-pass", b"http://x/cat/index.sig"));
    relocate::put_settings(&mut img, &net);
    check!(relocate::write_keep(&mut f, b0, size, &img));
    // The first start: a second copy in A (the firmware on the unit writes neither), its keep sector with it.
    check!(relocate::heal(&mut f, &[], &mut buf) == Heal::Mirrored(0));
    check!(boot_pick(&f.mem) == Some((0, app.clone())));
    check!(relocate::read_keep(&mut f, a0, size, &mut buf) == (true, true));
    check!(relocate::keep_ours(&mut f, a0, size) && relocate::keep_ours(&mut f, b0, size));
    // Nothing more to do, nothing written.
    let ops = f.ops;
    check!(relocate::heal(&mut f, &[], &mut buf) == Heal::Fine && f.ops == ops);
    let two = f.mem.clone();

    // SLOOP installed by cable, then played and saved: its save lands on slot A's head. The bootloader runs B.
    sloop_saves(&mut f);
    check!(boot_pick(&f.mem) == Some((1, app.clone())));
    let saved = f.mem.clone();
    // The picker started from B, SLOOP known (its writes): nothing written, its saves untouched.
    let ops = f.ops;
    check!(relocate::heal(&mut f, &sloop, &mut buf) == Heal::Fine && f.ops == ops && f.mem == saved);
    // Another firmware now (writes neither slot), SLOOP's save still in A: not ours, so still nothing written.
    check!(relocate::heal(&mut f, &[], &mut buf) == Heal::Fine && f.ops == ops && f.mem == saved);
    check!(relocate::foreign(&mut f, 1, 0, &mut buf));
    // Slot A blank again (that firmware's clean start, say): the second copy is made again.
    for at in (a0..a0 + n).step_by(SEC) {
        check!(f.erase(at));
    }
    check!(relocate::heal(&mut f, &[], &mut buf) == Heal::Mirrored(0) && boot_pick(&f.mem) == Some((0, app.clone())));
    // Only the head sector blank, the rest of A still the old copy (ours): made again too.
    let mut g = SimFlash::new(two.clone());
    check!(g.erase(a0));
    check!(relocate::heal(&mut g, &[], &mut buf) == Heal::Mirrored(0) && boot_pick(&g.mem) == Some((0, app.clone())));

    // SLOOP installed by cable but not yet saved: the copy in A goes before it does (B stays, runs).
    let mut g = SimFlash::new(two.clone());
    check!(relocate::heal(&mut g, &sloop, &mut buf) == Heal::Evicted(0));
    check!(boot_pick(&g.mem) == Some((1, app.clone())) && g.mem[a0 as usize..(a0 + n) as usize].iter().all(|&b| b == 0xFF));
    check!(g.touched.iter().all(|&t| (a0..a0 + n).contains(&t)));
    // One copy, in A (an older picker's choice), SLOOP on the unit: moved to B.
    let mut one = vec![0xFFu8; FLASH];
    store_picker(&mut one, 0, &app);
    let mut g = SimFlash::new(one.clone());
    check!(relocate::heal(&mut g, &sloop, &mut buf) == Heal::Moved(0, 1) && boot_pick(&g.mem) == Some((1, app.clone())));
    check!(relocate::stored_size(&mut g, a0).is_none());
    // Both slots in the firmware's way (unknown firmware: all of VM): left as it is, said to be at risk.
    let mut g = SimFlash::new(one.clone());
    check!(relocate::heal(&mut g, &[(0x93000, 0x56000)], &mut buf) == Heal::AtRisk(0) && g.ops == 0);
    // The other slot holds someone's data (not blank, not ours): never written.
    let mut other = one.clone();
    other[(b0 + 0x3000) as usize..(b0 + 0x3000) as usize + 100].fill(0x42);
    let mut g = SimFlash::new(other.clone());
    check!(relocate::heal(&mut g, &[], &mut buf) == Heal::Fine && g.ops == 0);
    let mut g = SimFlash::new(other);
    check!(relocate::heal(&mut g, &sloop, &mut buf) == Heal::AtRisk(0) && g.ops == 0);
    // A firmware's save over a keep sector: not ours to write.
    let mut g = SimFlash::new(saved.clone());
    let k = relocate::keep_at(b0, size).unwrap() as usize;
    g.mem[k..k + SEC].fill(0x17);
    check!(!relocate::keep_ours(&mut g, b0, size));
    // An update's old copy goes whole (selfinstall::retire), so the slot is blank for the next second copy.
    let mut g = SimFlash::new(two.clone());
    check!(retire(&mut g, 0) && g.mem[a0 as usize..(a0 + n) as usize].iter().all(|&b| b == 0xFF));

    // A power cut at each erase and program of a mirror, an eviction and a move: a copy the bootloader runs every
    // time, nothing outside the slots' footprints touched, SLOOP's saves never; then a start without a cut finishes.
    let mut single = vec![0xFFu8; FLASH];
    store_picker(&mut single, 1, &app);
    let cases: [(Vec<u8>, &[(u32, u32)], Heal); 3] =
        [(single, &[], Heal::Mirrored(0)), (two.clone(), &sloop, Heal::Evicted(0)), (one.clone(), &sloop, Heal::Moved(0, 1))];
    let mut cuts = 0;
    for (mem, writes, want) in cases.iter() {
        let mut g = SimFlash::new(mem.clone());
        check!(relocate::heal(&mut g, writes, &mut buf) == *want);
        let end = g.mem.clone();
        for cut in 0..g.ops {
            let mut h = SimFlash::new(mem.clone());
            h.cut_after = Some(cut);
            let _ = relocate::heal(&mut h, writes, &mut buf);
            h.dead = false;
            h.cut_after = None;
            check!(boot_pick(&h.mem).is_some_and(|(_, a)| a == app));
            check!(h.touched.iter().all(|&t| (a0..a0 + n).contains(&t) || (b0..b0 + n).contains(&t)));
            let _ = relocate::heal(&mut h, writes, &mut buf);
            check!(h.mem == end);
            cuts += 1;
        }
    }
    println!("heal OK: a second copy, SLOOP's save over slot A passed over (B runs, A made again only once blank), \
              copies out of a firmware's way, {cuts} power cuts");
}

fn relocate_tests() {
    let mut r = Rng(0x51075);
    let mut base = vec![0u8; FLASH];
    base.iter_mut().for_each(|b| *b = r.next() as u8);
    // A picker of 76,000 bytes with its history after it, in the second slot (0xBD000).
    let app = app_file(76_000, 9);
    check!(relocate::footprint(76_000 + 0) <= relocate::SLOT_SIZE && relocate::history_at(0, 76_000).is_some());
    let mut mem = base.clone();
    store_picker(&mut mem, 1, &app);
    let span = relocate::footprint(app.len() as u32);
    let mut buf = [0u8; SEC];
    // Store policy rule 3: slot A full of someone's bytes (random here) is never a place to move to: no room, and a
    // move asked anyway writes nothing.
    let melodee = [(0xCB000u32, 0xE000u32)];
    let mut f = SimFlash::new(mem.clone());
    check!(relocate::plan(&mut f, &melodee, &mut buf) == relocate::Plan::NoRoom(1));
    check!(relocate::relocate(&mut f, 1, 0, &mut buf) == Err(relocate::Error::Foreign) && f.ops == 0 && f.mem == mem);
    // From here slot A is blank (a unit whose firmware never wrote there).
    let a0 = relocate::SLOTS[0] as usize;
    mem[a0..a0 + relocate::SLOT_SIZE as usize].fill(0xFF);
    base[a0..a0 + relocate::SLOT_SIZE as usize].fill(0xFF);
    let mut f = SimFlash::new(mem.clone());
    check!(relocate::active(&mut f, &mut buf) == Some(1));
    check!(boot_pick(&f.mem).map(|p| p.0) == Some(1));
    // A damaged app isn't valid, a damaged head neither.
    let mut bad = SimFlash::new(mem.clone());
    bad.mem[relocate::SLOTS[1] as usize + 16 + 5000] ^= 1;
    check!(relocate::active(&mut bad, &mut buf).is_none() && boot_pick(&bad.mem).is_none());
    // Two slots of 112 KiB at 0x9F000 and 0xBD000 (fm1-bootloader), apart, ending below 0xE0000.
    check!(relocate::SLOTS == [0x9F000, 0xBD000] && relocate::SLOT_SIZE == 0x1C000);
    check!(relocate::SLOTS[0] + relocate::SLOT_SIZE <= relocate::SLOTS[1] && relocate::SLOTS[1] + relocate::SLOT_SIZE == 0xD9000);
    check!(relocate::SLOTS.iter().all(|&s| s + relocate::SLOT_SIZE <= 0xE0000));
    // Plans: out of the way; in it (Melodee's resource region 0xCB000 meets the second slot); in all.
    let everything = [(0x93000u32, 0xE9000 - 0x93000)];
    check!(relocate::plan(&mut f, &[(0x97000, 0x2000)], &mut buf) == relocate::Plan::Stay(1));
    check!(relocate::plan(&mut f, &melodee, &mut buf) == relocate::Plan::Move { from: 1, to: 0 });
    check!(relocate::plan(&mut f, &everything, &mut buf) == relocate::Plan::NoRoom(1));
    // An app area reaching into the first slot, and Melodee's region in the second: no room.
    check!(relocate::plan(&mut f, &[(0x4000, 0xA0000 - 0x4000), (0xCB000, 0xE000)], &mut buf) == relocate::Plan::NoRoom(1));
    check!(relocate::plan(&mut SimFlash::new(base.clone()), &melodee, &mut buf) == relocate::Plan::NotStored);
    // The library's history moves with it.
    let mut hist = [0u8; history::BYTES];
    history::push(&[0xFF; history::BYTES], b"sloop", b"2.8.5", &mut hist);
    let h_at = relocate::history_at(relocate::SLOTS[1], app.len() as u32).unwrap() as usize;
    f.mem[h_at..h_at + SEC].fill(0xFF);
    f.mem[h_at..h_at + history::BYTES].copy_from_slice(&hist);
    mem = f.mem.clone();
    // The move, whole: the new copy runs, the old one doesn't, and nothing but the two slots changed.
    check!(relocate::relocate(&mut f, 1, 0, &mut buf).is_ok());
    check!(boot_pick(&f.mem) == Some((0, app.clone())));
    let new_h = relocate::history_at(relocate::SLOTS[0], app.len() as u32).unwrap() as usize;
    check!(history::count(&f.mem[new_h..new_h + history::BYTES]) == 1);
    let slot_ranges = [(relocate::SLOTS[0] as usize, span as usize), (relocate::SLOTS[1] as usize, span as usize)];
    let outside_same = |m: &[u8]| (0..FLASH / SEC).all(|k| {
        let a = k * SEC;
        slot_ranges.iter().any(|&(s, n)| a >= s && a < s + n) || m[a..a + SEC] == base[a..a + SEC]
    });
    check!(outside_same(&f.mem));
    let move_ops = f.ops;
    // A power cut at every erase and program of the move: always a whole copy the bootloader runs, the same app; and
    // run again, it ends with the picker out of the firmware's way.
    for cut in 0..move_ops {
        let mut f = SimFlash::new(mem.clone());
        f.cut_after = Some(cut);
        check!(relocate::relocate(&mut f, 1, 0, &mut buf).is_err());
        let p = boot_pick(&f.mem);
        check!(p.as_ref().is_some_and(|p| p.1 == app));
        check!(outside_same(&f.mem));
        f.dead = false;
        f.cut_after = None;
        match relocate::plan(&mut f, &melodee, &mut buf) {
            relocate::Plan::Stay(0) => {}
            relocate::Plan::Move { from: 1, to: 0 } => check!(relocate::relocate(&mut f, 1, 0, &mut buf).is_ok()),
            _ => check!(false),
        }
        check!(boot_pick(&f.mem) == Some((0, app.clone())));
    }
    println!("  move of a {} B picker: {move_ops} flash operations, a power cut at each: a whole copy every time", app.len());

    // No free slot: the slots erased (after the long hold, main.rs), so the firmware finds blank flash.
    let mut f = SimFlash::new(mem.clone());
    store_picker(&mut f.mem, 0, &app);
    check!(relocate::erase_all(&mut f).is_ok());
    check!(boot_pick(&f.mem).is_none());
    for &(s, n) in &slot_ranges {
        check!(f.mem[s..s + n].iter().all(|&b| b == 0xFF));
    }
    check!(outside_same(&f.mem));
    // ...only what is provably ours: a head over someone's data (Felucca report step 2: a stale SLP2 head, its body
    // overwritten) and a keep sector with a firmware's saves are left byte for byte.
    let mut f = SimFlash::new(mem.clone());
    store_picker(&mut f.mem, 0, &app);
    let k1 = relocate::keep_at(relocate::SLOTS[1], app.len() as u32).unwrap() as usize;
    f.mem[k1..k1 + SEC].fill(0x5A);
    f.mem[a0 + 0x3000..a0 + 0x3100].fill(0x42);
    let left = f.mem.clone();
    check!(relocate::erase_all(&mut f).is_ok() && boot_pick(&f.mem).is_none());
    check!(f.mem[a0..a0 + relocate::SLOT_SIZE as usize] == left[a0..a0 + relocate::SLOT_SIZE as usize]);
    check!(f.mem[k1..k1 + SEC] == left[k1..k1 + SEC]);
    check!(f.touched.iter().all(|&t| (relocate::SLOTS[1]..relocate::SLOTS[1] + relocate::span(app.len() as u32)).contains(&t)));

    // An install after the move never touches the slot the picker is in: Melodee-like, an app and the resource region
    // over the old slot.
    let mut f = SimFlash::new(mem.clone());
    let app_img: Vec<u8> = (0..8 * SEC).map(|_| r.next() as u8).collect();
    let res: Vec<u8> = (0..14 * SEC).map(|_| r.next() as u8).collect();
    let body = manifest_body(&[(0x4000, app_img.clone(), 0), (0xCB000, res.clone(), 1)], &[]);
    let m = catalog::Manifest::parse(&body).ok().unwrap();
    let mut writes = [(0u32, 0u32); catalog::FOOTPRINT_MOST + catalog::EXTENTS_MOST + 1];
    let nw = m.writes(&mut writes);
    // (Its footprint isn't known here: all of VM, so there's no room. With a footprint, there is.)
    check!(relocate::plan(&mut f, &writes[..nw], &mut buf) == relocate::Plan::NoRoom(1));
    let known = manifest_body_footprint(&[(0x4000, app_img.clone(), 0), (0xCB000, res.clone(), 1)], &[(0x97000, 0x3000)]);
    let m = catalog::Manifest::parse(&known).ok().unwrap();
    let nw = m.writes(&mut writes);
    // Its region (0xCB000) is in the second slot, its footprint (0x97000) clear of the first: to the first.
    check!(relocate::plan(&mut f, &writes[..nw], &mut buf) == relocate::Plan::Move { from: 1, to: 0 });
    check!(relocate::relocate(&mut f, 1, 0, &mut buf).is_ok());
    let before = f.touched.len();
    let image: Vec<u8> = app_img.iter().chain(res.iter()).copied().collect();
    check!(run_install(&m, &mut f, &image, false, 1460).is_ok());
    let slot0 = (relocate::SLOTS[0], span);
    check!(f.touched[before..].iter().all(|&a| !relocate::overlaps(a, SEC as u32, &[slot0])));
    check!(boot_pick(&f.mem) == Some((0, app.clone())));
    // A dry run plans, and writes nothing.
    let mut f = SimFlash::new(mem.clone());
    check!(relocate::plan(&mut f, &writes[..nw], &mut buf) == relocate::Plan::Move { from: 1, to: 0 });
    check!(run_install(&m, &mut f, &image, true, 4096).is_ok() && f.ops == 0 && f.mem == mem);
    println!("relocate OK");
}

/// The keep sector (relocate.rs keep_at): the history and the kept network in one sector after the kept copy; a power
/// cut while it's rewritten loses at most the two, never the picker; an update carries it to the new copy.
fn keep_tests() {
    let mut r = Rng(0x6ee9);
    let base: Vec<u8> = (0..FLASH).map(|_| r.next() as u8).collect();
    let mut buf = [0u8; SEC];
    let mut hist = [0u8; history::BYTES];
    history::push(&[0xFF; history::BYTES], b"sloop", b"2.8.5", &mut hist);
    let mut h2 = [0u8; history::BYTES];
    history::push(&hist, b"drumlab", b"1.0", &mut h2);
    let mut net = [0u8; config::SIZE];
    check!(config::keep_record(&mut net, b"studio", b"secret-pass", b"http://x/cat/index.sig"));
    let mut net2 = [0u8; config::SIZE];
    check!(config::keep_record(&mut net2, b"attic", b"other-pass", b"http://x/cat/index.sig"));
    let ssid = |img: &[u8; SEC]| config::parse(&img[relocate::KEEP_SETTINGS..relocate::KEEP_SETTINGS + config::SIZE]).map(|c| c.ssid.to_vec()).ok();

    // The room: a copy up to a sector short of its slot keeps one (106,380 B and 108,428 B both).
    check!(relocate::footprint(108_428) == relocate::span(108_428) + SEC as u32);
    check!(relocate::keep_at(0, relocate::SLOT_SIZE - relocate::HEAD - SEC as u32).is_some());
    check!(relocate::keep_at(0, relocate::SLOT_SIZE - relocate::HEAD - SEC as u32 + 1).is_none());
    check!(relocate::keep_at(0, 108_428).is_some());

    // A copy of 106,380 B in the second slot, its keep sector at 0xD7000: the history, the network at KEEP_SETTINGS.
    let old = app_file(106_380, 11);
    let mut mem = base.clone();
    store_picker(&mut mem, 1, &old);
    let (b1, n_old) = (relocate::SLOTS[1], old.len() as u32);
    check!(relocate::keep_at(b1, n_old) == Some(0xD7000));
    const NET: usize = 0xD7000 + relocate::KEEP_SETTINGS;
    mem[0xD7000..0xD8000].fill(0xFF);
    mem[0xD7000..0xD7000 + history::BYTES].copy_from_slice(&hist);
    mem[NET..NET + config::SIZE].copy_from_slice(&net);
    let mut f = SimFlash::new(mem.clone());
    check!(relocate::read_keep(&mut f, b1, n_old, &mut buf) == (true, true));
    check!(history::count(&buf) == 1 && ssid(&buf).as_deref() == Some(&b"studio"[..]));
    // Without its network, or without its history: the other alone.
    let mut g = SimFlash::new(mem.clone());
    g.mem[NET..NET + config::SIZE].fill(0xFF);
    check!(relocate::read_keep(&mut g, b1, n_old, &mut buf) == (true, false) && buf[relocate::KEEP_SETTINGS..].iter().all(|&b| b == 0xFF));
    let mut g = SimFlash::new(mem.clone());
    g.mem[0xD7000..0xD7000 + history::BYTES].fill(0xFF);
    check!(relocate::read_keep(&mut g, b1, n_old, &mut buf) == (false, true) && buf[..history::BYTES].iter().all(|&b| b == 0xFF));
    // Garbage in either place (random flash) reads as nothing.
    let mut g = SimFlash::new(base.clone());
    store_picker(&mut g.mem, 1, &old);
    check!(relocate::read_keep(&mut g, b1, n_old, &mut buf) == (false, false));

    // An install's history written: the network stays beside it, in the one sector.
    check!(relocate::read_keep(&mut f, b1, n_old, &mut buf) == (true, true));
    buf[..history::BYTES].copy_from_slice(&h2);
    check!(relocate::write_keep(&mut f, b1, n_old, &buf));
    check!(f.mem[0xD7000 + relocate::KEEP_SETTINGS..0xD7000 + relocate::KEEP_SETTINGS + config::SIZE] == net[..]);
    check!(relocate::read_keep(&mut f, b1, n_old, &mut buf) == (true, true) && history::count(&buf) == 2);
    // A network chosen later replaces it.
    buf[relocate::KEEP_SETTINGS..relocate::KEEP_SETTINGS + config::SIZE].copy_from_slice(&net2);
    check!(relocate::write_keep(&mut f, b1, n_old, &buf));
    check!(relocate::read_keep(&mut f, b1, n_old, &mut buf) == (true, true) && ssid(&buf).as_deref() == Some(&b"attic"[..]) && history::count(&buf) == 2);
    // Nothing but the keep sector was touched, and the picker runs.
    check!(f.touched.iter().all(|&a| a / SEC as u32 == 0xD7000 / SEC as u32));
    check!(boot_pick(&f.mem) == Some((1, old.clone())));

    // A power cut at every erase and program of that rewrite: the picker always runs the same, nothing else changes,
    // and what the sector then gives is either what was there, what was written, or nothing (never a damaged record).
    let before = f.mem.clone();
    check!(relocate::read_keep(&mut f, b1, n_old, &mut buf) == (true, true));
    let was = buf;
    let mut img = was;
    history::push(&h2, b"felucca", b"1.8.3", &mut hist);
    img[..history::BYTES].copy_from_slice(&hist);
    let mut g = SimFlash::new(before.clone());
    check!(relocate::write_keep(&mut g, b1, n_old, &img));
    let ops = g.ops;
    for cut in 0..ops {
        let mut g = SimFlash::new(before.clone());
        g.cut_after = Some(cut);
        check!(!relocate::write_keep(&mut g, b1, n_old, &img));
        g.dead = false;
        g.cut_after = None;
        check!(boot_pick(&g.mem) == Some((1, old.clone())));
        check!((0..FLASH / SEC).all(|k| k * SEC == 0xD7000 || g.mem[k * SEC..(k + 1) * SEC] == before[k * SEC..(k + 1) * SEC]));
        let (h, st) = relocate::read_keep(&mut g, b1, n_old, &mut buf);
        check!(!h || buf[..history::BYTES] == was[..history::BYTES] || buf[..history::BYTES] == img[..history::BYTES]);
        check!(!st || ssid(&buf).as_deref() == Some(&b"attic"[..]));
    }
    println!("  keep sector rewrite: {ops} flash operations, a power cut at each: the picker runs every time");

    // An update: the new picker (108,428 B) into the first slot, then the old copy's keep sector carried
    // over (picker.rs self_install, before the old head goes): the history and the network beside the new copy.
    let new = app_file(108_428, 12);
    let b0 = relocate::SLOTS[0];
    // (Into slot A full of someone's bytes: the keep sector there isn't ours, nothing carried, nothing written.)
    let mut g = SimFlash::new(mem.clone());
    store_picker(&mut g.mem, 0, &new);
    let ops = g.ops;
    check!(!relocate::carry_keep(&mut g, (b1, n_old), (b0, new.len() as u32), &mut buf) && g.ops == ops);
    let blank_a = |m: &mut Vec<u8>| m[b0 as usize..(b0 + relocate::SLOT_SIZE) as usize].fill(0xFF);
    let mut g = SimFlash::new(mem.clone());
    blank_a(&mut g.mem);
    store_picker(&mut g.mem, 0, &new);
    check!(relocate::carry_keep(&mut g, (b1, n_old), (b0, new.len() as u32), &mut buf));
    check!(retire(&mut g, 1));
    check!(boot_pick(&g.mem) == Some((0, new.clone())));
    check!(relocate::read_keep(&mut g, b0, new.len() as u32, &mut buf) == (true, true));
    check!(history::count(&buf) == 1 && history::entry(&buf, 0).0 == b"sloop" && ssid(&buf).as_deref() == Some(&b"studio"[..]));
    let k0 = relocate::keep_at(b0, new.len() as u32).unwrap();
    check!(relocate::settings_at(b0, new.len() as u32) == Some(k0 + relocate::KEEP_SETTINGS as u32) && k0 + SEC as u32 <= b0 + relocate::SLOT_SIZE);
    // Nothing to carry: nothing written.
    let mut e = SimFlash::new(base.clone());
    store_picker(&mut e.mem, 1, &old);
    check!(!relocate::carry_keep(&mut e, (b1, n_old), (b0, new.len() as u32), &mut buf) && e.ops == 0);

    // Erasing the slots (no room): the keep sector goes with its copy.
    let mut g = SimFlash::new(mem.clone());
    check!(relocate::erase_all(&mut g).is_ok() && boot_pick(&g.mem).is_none());
    check!(g.mem[0xD7000..0xD8000].iter().all(|&b| b == 0xFF));
    // A move (relocate.rs): its network and history land in the destination's keep sector (blank slot A).
    let mut g = SimFlash::new(mem.clone());
    blank_a(&mut g.mem);
    check!(relocate::relocate(&mut g, 1, 0, &mut buf).is_ok());
    check!(boot_pick(&g.mem) == Some((0, old.clone())));
    check!(relocate::read_keep(&mut g, b0, n_old, &mut buf) == (true, true) && ssid(&buf).as_deref() == Some(&b"studio"[..]));
    println!("keep OK");
}

/// manifest_body with a footprint block that says what it writes at runtime.
fn manifest_body_footprint(extents: &[(u32, Vec<u8>, u32)], footprint: &[(u32, u32)]) -> Vec<u8> {
    let b = manifest_body(extents, &[]);
    // The footprint block sits after the extents (and no refused chips): count, flags, the runs; then the URL.
    let at = 236 + extents.len() * 16;
    let mut out = b[..at].to_vec();
    out.extend_from_slice(&(footprint.len() as u16).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    for &(a, n) in footprint {
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
    }
    out.extend_from_slice(&b[at + 4..]);
    // The URL's padding to 4 is unchanged: the block is a multiple of 4.
    out
}

/// A manifest with a footprint (None: unknown) and a clean-over list (ids, "*": any other), as sloppy_catalog.py
/// lays them out.
fn manifest_body_clean(extents: &[(u32, Vec<u8>, u32)], footprint: Option<&[(u32, u32)]>, over: &[&str]) -> Vec<u8> {
    let b = manifest_body(extents, &[]);
    let at = 236 + extents.len() * 16;
    let fp = footprint.unwrap_or(&[]);
    let mut out = b[..at].to_vec();
    out.extend_from_slice(&(fp.len() as u16).to_le_bytes());
    out.extend_from_slice(&(u16::from(footprint.is_some()) | if over.is_empty() { 0 } else { 2 }).to_le_bytes());
    for &(a, n) in fp {
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
    }
    if !over.is_empty() {
        out.extend_from_slice(&(over.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        for o in over {
            let h = if *o == "*" { [0u8; 32] } else { sha256::sha256(o.as_bytes()) };
            out.extend_from_slice(&h[..4]);
        }
    }
    out.extend_from_slice(&b[at + 4..]);
    out
}

/// Clean start (install.rs `clean`): which installs force it, what it erases (VM but the picker's slot and the image's
/// own extents; never the boot area, BTIF, USR, key_mac), and a power cut anywhere in it.
fn clean_tests() {
    let mut r = Rng(0xC1EA);
    let app: Vec<u8> = (0..6 * SEC).map(|_| r.next() as u8).collect();
    let res: Vec<u8> = (0..2 * SEC).map(|_| r.next() as u8).collect();
    let extents = [(0x4000u32, app.clone(), 0u32), (0xCB000, res.clone(), 1)];
    let image: Vec<u8> = [app.clone(), res.clone()].concat();
    // Which installs must start clean.
    let body = manifest_body_clean(&extents, None, &["sloop"]);
    let m = catalog::Manifest::parse(&body).ok().unwrap();
    check!(m.clean_over_count == 1 && !m.footprint_known);
    check!(install::clean_forced(&m, Some(b"sloop")) && !install::clean_forced(&m, Some(b"felucca")));
    check!(!install::clean_forced(&m, None) && !install::clean_forced(&m, Some(b"test-fw")));
    let any = manifest_body_clean(&extents, None, &["*"]);
    let ma = catalog::Manifest::parse(&any).ok().unwrap();
    check!(install::clean_forced(&ma, None) && install::clean_forced(&ma, Some(b"felucca")) && !install::clean_forced(&ma, Some(b"test-fw")));
    let none = manifest_body(&extents, &[]);
    let mn = catalog::Manifest::parse(&none).ok().unwrap();
    check!(mn.clean_over_count == 0 && !install::clean_forced(&mn, Some(b"sloop")) && !install::clean_forced(&mn, None));
    // Too many in the list, or cut short: refused.
    let nine = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    check!(catalog::Manifest::parse(&manifest_body_clean(&extents, None, &nine)).is_err());
    check!(catalog::Manifest::parse(&body[..body.len() - 1]).is_err());

    // A unit full of another firmware's data, the picker stored in the first slot (0x9F000).
    let mut old = vec![0u8; FLASH];
    old.iter_mut().for_each(|b| *b = r.next() as u8);
    let picker = app_file(70_000, 3);
    store_picker(&mut old, 0, &picker);
    let keep = Some((relocate::SLOTS[0], relocate::SLOT_SIZE));
    let in_keep = |a: u32| a >= relocate::SLOTS[0] && a < relocate::SLOTS[0] + relocate::SLOT_SIZE;
    let in_ext = |a: u32| extents.iter().any(|e| a >= e.0 && a < e.0 + e.1.len() as u32);
    let vm = catalog::VM_LO..catalog::VM_HI;
    for (name, mm, fp) in [("unknown footprint", &m, None), ("known footprint", &catalog::Manifest::parse(
        &manifest_body_clean(&extents, Some(&[(0x93000, 0x2000), (0xE0000, 0x9000)]), &[])).ok().unwrap(), Some([(0x93000u32, 0x2000u32), (0xE0000, 0x9000)]))]
    {
        // All of VM, whatever the footprint says (install.rs `cleans`).
        let _ = fp;
        let cleaned = |a: u32| vm.contains(&a) && !in_keep(a) && !in_ext(a);
        // A dry run: counts, touches nothing.
        let mut f = SimFlash::new(old.clone());
        let mut buf = [0u8; SEC];
        let would = install::clean(mm, keep, &mut f, &mut buf, true);
        check!(f.touched.is_empty() && f.mem == old);
        // The real one: the head first, then only what it should.
        let n = install::clean(mm, keep, &mut f, &mut buf, false);
        check!(n.is_ok() && would.ok() == n.ok() && f.touched.first() == Some(&0x4000));
        check!(f.touched.iter().all(|&a| a == 0x4000 || cleaned(a)));
        for k in (0..FLASH).step_by(SEC) {
            let a = k as u32;
            let blank = f.mem[k..k + SEC].iter().all(|&b| b == 0xFF);
            if a == 0x4000 || cleaned(a) {
                check!(blank);
            } else {
                check!(f.mem[k..k + SEC] == old[k..k + SEC]);
            }
        }
        check!(boot_pick(&f.mem).map(|p| p.0) == Some(0));
        // Then the image; the picker still there; run again, nothing left to erase.
        check!(run_install(mm, &mut f, &image, false, 1500).is_ok());
        check!(f.mem[0x4000..0x4000 + app.len()] == app[..] && f.mem[0xCB000..0xCB000 + res.len()] == res[..]);
        check!(boot_pick(&f.mem) == Some((0, picker.clone())));
        f.touched.clear();
        check!(install::clean(mm, keep, &mut f, &mut buf, false) == Ok(1) && f.touched == [0x4000]);
        println!("  clean start ({name}): {} sectors erased, the picker's slot and all outside VM untouched", n.ok().unwrap());

        // The power goes after every possible erase: the old firmware can't start (no head), the picker can, and
        // run again (clean, then the image) it ends as an uncut one.
        let total = n.ok().unwrap();
        for cut in 0..total {
            let mut f = SimFlash::new(old.clone());
            f.cut_after = Some(cut);
            check!(install::clean(mm, keep, &mut f, &mut buf, false).is_err());
            f.dead = false;
            f.cut_after = None;
            check!(f.mem[0x4000..0x4000 + SEC] != old[0x4000..0x4000 + SEC]);
            check!(boot_pick(&f.mem) == Some((0, picker.clone())) && f.mem[..0x4000] == old[..0x4000]);
            check!(f.mem[catalog::VM_HI as usize..] == old[catalog::VM_HI as usize..]);
            check!(install::clean(mm, keep, &mut f, &mut buf, false).is_ok() && run_install(mm, &mut f, &image, false, 4096).is_ok());
            for k in (0..FLASH).step_by(SEC) {
                let a = k as u32;
                if cleaned(a) {
                    check!(f.mem[k..k + SEC].iter().all(|&b| b == 0xFF));
                } else if !in_ext(a) {
                    check!(f.mem[k..k + SEC] == old[k..k + SEC]);
                }
            }
            check!(f.mem[0x4000..0x4000 + app.len()] == app[..]);
        }
        println!("  clean start ({name}): power cut at each of {total} erases: picker kept, installs after");
    }
    println!("clean start OK");
}

/// Rev 6's catalog head (catalog.sig): its pages by their SHA-256; refused if malformed.
fn head_tests() {
    let pages: Vec<Vec<u8>> = (0..9u8).map(|k| vec![k; 1000 + usize::from(k)]).collect();
    let mut body = b"SLPYCAT1".to_vec();
    for v in [1u16, 9] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    body.extend_from_slice(&77u32.to_le_bytes());
    body.extend_from_slice(&1_700_000_000u32.to_le_bytes());
    body.extend_from_slice(&[0; 4]);
    for p in &pages {
        body.extend_from_slice(&sha256::sha256(p));
    }
    let h = catalog::Head::parse(&body).ok().unwrap();
    check!(h.pages == 9 && h.serial == 77 && (0..9).all(|p| h.page_sha256(p) == sha256::sha256(&pages[usize::from(p)])));
    check!(catalog::Head::parse(&body[..body.len() - 1]).is_err());
    let mut zero = body.clone();
    zero[10] = 0;
    check!(catalog::Head::parse(&zero[..24]).is_err());
    let mut many = body.clone();
    many[10] = 17;
    check!(catalog::Head::parse(&many).is_err());
    // A page's envelope read without a signature check (it's trusted by its hash).
    let mut file = b"SLPYSIG1".to_vec();
    file.extend_from_slice(&3u32.to_le_bytes());
    file.extend_from_slice(&[0; 68]);
    file.extend_from_slice(b"abc");
    check!(catalog::body(&file).ok() == Some(&b"abc"[..]) && catalog::body(&file[..82]).is_err());
    println!("head OK");
}

/// Self-install and update (selfinstall.rs): the image written with the running picker's settings and the trailer's
/// CRC made again, checked as the bootloader checks it; nothing that checks before the end; an update's old copy kept
/// until the new one checks; slots chosen clear of the firmware's data.
fn selfinstall_tests() {
    // A picker file: an app (APP1 trailer) with an empty record inside, its slot image, the signed package's body.
    let mut app = app_file(70_000, 5);
    let at = 30_000;
    app[at..at + 8].copy_from_slice(config::EMPTY);
    app[at + 8..at + 512].fill(0);
    let body = &app[..app.len() - 8];
    let c = crc16x(body);
    let n = app.len();
    app[n - 4..n - 2].copy_from_slice(&c.to_le_bytes());
    let mut image = relocate::head(app.len() as u32, 1, 13, true).to_vec();
    image.extend_from_slice(&app);
    let sha = sha256::sha256(&image);
    let mut pkg = b"SLPYPKR1".to_vec();
    for v in [1u16, 0] {
        pkg.extend_from_slice(&v.to_le_bytes());
    }
    for v in [10u32, image.len() as u32, 16 + at as u32] {
        pkg.extend_from_slice(&v.to_le_bytes());
    }
    pkg.extend_from_slice(&sha);
    let p = selfinstall::Package::parse(&pkg).unwrap();
    check!(p.version == 10 && p.record_at == 16 + at as u32);
    check!(selfinstall::Package::parse(&pkg[..55]).is_none());
    let mut record = [0u8; config::SIZE];
    check!(config::keep_record(&mut record, b"studio", b"secret-pass", b"http://x/cat/index.sig"));
    // Slots: clear of the firmware's writes and of 0xE0000.., never the one being updated.
    check!(selfinstall::free_slot(&[(0xA0000, 0x1000)], p.bytes, None) == Some(1));
    // Slot B first, A when B is in the way.
    check!(selfinstall::free_slot(&[(0x97000, 0x1000)], p.bytes, None) == Some(1));
    check!(selfinstall::free_slot(&[(0xC0000, 0x1000)], p.bytes, None) == Some(0));
    check!(selfinstall::free_slot(&[(0x93000, 0x56000)], p.bytes, None).is_none());
    check!(selfinstall::free_slot(&[], p.bytes, Some(0)) == Some(1));
    let write = |flash: &mut SimFlash, slot: usize, piece: usize| -> Result<u32, selfinstall::Error> {
        let (mut a, mut b, mut c) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
        let mut w = selfinstall::Writer::new(&p, slot, &record, flash, &mut a, &mut b, &mut c, false)?;
        for chunk in image.chunks(piece) {
            w.feed(flash, chunk)?;
        }
        w.finish(flash)
    };
    let mut base = vec![0x33u8; FLASH];
    // A copy already there (an update's old one), in the second slot.
    let old = app_file(60_000, 8);
    store_picker(&mut base, 1, &old);
    // Slot A full of someone's bytes (0x33): refused before anything is written (store policy rule 3).
    let mut f = SimFlash::new(base.clone());
    check!(write(&mut f, 0, 1500) == Err(selfinstall::Error::Foreign) && f.ops == 0 && f.mem == base);
    check!(!relocate::takes(&mut f, 0) && relocate::takes(&mut f, 1));
    // From here slot A is blank.
    let a0 = relocate::SLOTS[0] as usize;
    base[a0..a0 + relocate::SLOT_SIZE as usize].fill(0xFF);
    let mut f = SimFlash::new(base.clone());
    check!(write(&mut f, 0, 1500).is_ok());
    let mut buf = [0u8; SEC];
    check!(relocate::valid(&mut f, relocate::SLOTS[0], &mut buf));
    let s1 = relocate::SLOTS[0] as usize;
    let stored = &f.mem[s1 + 16..s1 + 16 + app.len()];
    check!(config::parse(&stored[at..at + 512]).is_ok_and(|c| c.ssid == b"studio"));
    check!(stored[..at] == app[..at] && stored[at + 512..n - 8] == app[at + 512..n - 8]);
    check!(f.mem[..relocate::SLOTS[0] as usize] == base[..relocate::SLOTS[0] as usize]);
    check!(boot_pick(&f.mem).is_some_and(|b| b.0 == 0));
    check!(retire(&mut f, 1) && !relocate::valid(&mut f, relocate::SLOTS[1], &mut buf));
    // Damaged on the way: no copy that checks.
    let mut bad = image.clone();
    bad[50_000] ^= 1;
    let mut f = SimFlash::new(base.clone());
    let (mut a, mut b, mut c) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
    let mut w = selfinstall::Writer::new(&p, 0, &record, &mut f, &mut a, &mut b, &mut c, false).unwrap();
    for chunk in bad.chunks(4096) {
        let _ = w.feed(&mut f, chunk);
    }
    check!(w.finish(&mut f) == Err(selfinstall::Error::Image) && !relocate::valid(&mut f, relocate::SLOTS[0], &mut buf));
    // A power cut at every erase and program: the new copy checks only when whole; the old one checks all along.
    let mut cuts = 0;
    for cut in 0..60 {
        let mut f = SimFlash::new(base.clone());
        f.cut_after = Some(cut);
        let r = write(&mut f, 0, 4096);
        f.dead = false;
        f.cut_after = None;
        check!(relocate::valid(&mut f, relocate::SLOTS[1], &mut buf));
        check!(r.is_ok() == relocate::valid(&mut f, relocate::SLOTS[0], &mut buf));
        check!(boot_pick(&f.mem).is_some());
        cuts += usize::from(r.is_err());
    }
    println!("selfinstall OK ({cuts} power cuts: the old copy checked through every one)");
}

/// Store policy rule 3, the Felucca case (observed on a unit): Felucca 1.8.4 keeps projects at
/// [0x97000, 0x9F000), FM6 presets at 0x9F000, samples USR1-3 at [0xA0000, 0xDC000) (over both slots), preset banks
/// up to 0xE0000; its catalog footprint says only [0xE0000, 0xE9000). A leftover SLP2 head at 0x9F000 over that data
/// (report step 2), and a copy whose body Felucca's uploads overwrote (step 4). Every write path of the picker: nothing
/// outside blank-or-ours is erased or programmed, ever.
fn felucca_tests() {
    use install::Nor;
    let (a0, b0) = (relocate::SLOTS[0], relocate::SLOTS[1]);
    let fel = [(0xE0000u32, 0x9000u32)];
    let mut r = Rng(0xFE1);
    let mut unit = vec![0xFFu8; FLASH];
    // Felucca's data: projects, presets copy A, three samples (a header each, then the data), preset banks.
    for (at, n) in [(0x97000usize, 0x8000usize), (0x9F000, 0x1000), (0xA0000, 0x14000), (0xB4000, 0x14000), (0xC8000, 0x14000), (0xDC000, 0x4000)] {
        unit[at..at + n].iter_mut().for_each(|b| *b = r.next() as u8);
    }
    for (k, at) in [0xA0000usize, 0xB4000, 0xC8000].iter().enumerate() {
        unit[*at..at + 8].copy_from_slice(&[b'U', b'S', b'R', b'1' + k as u8, 0, 0, 1, 0]);
    }
    // A copy from an earlier install (108,552 B, report "Versions"), its head left at 0x9F000; its body overwritten.
    let app = app_file(108_552, 77);
    let size = app.len() as u32;
    let mut stale = unit.clone();
    stale[a0 as usize..a0 as usize + 16].copy_from_slice(&relocate::head(size, 1, 13, true));
    let mut buf = [0u8; SEC];
    let same = |f: &SimFlash, before: &[u8]| f.ops == 0 && f.mem == before;

    // The head parses, but the copy doesn't check: not ours, nothing of slot A is.
    let mut f = SimFlash::new(stale.clone());
    check!(relocate::stored_size(&mut f, a0) == Some(size) && !relocate::valid(&mut f, a0, &mut buf));
    check!(relocate::owned(&mut f, 0) == 0 && relocate::owned(&mut f, 1) == 0);
    check!(relocate::claimable(&mut f, a0, None, 0) == relocate::Claim::Foreign);
    check!(!relocate::takes(&mut f, 0) && !relocate::takes(&mut f, 1));
    // Step 1, the first keep (the /get keep, keep before an install, a self-update into another slot): no slot by
    // flash content, though the footprint says B is free; the Writer refuses both slots before any write.
    check!(selfinstall::free_slot(&fel, size + 16, None) == Some(1));
    check!(selfinstall::free_slot_where(&fel, size + 16, None, |i| relocate::takes(&mut f, i)).is_none());
    let (pkg, image, record) = picker_package(&app);
    let p = selfinstall::Package::parse(&pkg).unwrap();
    for slot in [0, 1] {
        let (mut x, mut y, mut z) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
        check!(selfinstall::Writer::new(&p, slot, &record, &mut f, &mut x, &mut y, &mut z, false).err() == Some(selfinstall::Error::Foreign));
    }
    check!(same(&f, &stale));
    // ...also when the slot's first sector happens to be blank (a sample shorter than its zone): it stops at the first
    // sector that isn't, and erases again what it wrote into blank flash. Nothing of Felucca's changed.
    let mut hole = unit.clone();
    hole[b0 as usize..b0 as usize + SEC].fill(0xFF);
    hole[b0 as usize + SEC..b0 as usize + 3 * SEC].fill(0xFF);
    let mut f = SimFlash::new(hole.clone());
    let (mut x, mut y, mut z) = ([0u8; SEC], [0u8; SEC], [0u8; SEC]);
    let mut w = selfinstall::Writer::new(&p, 1, &record, &mut f, &mut x, &mut y, &mut z, false).ok().unwrap();
    let fed = image.chunks(1460).try_for_each(|c| w.feed(&mut f, c));
    check!(fed == Err(selfinstall::Error::Foreign) && f.mem == hole && relocate::stored_size(&mut f, b0).is_none());
    check!(f.touched.iter().all(|&t| (b0..b0 + 3 * SEC as u32).contains(&t)));

    // Step 2: our copy in B (written there before this fix), the stale head in A over USR1/USR2. A start (retire the
    // other copy, heal a second copy), a move, Remove: nothing in A, ever.
    let mut two = stale.clone();
    two[b0 as usize..(b0 + relocate::SLOT_SIZE) as usize].fill(0xFF);
    store_picker(&mut two, 1, &app);
    let mut f = SimFlash::new(two.clone());
    check!(relocate::owned(&mut f, 1) == relocate::footprint(size) && relocate::owned(&mut f, 0) == 0);
    check!(!relocate::retire_other(&mut f, 1, &mut buf));
    for writes in [&[][..], &fel[..], &[(0x93000u32, 0x56000u32)][..]] {
        let h = relocate::heal(&mut f, writes, &mut buf);
        check!(matches!(h, relocate::Heal::Fine | relocate::Heal::AtRisk(1)));
    }
    check!(relocate::foreign(&mut f, 1, 0, &mut buf));
    check!(relocate::evict(&mut f, 0, 1, &mut buf).is_err());
    check!(relocate::plan(&mut f, &[(0xC0000, 0x1000)], &mut buf) == relocate::Plan::NoRoom(1));
    check!(relocate::relocate(&mut f, 1, 0, &mut buf) == Err(relocate::Error::Foreign));
    check!(relocate::copy(&mut f, 1, 0, &mut buf) == Err(relocate::Error::Foreign));
    check!(same(&f, &two));
    // The keep sector beside B: blank, so ours to write; a firmware's save there: not.
    let k = relocate::keep_at(b0, size).unwrap();
    let mut img = [0xFFu8; SEC];
    let mut hist = [0u8; history::BYTES];
    history::push(&[0xFF; history::BYTES], b"felucca", b"1.8.4", &mut hist);
    img[..history::BYTES].copy_from_slice(&hist);
    let mut g = SimFlash::new(two.clone());
    check!(relocate::write_keep(&mut g, b0, size, &img) && g.touched.iter().all(|&t| t / SEC as u32 == k / SEC as u32));
    let mut saved = two.clone();
    saved[k as usize..k as usize + SEC].iter_mut().for_each(|b| *b = r.next() as u8);
    let mut g = SimFlash::new(saved.clone());
    check!(!relocate::keep_ours(&mut g, b0, size) && !relocate::write_keep(&mut g, b0, size, &img) && same(&g, &saved));
    // A history magic in place but a firmware's bytes elsewhere in the sector: not ours either.
    saved[k as usize..k as usize + history::BYTES].copy_from_slice(&hist);
    let mut g = SimFlash::new(saved.clone());
    check!(!relocate::keep_ours(&mut g, b0, size) && !relocate::write_keep(&mut g, b0, size, &img) && same(&g, &saved));
    // Remove / NoRoom (erase_all): B's copy goes (its span, the keep sector with the firmware's save stays); A stays.
    let mut g = SimFlash::new(saved.clone());
    check!(relocate::erase_all(&mut g).is_ok() && boot_pick(&g.mem).is_none());
    check!(g.touched.iter().all(|&t| (b0..b0 + relocate::span(size)).contains(&t)));
    check!(g.mem[a0 as usize..b0 as usize] == saved[a0 as usize..b0 as usize] && g.mem[k as usize..k as usize + SEC] == saved[k as usize..k as usize + SEC]);
    // After erase_all nothing more beside where the copy was (the install's history): refused.
    let mut g = SimFlash::new(two.clone());
    check!(relocate::erase_all(&mut g).is_ok());
    let after = g.mem.clone();
    let ops = g.ops;
    check!(!relocate::write_keep(&mut g, b0, size, &img) && g.ops == ops && g.mem == after);

    // Step 4: one copy left in A, its head intact, its body overwritten by Felucca's uploads (BAD SLOPPYLOOPS APP);
    // B holds USR2/USR3. No start-up clean-up, Remove, heal or keep erases anything of A or B.
    let mut four = unit.clone();
    four[a0 as usize..a0 as usize + 16].copy_from_slice(&relocate::head(size, 2, 13, true));
    four[a0 as usize + 16..a0 as usize + SEC].copy_from_slice(&app[..SEC - 16]);
    let mut f = SimFlash::new(four.clone());
    check!(!relocate::valid(&mut f, a0, &mut buf) && relocate::active(&mut f, &mut buf).is_none());
    check!(relocate::erase_all(&mut f).is_ok() && !relocate::retire_other(&mut f, 1, &mut buf) && !relocate::retire_other(&mut f, 0, &mut buf));
    check!(relocate::heal(&mut f, &fel, &mut buf) == relocate::Heal::NotStored);
    check!(selfinstall::free_slot_where(&fel, size + 16, None, |i| relocate::takes(&mut f, i)).is_none());
    check!(same(&f, &four));
    println!("felucca OK: a stale SLP2 head and a copy with a body overwritten are not ours; the first keep, a \
              self-update, heal, retire, a move, evict, Remove/erase_all and write_keep never touch Felucca's data");
}

/// A signed-package body, its slot image and a settings record for selfinstall::Writer, around `app` (an APP1 file).
fn picker_package(app0: &[u8]) -> (Vec<u8>, Vec<u8>, [u8; config::SIZE]) {
    let mut app = app0.to_vec();
    let at = 30_000;
    app[at..at + 8].copy_from_slice(config::EMPTY);
    app[at + 8..at + 512].fill(0);
    let n = app.len();
    let c = crc16x(&app[..n - 8]);
    app[n - 4..n - 2].copy_from_slice(&c.to_le_bytes());
    let mut image = relocate::head(n as u32, 1, 13, true).to_vec();
    image.extend_from_slice(&app);
    let mut pkg = b"SLPYPKR1".to_vec();
    for v in [1u16, 0] {
        pkg.extend_from_slice(&v.to_le_bytes());
    }
    for v in [10u32, image.len() as u32, 16 + at as u32] {
        pkg.extend_from_slice(&v.to_le_bytes());
    }
    pkg.extend_from_slice(&sha256::sha256(&image));
    let mut record = [0u8; config::SIZE];
    check!(config::keep_record(&mut record, b"studio", b"secret-pass", b"http://x/cat/index.sig"));
    (pkg, image, record)
}

/// The dry run's key script (keyscript.rs): what it does when, on a 1 ms tick.
fn keyscript_tests() {
    use keyscript::Ev;
    let text = b"wait 100; next x3 every 150 ;sel +5 every 100; sel -4; type ab; hold play 1200; bogus; end; next";
    let mut s = keyscript::Script::new(text);
    let mut got = vec![];
    // Nothing until the home screen is drawn (its clock starts then).
    check!((0..500u32).all(|t| s.tick(t).is_none()));
    s.event(keyscript::Gate::Idle, 0);
    check!(s.tick(1).is_none());
    s.event(keyscript::Gate::Home, 0);
    for t in 0..6000u32 {
        if let Some((e, _)) = s.tick(t) {
            got.push((t, e));
        }
    }
    let presses: Vec<(u32, Ev)> = got.iter().copied().filter(|g| g.1 != Ev::Hold(0, 0)).collect();
    let want = [
        (100, Ev::Hold(keyscript::NEXT, 0)), (250, Ev::Hold(keyscript::NEXT, 0)), (400, Ev::Hold(keyscript::NEXT, 0)),
        (490, Ev::Turn(0, 1)), (590, Ev::Turn(0, 1)), (690, Ev::Turn(0, 1)), (790, Ev::Turn(0, 1)), (890, Ev::Turn(0, 1)),
        (891, Ev::Turn(0, -4)),
    ];
    check!(presses.len() > want.len() && presses[..want.len()].iter().zip(want.iter()).all(|(a, b)| a == b) || {
        println!("  keyscript: {:?}", &presses[..presses.len().min(14)]);
        false
    });
    // Then a, b (piano keys 0 and 1, 250 ms apart), PLAY held 1.2 s, and after `end` (the last `next` never comes)
    // REC every 400 ms until the picker ends; every press let go.
    let rest: Vec<Ev> = presses[want.len()..].iter().map(|p| p.1).collect();
    check!(rest[..3] == [Ev::Hold(0, 1), Ev::Hold(0, 2), Ev::Hold(keyscript::PLAY, 0)]);
    check!(rest[3..].iter().all(|&e| e == Ev::Hold(keyscript::REC, 0)) && rest.len() > 5 && s.done);
    let play = got.iter().position(|g| g.1 == Ev::Hold(keyscript::PLAY, 0)).unwrap();
    check!(got[play + 1].1 == Ev::Hold(0, 0) && got[play + 1].0 - got[play].0 == 1200);
    // `wait home` and `wait idle`: until the picker says so.
    let mut s = keyscript::Script::new(b"wait idle; next; wait home; prev");
    s.event(keyscript::Gate::Home, 10);
    check!((10..1000u32).all(|t| s.tick(t).is_none()));
    s.event(keyscript::Gate::Idle, 1000);
    check!(s.tick(1000).is_some_and(|e| e.0 == Ev::Hold(keyscript::NEXT, 0)));
    check!((1001..3000u32).filter_map(|t| s.tick(t)).all(|e| e.0 == Ev::Hold(0, 0)));
    s.event(keyscript::Gate::Home, 3000);
    check!(s.tick(3000).is_some_and(|e| e.0 == Ev::Hold(keyscript::PREV, 0)));
    // A wait that nothing ends runs out after GATE_MS, and the script goes on.
    let mut s = keyscript::Script::new(b"wait idle; next");
    s.event(keyscript::Gate::Home, 0);
    check!((0..keyscript::GATE_MS).all(|t| s.tick(t).is_none()));
    check!(s.tick(keyscript::GATE_MS).is_some_and(|e| e.0 == Ev::Hold(keyscript::NEXT, 0)) && s.gave_up == 1);
    println!("keyscript OK");
}

// ---- the keys a build accepts ----

/// A signed file as sloppy_catalog.py makes it, signed with seed's key.
fn signed_with(seed: &[u8; 32], body: &[u8]) -> Vec<u8> {
    let kp = salty::Keypair::from(seed);
    let public = kp.public.to_bytes();
    let mut f = b"SLPYSIG1".to_vec();
    f.extend_from_slice(&(body.len() as u32).to_le_bytes());
    f.extend_from_slice(&catalog::key_id(&public));
    f.extend_from_slice(&kp.sign(body).to_bytes());
    f.extend_from_slice(body);
    f
}

fn key_list_tests() {
    // The lists as built: release exactly the two production keys, development those and the dev key.
    check!(sig::RELEASE_KEYS.len() == 2 && sig::DEV_KEYS[..2] == sig::RELEASE_KEYS && sig::DEV_KEYS[2] == sig::DEV_KEY);
    check!(hex(&sig::RELEASE_KEYS[0]).starts_with("f217419e") && hex(&sig::RELEASE_KEYS[1]).starts_with("5aa55d4d"));
    check!(!sig::RELEASE_KEYS.contains(&sig::DEV_KEY));
    // This test is built both ways (sloppy_host, sloppy_release_host): each must list what its build accepts.
    check!(sig::keys() == if cfg!(sloppy_release) { &sig::RELEASE_KEYS[..] } else { &sig::DEV_KEYS[..] });
    check!(cfg!(sloppy_release) != sig::keys().contains(&sig::DEV_KEY));
    // Throwaway keys standing in (the production private keys aren't here): "prod" current and next, "dev", unknown.
    let seeds: [[u8; 32]; 4] = [[1; 32], [2; 32], [3; 32], [4; 32]];
    let public: Vec<[u8; 32]> = seeds.iter().map(|s| salty::Keypair::from(s).public.to_bytes()).collect();
    let release = [public[0], public[1]];
    let dev = [public[0], public[1], public[2]];
    let body = b"SLPYIDX1 any body";
    for (signer, in_release, in_dev) in [(0, true, true), (1, true, true), (2, false, true), (3, false, false)] {
        let f = signed_with(&seeds[signer], body);
        let r = catalog::open(&f, &release, sig::verify);
        let d = catalog::open(&f, &dev, sig::verify);
        check!(r.is_ok() == in_release && d.is_ok() == in_dev);
        if !in_release {
            check!(r.err() == Some(catalog::Error::Key));
        }
        // A key id that names a listed key, over another key's signature: refused by the signature.
        let mut forged = f.clone();
        forged[12..16].copy_from_slice(&catalog::key_id(&public[0]));
        check!(signer == 0 || catalog::open(&forged, &release, sig::verify).err() == Some(catalog::Error::Signature));
    }
    // The real development key's catalog (the generator's, tests/sloppy_test.py makes its own) goes through dev lists
    // only: no production private key signs anything here.
    println!("keys OK");
}

// ---- the directory, and the library's history ----

/// An index entry (320 bytes) with what the directory reads.
fn entry_bytes(id: &str, name: &str, author: &str, tags: u32, rank: u16, added: u32, category: u8, flags: u32) -> Vec<u8> {
    let f = |s: &str, n: usize| {
        let mut v = s.as_bytes().to_vec();
        v.resize(n, 0);
        v
    };
    let mut e = f(id, 32);
    e.extend(f(name, 32));
    e.extend(f("line", 64));
    e.extend(f("1.0", 16));
    e.extend_from_slice(&585_728u32.to_le_bytes());
    e.extend_from_slice(&4920u32.to_le_bytes());
    e.extend_from_slice(&[9u8; 32]);
    e.extend_from_slice(&0x8f000u32.to_le_bytes());
    e.extend_from_slice(&[rank as u8; 32]);
    e.extend_from_slice(&flags.to_le_bytes());
    e.extend(f(author, 32));
    e.extend_from_slice(&tags.to_le_bytes());
    e.extend_from_slice(&rank.to_le_bytes());
    e.extend_from_slice(&1u16.to_le_bytes());
    e.extend_from_slice(&added.to_le_bytes());
    e.extend_from_slice(&3000u32.to_le_bytes());
    e.extend_from_slice(&[7u8; 32]);
    e.extend_from_slice(&0u32.to_le_bytes());
    e.extend_from_slice(&[category, 1, 0, 0]);
    e.extend_from_slice(&[0u8; 8]);
    assert_eq!(e.len(), 320);
    e
}

fn index_of(entries: &[Vec<u8>], page: u16, pages: u16) -> Vec<u8> {
    let mut b = b"SLPYIDX1".to_vec();
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    b.extend_from_slice(&[0u8; 12]);
    b.extend_from_slice(&page.to_le_bytes());
    b.extend_from_slice(&pages.to_le_bytes());
    b.extend_from_slice(&[0u8; 4]);
    for e in entries {
        b.extend_from_slice(e);
    }
    b
}

fn dir_tests() {
    // 300 firmwares in 7 pages of 48, as the full catalog: all fit in the room the unit gives the directory.
    let mut r = Rng(77);
    let all: Vec<Vec<u8>> = (0..300).map(|k| {
        let name = format!("{}{} {}", (b'A' + (r.below(26) as u8)) as char, ["rum", "ynth", "elta", "oop"][k % 4], k);
        entry_bytes(&format!("fw-{k}"), &name, &format!("maker{}", k % 13), 1 << (k % 12), if k % 5 == 0 { 0 } else { k as u16 },
            1_600_000_000 + k as u32 * 86_400, (k % 7) as u8 + 1, if k % 10 == 3 { catalog::FLAG_NOT_UC25HQ80 } else if k % 10 == 4 { dir::FLAG_NO_PICKER_ROOM } else { 0 })
    }).collect();
    let mut buf = vec![0u8; 40 * 1024];
    let mut d = dir::Dir::new(&mut buf);
    for (p, chunk) in all.chunks(48).enumerate() {
        let body = index_of(chunk, p as u16, 7);
        let ix = catalog::Index::parse(&body).ok().unwrap();
        check!(ix.page == p as u16 && ix.pages == 7);
        for k in 0..ix.count {
            check!(d.add(&ix.entry(k), p as u8, k as u8, false));
        }
    }
    check!(d.count == 300 && d.left_out == 0);
    println!("  directory: 300 firmwares in {} B ({} B each)", d.bytes_used(), d.bytes_used() / 300);
    check!(d.bytes_used() < 30 * 1024);
    let rec = d.get(123);
    check!(rec.id == b"fw-123" && rec.page == 2 && rec.slot == 27 && rec.category == (123 % 7) as u8 + 1);
    check!(d.get(13).flags & dir::NOT_THIS_CHIP != 0 && d.get(12).flags & dir::NOT_THIS_CHIP == 0);
    // A firmware with no picker slot free next to it (index flag bit 2): its record says so, for the list's warning.
    check!(d.get(14).flags & dir::NO_PICKER_ROOM != 0 && d.get(13).flags & dir::NO_PICKER_ROOM == 0 && d.get(15).flags & dir::NO_PICKER_ROOM == 0);
    // Search: by name (those starting with it first), author, tag; nothing; empty is all.
    let mut out = vec![0u16; dir::MOST];
    let n = d.search(b"elta", &mut out);
    check!(n == 75 && (0..n).all(|k| dir::contains(d.get(usize::from(out[k])).name, b"elta")));
    let n = d.search(b"maker12", &mut out);
    check!(n > 0 && (0..n).all(|k| d.get(usize::from(out[k])).author == b"maker12"));
    check!(d.search(b"Drums", &mut out) >= 25);
    check!(d.search(b"qqqzz", &mut out) == 0);
    check!(d.search(b"", &mut out) == 300);
    // Ranked first within the matches.
    let n = d.search(b"oop", &mut out);
    let ranks: Vec<u16> = (0..n).map(|k| d.get(usize::from(out[k])).rank).filter(|&r| r != 0).collect();
    check!(ranks.windows(2).all(|w| w[0] <= w[1]));
    // A-Z: in order; letter jumps go to the next letter's first and back.
    let mut az = vec![0u16; dir::MOST];
    let n = d.a_to_z(&mut az);
    check!(n == 300);
    let first = |k: usize| d.get(usize::from(az[k])).name[0].to_ascii_lowercase();
    check!((1..n).all(|k| first(k - 1) <= first(k)));
    let j = d.letter_jump(&az[..n], 0, 1);
    check!(first(j) > first(0) && first(j - 1) == first(0));
    let back = d.letter_jump(&az[..n], j, -1);
    check!(back == 0);
    // The carousel's pages: Popular by rank (the best dir::TOP), New newest first, a tag's all by rank, A-Z all.
    let mut items = vec![0u16; dir::MOST];
    let k = d.cat(dir::Cat::Popular, &mut items);
    let pop: Vec<u16> = items[..k].iter().map(|&i| d.get(usize::from(i)).rank).collect();
    check!(k == dir::TOP && pop.windows(2).all(|w| w[0] < w[1]) && pop[0] == 1);
    let k = d.cat(dir::Cat::New, &mut items);
    let new: Vec<u16> = items[..k].iter().map(|&i| d.get(usize::from(i)).added_days).collect();
    check!(k == dir::TOP && new.windows(2).all(|w| w[0] >= w[1]));
    for &c in &dir::CATS {
        let dir::Cat::Tag(t) = c else { continue };
        let k = d.cat(c, &mut items);
        let all = (0..d.count).filter(|&i| d.get(i).tags >> t & 1 != 0).count();
        let ranks: Vec<u32> = items[..k].iter().map(|&i| { let r = d.get(usize::from(i)).rank; if r == 0 { u32::MAX } else { u32::from(r) } }).collect();
        check!(k == all && k > 0 && ranks.windows(2).all(|w| w[0] <= w[1]) && items[..k].iter().all(|&i| d.get(usize::from(i)).tags >> t & 1 != 0));
        check!(!c.title().is_empty());
    }
    check!(d.cat(dir::Cat::AToZ, &mut items) == n && d.cat(dir::Cat::Library, &mut items) == 0);
    // 640 (the catalog is growing past 500), with texts as long as the real catalog's on average (its 298 take 64
    // bytes each: id ~10, name ~12, author ~13), in the room the unit gives it (main.rs DIR_BYTES, about 46 KB in the
    // install build): none left out, and search and A-Z over all of them.
    let big: Vec<Vec<u8>> = (0..640).map(|k| entry_bytes(&format!("fw-{k:04}-x"), &format!("Firmware {k:04}"),
        &format!("Maker Name {}", k % 50), 1 << (k % 12), k as u16, 1_600_000_000, 1, 0)).collect();
    let mut buf = vec![0u8; 46 * 1024];
    let mut d3 = dir::Dir::new(&mut buf);
    for (p, chunk) in big.chunks(48).enumerate() {
        let body = index_of(chunk, p as u16, 14);
        let ix = catalog::Index::parse(&body).ok().unwrap();
        for k in 0..ix.count {
            d3.add(&ix.entry(k), p as u8, k as u8, false);
        }
    }
    println!("  directory: 640 firmwares (typical names) in {} B, {} left out", d3.bytes_used(), d3.left_out);
    check!(d3.count == 640 && d3.left_out == 0);
    let mut out = vec![0u16; dir::MOST];
    check!(d3.search(b"firmware 063", &mut out) == 10 && d3.a_to_z(&mut out) == 640);
    // Too little room: it says how many were left out.
    let mut small = vec![0u8; 2000];
    let mut d2 = dir::Dir::new(&mut small);
    let body = index_of(&all[..48], 0, 1);
    let ix = catalog::Index::parse(&body).ok().unwrap();
    for k in 0..ix.count {
        d2.add(&ix.entry(k), 0, k as u8, false);
    }
    check!(d2.count + d2.left_out == 48 && d2.left_out > 0);
    println!("dir OK");
}

fn history_tests() {
    let mut h = [0u8; history::BYTES];
    let blank = [0xFFu8; history::BYTES];
    check!(!history::valid(&blank) && history::count(&blank) == 0);
    history::push(&blank, b"sloop", b"2.8.5", &mut h);
    check!(history::count(&h) == 1 && history::entry(&h, 0) == (&b"sloop"[..], &b"2.8.5"[..]));
    let mut h2 = [0u8; history::BYTES];
    history::push(&h, b"felucca", b"1.8.3", &mut h2);
    history::push(&h2, b"sloop", b"2.8.6", &mut h);
    // The newest first, no repeats.
    check!(history::count(&h) == 2 && history::entry(&h, 0) == (&b"sloop"[..], &b"2.8.6"[..]) && history::entry(&h, 1).0 == b"felucca");
    for k in 0..20 {
        history::push(&h, format!("fw{k}").as_bytes(), b"1", &mut h2);
        h = h2;
    }
    check!(history::count(&h) == history::MOST && history::entry(&h, 0).0 == b"fw19");
    // Where it goes: after the stored picker in its slot, if there's room for a sector.
    check!(relocate::history_at(0x93000, 60_000).is_some_and(|at| at == 0x93000 + relocate::span(60_000)));
    check!(relocate::history_at(0x93000, relocate::SLOT_SIZE - 16 - 1000).is_none());
    println!("history OK");
}

fn crc(b: &[u8]) -> u32 {
    config::crc32(0, b)
}

/// One fetch over the world: the body, or the error; and the simulated time it took.
fn fetch(net: &mut Net, link: &mut SimLink, url: &str) -> (Result<Vec<u8>, Error>, i64) {
    let t0 = link.w.now_us;
    let mut got = Vec::new();
    let r = net.get(link, url.as_bytes(), &mut |b| {
        got.extend_from_slice(b);
        true
    });
    let dt = link.w.now_us - t0;
    (r.map(|n| {
        check!(n as usize == got.len());
        got
    }), dt)
}

/// One connection for many GETs when the server keeps it (HTTP/1.1); a kept connection the server dropped while idle is
/// noticed and the GET made again; an HTTP/1.0 server (as python's http.server) gets a connection each.
fn keep_alive_tests() {
    for (keep, idle_close, loss) in [(true, None, 0), (true, None, 30), (true, Some(2_000_000i64), 0), (false, None, 0)] {
        let mut link = SimLink { w: World::new(loss, 0, false), st: Station { mac: STA, bssid: BSSID, protect: true, seq: 0 }, drops: [0; 6], sent: 0, received: 0 };
        link.w.server.keep_alive = keep;
        link.w.server.idle_close_us = idle_close;
        let lease = Lease { mac: STA, ip: u32::from_be_bytes(STA_IP), netmask: 0xFFFF_FF00, gateway: u32::from_be_bytes(SERVER_IP), dns: u32::from_be_bytes(SERVER_IP) };
        let storage: &'static mut Storage<'static> = Box::leak(Box::new(Storage::new()));
        let mut net = Net::new(storage, &mut link, &lease, 5);
        let base = "http://192.168.4.1:8080";
        let (mut reused, t0) = (0, link.w.now_us);
        for k in 0..8 {
            if idle_close.is_some() && k == 4 {
                // Idle long enough for the server to drop the kept connection.
                for _ in 0..20_000 {
                    link.w.step();
                }
            }
            let path = if k % 2 == 0 { "/small" } else { "/big" };
            let (r, _) = fetch(&mut net, &mut link, &format!("{base}{path}"));
            let want = if k % 2 == 0 { b"hello".to_vec() } else { body(300_000, 1) };
            check!(r.ok().as_ref() == Some(&want));
            reused += u32::from(net.last_reused);
        }
        let accepts = link.w.server.accepts;
        println!("  keep-alive server {keep}, idle close {idle_close:?}, loss {loss}/1000: 8 GETs on {accepts} connections \
            ({reused} reused), {} ms simulated", (link.w.now_us - t0) / 1000);
        match (keep, idle_close) {
            (true, None) => check!(accepts == 1 && reused == 7),
            (true, Some(_)) => check!(accepts == 2 && reused == 6),
            _ => check!(accepts == 8 && reused == 0),
        }
    }
    println!("keep-alive OK");
}

/// One session as long as a browse of the whole catalog: 600 GETs over more than four minutes simulated (past the
/// 60 s ARP lifetime several times), with loss, noise, idle stretches, and the server closing idle kept connections:
/// every GET must come back whole. (The full catalog's run broke here: a new connection reset at once when an ARP
/// entry expired, every 60 s.)
fn long_session_tests() {
    for (keep, idle_close, says) in [(false, None, true), (false, None, false), (true, Some(10_000_000i64), true)] {
        let mut link = SimLink { w: World::new(20, 5, true), st: Station { mac: STA, bssid: BSSID, protect: true, seq: 0 }, drops: [0; 6], sent: 0, received: 0 };
        link.w.server.keep_alive = keep;
        link.w.server.idle_close_us = idle_close;
        link.w.server.says_close = says;
        let lease = Lease { mac: STA, ip: u32::from_be_bytes(STA_IP), netmask: 0xFFFF_FF00, gateway: u32::from_be_bytes(SERVER_IP), dns: u32::from_be_bytes(SERVER_IP) };
        let storage: &'static mut Storage<'static> = Box::leak(Box::new(Storage::new()));
        let mut net = Net::new(storage, &mut link, &lease, 99);
        let (t0, mut failed, mut reused, big) = (link.w.now_us, 0, 0, body(300_000, 1));
        for k in 0..600 {
            if k % 40 == 39 {
                // Idle a while: about 12 s.
                for _ in 0..60_000 {
                    link.w.step();
                }
            }
            let (path, want): (&str, &[u8]) = if k % 25 == 0 { ("/big", &big) } else { ("/small", b"hello") };
            let host = if k % 2 == 0 { "http://catalog.test:8080" } else { "http://192.168.4.1:8080" };
            let (r, _) = fetch(&mut net, &mut link, &format!("{host}{path}"));
            reused += u32::from(net.last_reused);
            if r.as_deref().ok() != Some(want) {
                failed += 1;
                if failed <= 3 {
                    let states: Vec<String> = link.w.server.tcp.iter().map(|(h, _)| format!("{}", link.w.server.sockets.get::<tcp::Socket>(*h).state())).collect();
                    println!("  GET {k} {path}: {} (why {}) at {} ms; server sockets {:?}", r.err().map_or(0, |e| e.code()), net.why, link.w.now_us / 1000, states);
                }
            }
        }
        println!("  long session, keep-alive {keep}, says close {says}: 600 GETs, {failed} failed, {reused} on kept connections, {} retried, \
            {} connections, {} s simulated", net.retries, link.w.server.accepts, (link.w.now_us - t0) / 1_000_000);
        check!(failed == 0);
        check!((link.w.now_us - t0) > 240_000_000);
    }
    println!("long session OK");
}

fn network_tests(loss: u64, repeat: u64, noise: bool) {
    let mut link = SimLink { w: World::new(loss, repeat, noise), st: Station { mac: STA, bssid: BSSID, protect: true, seq: 0 }, drops: [0; 6], sent: 0, received: 0 };
    let lease = Lease { mac: STA, ip: u32::from_be_bytes(STA_IP), netmask: 0xFFFF_FF00, gateway: u32::from_be_bytes(SERVER_IP), dns: u32::from_be_bytes(SERVER_IP) };
    let storage: &'static mut Storage<'static> = Box::leak(Box::new(Storage::new()));
    let mut net = Net::new(storage, &mut link, &lease, 0xC0FFEE + loss);
    net.idle_us = 30_000_000;
    let base = "http://192.168.4.1:8080";
    let (r, _) = fetch(&mut net, &mut link, &format!("{base}/small"));
    check!(r.ok().as_deref() == Some(&b"hello"[..]));
    let (r, _) = fetch(&mut net, &mut link, &format!("{base}/empty"));
    check!(r.ok().as_deref() == Some(&b""[..]));
    let (r, dt) = fetch(&mut net, &mut link, &format!("{base}/big"));
    let want = body(300_000, 1);
    let ok = r.as_ref().is_ok_and(|b| crc(b) == crc(&want) && b.len() == want.len());
    check!(ok);
    println!("  /big: 300000 bytes in {} ms simulated ({} kB/s)", dt / 1000, if dt > 0 { 300_000 * 1000 / dt } else { 0 });
    let (r, _) = fetch(&mut net, &mut link, "http://catalog.test:8080/chunked");
    check!(r.as_ref().is_ok_and(|b| b[..] == body(100_003, 2)[..]));
    let (r, _) = fetch(&mut net, &mut link, &format!("{base}/close"));
    check!(r.as_ref().is_ok_and(|b| b[..] == body(50_000, 3)[..]));
    let (r, _) = fetch(&mut net, &mut link, &format!("{base}/missing"));
    check!(r.err() == Some(Error::Http(http::Error::Status(404))));
    let (r, _) = fetch(&mut net, &mut link, &format!("{base}/trunc"));
    check!(r.as_ref().err() == Some(&Error::Http(http::Error::Truncated)));
    let (r, _) = fetch(&mut net, &mut link, "http://nowhere.test:8080/small");
    check!(r.err() == Some(Error::Dns));
    let (r, _) = fetch(&mut net, &mut link, "http://192.168.4.1:9999/small");
    check!(r.err() == Some(Error::Connect));
    let (r, _) = fetch(&mut net, &mut link, "https://192.168.4.1/");
    check!(r.err() == Some(Error::Url));
    // The sink stops it.
    let mut n = 0;
    let r = net.get(&mut link, format!("{base}/big").as_bytes(), &mut |b| {
        n += b.len();
        n < 20_000
    });
    check!(r.err() == Some(Error::Http(http::Error::Stopped)));
    // And after all that, it still fetches.
    let (r, _) = fetch(&mut net, &mut link, &format!("{base}/small"));
    check!(r.ok().as_deref() == Some(&b"hello"[..]));
    // The request as the server saw it.
    let first = String::from_utf8_lossy(&link.w.server.requests[0]).to_string();
    check!(first.starts_with("GET /small HTTP/1.1\r\nHost: 192.168.4.1:8080\r\n"));
    let a = &link.w.air;
    println!("  loss {}/1000, repeats {}/1000, noise {}: {} frames out, {} in; lost {}, repeated {}, noise {}; dropped at the seam: {:?}",
        loss, repeat, noise, link.sent, link.received, a.lost, a.repeated, a.noise, link.drops);
    if noise {
        check!(link.drops.iter().sum::<u32>() > 0);
    }
}

/// Each way a join or the catalog fails, to its words (why.rs): the refusal frames net.rs reads (frames::refusal),
/// the signal deciding between a wrong password and the distance, the catalog's codes, a sentence and an action for
/// every code, short enough for the problem screen's lines.
fn why_tests() {
    use frames::{REFUSED_ASSOC, REFUSED_AUTH, REFUSED_DEAUTH, REFUSED_DISASSOC, refusal};
    use network::{WHY_NO_ADDRESS, WHY_NO_ANSWER, WHY_NO_HANDSHAKE, WHY_NO_M3, WHY_NOT_HEARD, WHY_PASSWORD_NEEDED, WHY_SECURITY, WHY_TURNED_AWAY};
    use why::{Why, of_catalog, of_join};
    // The frames: to us from the access point, a status or reason at their place.
    let mgmt = |fc: u8, to: [u8; 6], from: [u8; 6], body: &[u8]| {
        let mut f = vec![fc, 0, 0, 0];
        f.extend_from_slice(&to);
        f.extend_from_slice(&from);
        f.extend_from_slice(&from);
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(body);
        f
    };
    check!(refusal(&mgmt(0xB0, STA, BSSID, &[0, 0, 2, 0, 17, 0]), &STA, &BSSID) == Some((REFUSED_AUTH, 17)));
    check!(refusal(&mgmt(0xB0, STA, BSSID, &[0, 0, 2, 0, 0, 0]), &STA, &BSSID).is_none());
    check!(refusal(&mgmt(0x10, STA, BSSID, &[0x31, 0x04, 43, 0, 0, 0]), &STA, &BSSID) == Some((REFUSED_ASSOC, 43)));
    check!(refusal(&mgmt(0x30, STA, BSSID, &[0x31, 0x04, 17, 0, 0, 0]), &STA, &BSSID) == Some((REFUSED_ASSOC, 17)));
    check!(refusal(&mgmt(0x10, STA, BSSID, &[0x31, 0x04, 0, 0, 1, 0xC0]), &STA, &BSSID).is_none());
    check!(refusal(&mgmt(0xC0, STA, BSSID, &[15, 0]), &STA, &BSSID) == Some((REFUSED_DEAUTH, 15)));
    check!(refusal(&mgmt(0xA0, STA, BSSID, &[5, 0]), &STA, &BSSID) == Some((REFUSED_DISASSOC, 5)));
    // Someone else's, another network's, too short, a beacon: nothing.
    check!(refusal(&mgmt(0xC0, OTHER, BSSID, &[15, 0]), &STA, &BSSID).is_none());
    check!(refusal(&mgmt(0xC0, STA, OTHER, &[15, 0]), &STA, &BSSID).is_none());
    check!(refusal(&mgmt(0xC0, STA, BSSID, &[15]), &STA, &BSSID).is_none());
    check!(refusal(&mgmt(0xB0, STA, BSSID, &[0, 0, 2, 0, 17]), &STA, &BSSID).is_none());
    check!(refusal(&mgmt(0x80, STA, BSSID, &[0; 12]), &STA, &BSSID).is_none());
    check!(refusal(&[0xC0; 10], &STA, &BSSID).is_none());
    // Joins: each reason, near (-50 dBm) and far (-85).
    let (near, far, none) = (-50, -85, (0, 0));
    check!(of_join(WHY_NOT_HEARD, none, 0) == Why::NotFound);
    check!(of_join(WHY_SECURITY, none, near) == Why::Unsupported);
    check!(of_join(WHY_PASSWORD_NEEDED, none, near) == Why::NeedsPassword);
    check!(of_join(WHY_NO_ADDRESS, none, near) == Why::NoAddress);
    // The handshake's third message never came: the password when the signal is decent, else the distance; a reason a
    // wrong key gives says the password at any distance.
    check!(of_join(WHY_NO_M3, none, near) == Why::WrongPassword);
    check!(of_join(WHY_NO_M3, none, why::DECENT_DBM) == Why::WrongPassword);
    check!(of_join(WHY_NO_M3, none, why::DECENT_DBM - 1) == Why::TooFar);
    check!(of_join(WHY_NO_M3, none, far) == Why::TooFar);
    for reason in [2, 14, 15, 23] {
        check!(of_join(WHY_NO_M3, (REFUSED_DEAUTH, reason), far) == Why::WrongPassword);
        check!(of_join(WHY_NO_M3, (REFUSED_DISASSOC, reason), far) == Why::WrongPassword);
        check!(of_join(WHY_TURNED_AWAY, (REFUSED_DEAUTH, reason), near) == Why::WrongPassword);
    }
    check!(of_join(WHY_NO_M3, (REFUSED_DEAUTH, 3), far) == Why::TooFar);
    check!(of_join(WHY_NO_ANSWER, none, near) == Why::NoAnswer);
    check!(of_join(WHY_NO_ANSWER, none, far) == Why::TooFar);
    check!(of_join(WHY_NO_HANDSHAKE, none, near) == Why::NoHandshake);
    check!(of_join(WHY_NO_HANDSHAKE, none, far) == Why::TooFar);
    // Refusals: full (status 17, reason 5), the security asked for (SAE only, PMF, AKM, ciphers), anything else.
    check!(of_join(WHY_TURNED_AWAY, (REFUSED_AUTH, 17), near) == Why::Full);
    check!(of_join(WHY_TURNED_AWAY, (REFUSED_ASSOC, 17), far) == Why::Full);
    check!(of_join(WHY_NO_M3, (REFUSED_DISASSOC, 5), near) == Why::Full);
    check!(of_join(WHY_TURNED_AWAY, (REFUSED_AUTH, 13), near) == Why::Unsupported);
    for st in [31, 40, 41, 42, 43, 45, 46] {
        check!(of_join(WHY_TURNED_AWAY, (REFUSED_ASSOC, st), near) == Why::Unsupported);
    }
    check!(of_join(WHY_TURNED_AWAY, (REFUSED_ASSOC, 12), near) == Why::TurnedAway);
    check!(of_join(WHY_TURNED_AWAY, (REFUSED_DEAUTH, 1), near) == Why::TurnedAway);
    check!(of_join(WHY_TURNED_AWAY, (REFUSED_DEAUTH, 13), near) == Why::TurnedAway);
    // The catalog: the name lookup, a sign-in page (redirects, 511, HTML), the server, the list itself.
    check!(of_catalog(Error::Dns.code()) == Why::NoDns);
    for c in [301, 302, 303, 307, 308, 511, why::HTML_CODE] {
        check!(of_catalog(c) == Why::SignIn);
    }
    for e in [Error::Connect, Error::Timeout, Error::Url, Error::Http(http::Error::Status(404)), Error::Http(http::Error::Status(503)),
        Error::Http(http::Error::Truncated), Error::Http(http::Error::BadStatusLine)]
    {
        check!(of_catalog(e.code()) == Why::NoCatalog);
    }
    check!(of_catalog(3210) == Why::BadList && of_catalog(3001) == Why::BadList);
    // Words for every code: a title, a sentence and an action (but for Ok), each wrapping into the problem screen's
    // three lines of ~190 px (about 36 characters a line at the small face's widest).
    for c in 0..=Why::BadList as u8 {
        // Safety: every value up to BadList is a Why (repr(u8)).
        let w: Why = unsafe { core::mem::transmute(c) };
        let (t, s, a) = why::words(w);
        check!(!t.is_empty() && !s.is_empty() && s.len() <= 3 * 30 && a.len() <= 3 * 30);
        check!(w == Why::Ok || !a.is_empty());
        check!((c < Why::NoDns as u8) == (t == b"No WiFi"));
    }
    check!(why::bars(-40) == 4 && why::bars(-60) == 3 && why::bars(-70) == 2 && why::bars(-75) == 2 && why::bars(-76) == 1 && why::bars(-100) == 1);
    println!("why OK: every join and catalog failure in words");
}

/// The USB setup's bytes (wire.rs): frames as MIDI mode's (and the page's wire.ts) make them, read back, damaged ones
/// refused; JOIN's body checked; HELLO's and RESULT's layouts.
fn wire_tests() {
    let mut raw = [0u8; wire::RAW_OUT_MOST];
    // MIDI mode's identity request, packed as m-bootloader's send_message and the page's wire.ts pack it.
    let n = wire::frame(0x11, &[], &mut raw);
    check!(raw[..n] == [0xF0, 0x00, 0x32, 0x45, 0x00, 0x00, 0x00, 0x40, 0x7F, 0xF7]);
    let mut body = [0u8; wire::BODY_OUT_MOST];
    for len in [0usize, 1, 6, 7, 8, 13, 98, wire::BODY_OUT_MOST] {
        let b: Vec<u8> = (0..len).map(|k| (k * 37 + len) as u8).collect();
        let n = wire::frame(wire::SCAN, &b, &mut raw);
        check!(n != 0 && raw[0] == 0xF0 && raw[n - 1] == 0xF7 && raw[1..n - 1].iter().all(|&c| c < 0x80));
        check!(wire::parse(&raw[..n], &mut body) == Some((wire::SCAN, len)) && body[..len] == b[..]);
        // Without the F0/F7 too (as the USB side hands them on).
        check!(wire::parse(&raw[1..n - 1], &mut body) == Some((wire::SCAN, len)));
        // Any one 7-bit byte changed: refused (a header that isn't ours, a wrong length or sum), or the same command and
        // length with the body read differently only if the sum still matches (it can't: one byte moves the sum).
        for k in 1..n - 1 {
            let mut bad = raw;
            bad[k] ^= 0x01;
            check!(wire::parse(&bad[..n], &mut body).is_none_or(|(c, l)| c != wire::SCAN || l != len));
        }
        // Cut short, a byte with its top bit, a body too big for the room: refused.
        check!(wire::parse(&raw[..n - 2], &mut body).is_none());
        let mut bad = raw;
        bad[2] |= 0x80;
        check!(wire::parse(&bad[..n], &mut body).is_none());
        if len > 4 {
            check!(wire::parse(&raw[..n], &mut body[..4]).is_none());
        }
    }
    // Too small a room to frame into: nothing.
    check!(wire::frame(wire::SCAN, &[0; 40], &mut raw[..20]) == 0);
    // JOIN's body.
    let join = |flags: u8, ssid: &[u8], pw: &[u8]| {
        let mut v = vec![flags, ssid.len() as u8];
        v.extend_from_slice(ssid);
        v.push(pw.len() as u8);
        v.extend_from_slice(pw);
        v
    };
    let b = join(1, b"studio", b"secret-pass");
    check!(wire::parse_join(&b).is_some_and(|j| j.ssid == b"studio" && j.password == b"secret-pass" && j.keep));
    check!(wire::parse_join(&join(0, b"Cafe free WiFi", b"")).is_some_and(|j| j.password.is_empty() && !j.keep));
    check!(wire::parse_join(&join(0, &[b'x'; 32], &[b'p'; 63])).is_some());
    check!(wire::parse_join(&join(0, b"", b"secret-pass")).is_none());
    check!(wire::parse_join(&join(0, &[b'x'; 33], b"secret-pass")).is_none());
    check!(wire::parse_join(&join(0, b"studio", b"short")).is_none());
    check!(wire::parse_join(&join(0, b"studio", &[b'p'; 64])).is_none());
    check!(wire::parse_join(&join(2, b"studio", b"secret-pass")).is_none());
    let mut long = join(0, b"studio", b"secret-pass");
    long.push(0);
    check!(wire::parse_join(&long).is_none());
    check!(wire::parse_join(&b[..b.len() - 1]).is_none() && wire::parse_join(&[]).is_none() && wire::parse_join(&[0]).is_none());
    check!(join(0, &[b'x'; 32], &[b'p'; 63]).len() == wire::BODY_IN_MOST);
    // The largest JOIN fits the room the unit takes in.
    let n = wire::frame(wire::JOIN, &join(1, &[b'x'; 32], &[b'p'; 63]), &mut raw);
    check!(n - 2 <= wire::RAW_IN_MOST);
    // HELLO's answer and RESULT's.
    let mut out = [0u8; 64];
    let k = wire::status(&wire::Status { version: 12, state: wire::STATE_CHOOSING, last: 4, dry: false, kept_copy: true, rssi: -61,
        channel: 6, ip: 0xC0A8_0417, ssid: b"studio" }, &mut out);
    check!(out[..k] == [b'S', b'L', b'P', b'Y', 1, 12, 0, 0, 0, 1, 4, 0b110, (-61i8) as u8, 6, 192, 168, 4, 23, 6, b's', b't', b'u', b'd', b'i', b'o']);
    let k = wire::result(&mut out, 4, 3, -80, 11, (3, 15), 0);
    check!(out[..k] == [4, 3, (-80i8) as u8, 11, 3, 15, 0, 0, 0, 0, 0]);
    let mut b = [0u8; 64];
    let at = wire::scan_entry(&mut b, 2, b"studio", 0, -48, 4, 6);
    check!(at == 13 && b[2..13] == [(-48i8) as u8, 4, 0, 6, 6, b's', b't', b'u', b'd', b'i', b'o']);
    check!(wire::scan_entry(&mut b, 60, b"studio", 0, -48, 4, 6) == 60);
    println!("wire OK: frames as MIDI mode's, damaged ones refused, JOIN checked");
}

/// A network is kept only once it has worked (picker.rs remember, after the catalog), and the one before it is kept
/// too (relocate::put_settings): a start tries the kept one, then that (relocate::start_settings).
fn keep_network_tests() {
    let rec = |ssid: &[u8], pw: &[u8]| {
        let mut r = [0u8; config::SIZE];
        check!(config::keep_record(&mut r, ssid, pw, b"http://x/cat/index.sig"));
        r
    };
    let ssid_at = |img: &[u8], at: usize| config::parse(&img[at..at + config::SIZE]).map(|c| c.ssid.to_vec()).ok();
    let (studio, attic, studio2) = (rec(b"studio", b"secret-pass"), rec(b"attic", b"other-pass"), rec(b"studio", b"new-pass-1"));
    let mut img = [0xFFu8; SEC];
    relocate::put_settings(&mut img, &studio);
    check!(ssid_at(&img, relocate::KEEP_SETTINGS).as_deref() == Some(&b"studio"[..]) && ssid_at(&img, relocate::KEEP_PREVIOUS).is_none());
    relocate::put_settings(&mut img, &attic);
    check!(ssid_at(&img, relocate::KEEP_SETTINGS).as_deref() == Some(&b"attic"[..]));
    check!(ssid_at(&img, relocate::KEEP_PREVIOUS).as_deref() == Some(&b"studio"[..]));
    // The same network with a new password: replaces it, the previous stays.
    relocate::put_settings(&mut img, &rec(b"attic", b"attic-pass-2"));
    check!(ssid_at(&img, relocate::KEEP_PREVIOUS).as_deref() == Some(&b"studio"[..]));
    check!(config::parse(&img[relocate::KEEP_SETTINGS..relocate::KEEP_PREVIOUS]).is_ok_and(|c| c.password == b"attic-pass-2"));
    // Written and read back (the history untouched); a garbled previous reads as none.
    let mut hist = [0u8; history::BYTES];
    history::push(&[0xFF; history::BYTES], b"sloop", b"2.8.5", &mut hist);
    img[..history::BYTES].copy_from_slice(&hist);
    let old = app_file(97_000, 12);
    let mut mem = vec![0xFFu8; FLASH];
    store_picker(&mut mem, 0, &old);
    let (b0, n) = (relocate::SLOTS[0], old.len() as u32);
    let mut f = SimFlash::new(mem);
    check!(relocate::write_keep(&mut f, b0, n, &img));
    let mut back = [0u8; SEC];
    check!(relocate::read_keep(&mut f, b0, n, &mut back) == (true, true) && back == img);
    let k = relocate::keep_at(b0, n).unwrap() as usize + relocate::KEEP_PREVIOUS;
    f.mem[k + 20] ^= 0xFF;
    check!(relocate::read_keep(&mut f, b0, n, &mut back) == (true, true) && back[relocate::KEEP_PREVIOUS..].iter().all(|&b| b == 0xFF));
    // Starts: RAM wins alone; else the kept network, falling back on the one before it, else on the file's.
    let mut keep = [0xFFu8; SEC];
    relocate::put_settings(&mut keep, &studio);
    relocate::put_settings(&mut keep, &attic);
    let (mut out, mut fb) = ([0u8; config::SIZE], [0u8; config::SIZE]);
    let file = rec(b"cafe", b"cafe-pass-1");
    check!(!relocate::start_settings(&file, true, Some(&keep), &mut out, &mut fb) && out == file);
    check!(relocate::start_settings(&file, false, Some(&keep), &mut out, &mut fb) && ssid_at(&out, 0).as_deref() == Some(&b"attic"[..])
        && ssid_at(&fb, 0).as_deref() == Some(&b"studio"[..]));
    let mut one = [0xFFu8; SEC];
    relocate::put_settings(&mut one, &attic);
    check!(relocate::start_settings(&file, false, Some(&one), &mut out, &mut fb) && ssid_at(&fb, 0).as_deref() == Some(&b"cafe"[..]));
    check!(!relocate::start_settings(&rec(b"attic", b"x-pass-123"), false, Some(&one), &mut out, &mut fb));
    // Nothing kept: the file's, none to fall back on; a file naming none (url only) with a kept one: the kept one.
    check!(!relocate::start_settings(&file, false, None, &mut out, &mut fb) && out == file);
    let mut url_only = [0u8; config::SIZE];
    check!(config::keep_record(&mut url_only, b"", b"", b"http://x/cat/index.sig"));
    check!(!relocate::start_settings(&url_only, false, Some(&one), &mut out, &mut fb) && ssid_at(&out, 0).as_deref() == Some(&b"attic"[..]));
    let _ = studio2;
    println!("keep network OK: kept only after it worked, the one before kept and tried next");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--record" {
        let rec = std::fs::read(&args[2]).unwrap();
        match config::parse(&rec) {
            Ok(c) => println!("ssid={}\npassword={}\nurl={}", String::from_utf8_lossy(c.ssid),
                String::from_utf8_lossy(c.password), String::from_utf8_lossy(c.url)),
            Err(p) => println!("problem {}", p as u32),
        }
        return;
    }
    if args.len() == 4 && args[1] == "--catalog" {
        let k = std::fs::read(&args[3]).unwrap();
        let key: [u8; 32] = k.try_into().expect("a 32-byte public key");
        let n = check_catalog_files(&args[2], &key);
        check!(n > 0);
        fetch_catalog(&args[2], &key);
        if FAILED.load(Ordering::Relaxed) {
            std::process::exit(1);
        }
        println!("catalog OK: {n} firmwares");
        return;
    }
    why_tests();
    wire_tests();
    keep_network_tests();
    seam_tests();
    sha256_tests();
    install_tests();
    relocate_tests();
    keep_tests();
    heal_tests();
    clean_tests();
    keyscript_tests();
    head_tests();
    selfinstall_tests();
    felucca_tests();
    key_list_tests();
    dir_tests();
    history_tests();
    http_tests();
    config_tests();
    network_tests(0, 0, false);
    network_tests(30, 10, true);
    network_tests(100, 30, true);
    keep_alive_tests();
    long_session_tests();
    println!("network OK");
    if FAILED.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}
