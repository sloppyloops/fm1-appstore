// SPDX-License-Identifier: MIT
//! TCP/IP for the picker: smoltcp (0BSD) over a [`Link`] that carries Ethernet II frames, and one HTTP GET at a time
//! (http.rs), its body streamed to a sink. No hardware here: on the unit the link is the radio through seam.rs
//! (main.rs's RadioLink), and on a computer it's a simulated access point and server (tests/sloppy_host.rs).
//!
//! The address comes from outside (the station's DHCP, wifi_ip.rs, which has worked on the unit), so smoltcp needs no
//! DHCP of its own; it does ARP, IPv4, TCP and DNS.
use crate::http::{self, Response, Url};
use crate::seam::ETH_MOST;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet, SocketStorage};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dns, tcp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{DnsQueryType, EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address};

/// The TCP receive window: what the server may send before we've read it.
/// (8 KiB: room is short with the canvas and the preview; on a LAN that still allows a few MB/s.)
pub const TCP_RX: usize = 8192;
pub const TCP_TX: usize = 512;
/// The request, at most.
pub const REQUEST_MOST: usize = 320;

/// Ethernet frames in and out, polled.
pub trait Link {
    /// The next frame received into buf: its length, or 0 if none is waiting.
    fn recv(&mut self, buf: &mut [u8]) -> usize;
    /// Sends a frame.
    fn send(&mut self, frame: &[u8]);
    /// A clock in microseconds.
    fn now_us(&mut self) -> i64;
    /// Called between polls while waiting: feed the watchdog (the unit), or move the simulated world on (tests).
    fn idle(&mut self) {}
}

/// The address, as DHCP gave it (host order, as wifi_ip.rs keeps them).
#[derive(Clone, Copy)]
pub struct Lease {
    pub mac: [u8; 6],
    pub ip: u32,
    pub netmask: u32,
    pub gateway: u32,
    pub dns: u32,
}

/// What smoltcp keeps, borrowed for as long as the stack lives: on the unit a static, all zeros but the sockets'
/// slots.
pub struct Storage<'a> {
    pub sockets: [SocketStorage<'a>; 2],
    pub tcp_rx: [u8; TCP_RX],
    pub tcp_tx: [u8; TCP_TX],
    pub dns_queries: [Option<dns::DnsQuery>; 1],
}

impl<'a> Storage<'a> {
    pub const fn new() -> Storage<'a> {
        Storage {
            sockets: [SocketStorage::EMPTY, SocketStorage::EMPTY],
            tcp_rx: [0; TCP_RX],
            tcp_tx: [0; TCP_TX],
            dns_queries: [const { None }],
        }
    }

    /// The storage in slot, which is all zeros (a static's MaybeUninit::zeroed(), in .bss rather than the file): its
    /// sockets' slots and DNS queries made empty.
    ///
    /// # Safety
    /// slot is all zeros.
    pub unsafe fn init(slot: &'a mut MaybeUninit<Storage<'a>>) -> &'a mut Storage<'a> {
        let p = slot.as_mut_ptr();
        // Safety: the buffers are byte arrays, for which zeros are valid, and the rest is written here.
        unsafe {
            addr_of_mut!((*p).sockets).write([SocketStorage::EMPTY, SocketStorage::EMPTY]);
            addr_of_mut!((*p).dns_queries).write([const { None }]);
            slot.assume_init_mut()
        }
    }
}

/// Why a fetch failed, without core::fmt (`code()` for the log).
#[derive(Clone, Copy, PartialEq)]
pub enum Error {
    /// The URL isn't one parse_url takes.
    Url,
    /// The name didn't resolve (or no DNS server).
    Dns,
    /// The connection couldn't start, or was refused or reset.
    Connect,
    /// Nothing moved for the idle time.
    Timeout,
    Http(http::Error),
}

impl Error {
    pub fn code(self) -> u32 {
        match self {
            Error::Url => 1001,
            Error::Dns => 1002,
            Error::Connect => 1003,
            Error::Timeout => 1004,
            Error::Http(e) => e.code(),
        }
    }
}

/// A GET on a kept connection that had gone (Gone: try again afresh), or a failure.
enum Attempt {
    Gone,
    Failed(Error),
}

impl Attempt {
    fn error(self) -> Error {
        match self {
            Attempt::Gone => Error::Connect,
            Attempt::Failed(e) => e,
        }
    }
}

struct Dev<'d, L: Link> {
    link: &'d mut L,
    buf: &'d mut [u8; ETH_MOST],
}

struct Rx<'d>(&'d [u8]);
struct Tx<'d, L: Link>(&'d mut L);

impl RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}

impl<L: Link> TxToken for Tx<'_, L> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = [0u8; ETH_MOST];
        let len = len.min(ETH_MOST);
        let r = f(&mut b[..len]);
        self.0.send(&b[..len]);
        r
    }
}

impl<'d, L: Link> Device for Dev<'d, L> {
    type RxToken<'a>
        = Rx<'a>
    where
        Self: 'a;
    type TxToken<'a>
        = Tx<'a, L>
    where
        Self: 'a;

    fn receive(&mut self, _: Instant) -> Option<(Rx<'_>, Tx<'_, L>)> {
        let n = self.link.recv(&mut self.buf[..]);
        if n == 0 {
            return None;
        }
        Some((Rx(&self.buf[..n]), Tx(&mut *self.link)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_, L>> {
        Some(Tx(&mut *self.link))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = ETH_MOST;
        c
    }
}

fn v4(a: u32) -> Ipv4Address {
    let b = a.to_be_bytes();
    Ipv4Address::new(b[0], b[1], b[2], b[3])
}

/// The stack: one interface, a TCP socket and a DNS socket.
pub struct Net<'a> {
    iface: Interface,
    sockets: SocketSet<'a>,
    tcp: SocketHandle,
    dns: SocketHandle,
    frame: [u8; ETH_MOST],
    next_port: u16,
    /// The connection kept open after the last GET, if the server keeps it: to whom.
    kept: Option<(Ipv4Address, u16)>,
    /// Whether the last GET went on a kept connection (for the log).
    pub last_reused: bool,
    /// GETs tried again on a new connection (for the log and the tests).
    pub retries: u32,
    /// Why the last Connect error: 1 connect refused locally, 2 send failed, 10 + the TCP state it ended in.
    pub why: u32,
    /// How long nothing may move before a fetch gives up.
    pub idle_us: i64,
}

impl<'a> Net<'a> {
    /// The stack on link, with the lease's address, its gateway as the default route and its DNS server. seed varies
    /// the TCP sequence numbers and the first local port.
    pub fn new<L: Link>(st: &'a mut Storage<'a>, link: &mut L, lease: &Lease, seed: u64) -> Net<'a> {
        let mut frame = [0u8; ETH_MOST];
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(lease.mac)));
        cfg.random_seed = seed;
        let now = Instant::from_micros(link.now_us());
        let mut iface = Interface::new(cfg, &mut Dev { link, buf: &mut frame }, now);
        let prefix = lease.netmask.leading_ones() as u8;
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(v4(lease.ip)), prefix));
        });
        if lease.gateway != 0 {
            let _ = iface.routes_mut().add_default_ipv4_route(v4(lease.gateway));
        }
        let Storage { sockets, tcp_rx, tcp_tx, dns_queries } = st;
        let mut set = SocketSet::new(&mut sockets[..]);
        let tcp = set.add(tcp::Socket::new(tcp::SocketBuffer::new(&mut tcp_rx[..]), tcp::SocketBuffer::new(&mut tcp_tx[..])));
        let servers = [IpAddress::Ipv4(v4(lease.dns))];
        let dns_n = if lease.dns != 0 { 1 } else { 0 };
        let dns = set.add(dns::Socket::new(&servers[..dns_n], &mut dns_queries[..]));
        Net { iface, sockets: set, tcp, dns, frame, next_port: 49152 + (seed % 16000) as u16, kept: None, last_reused: false, why: 0, retries: 0,
            idle_us: 15_000_000 }
    }

    fn poll<L: Link>(&mut self, link: &mut L) {
        let now = Instant::from_micros(link.now_us());
        self.iface.poll(now, &mut Dev { link, buf: &mut self.frame }, &mut self.sockets);
    }

    /// Another network joined (another WiFi chosen after the first had no catalog): its lease in place of the last
    /// one's (the address, the route, the DNS server; the neighbours forgotten), the connection to the old one dropped.
    pub fn renew(&mut self, lease: &Lease) {
        self.sockets.get_mut::<tcp::Socket>(self.tcp).abort();
        self.kept = None;
        let prefix = lease.netmask.leading_ones() as u8;
        self.iface.update_ip_addrs(|a| {
            a.clear();
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(v4(lease.ip)), prefix));
        });
        self.iface.routes_mut().remove_default_ipv4_route();
        if lease.gateway != 0 {
            let _ = self.iface.routes_mut().add_default_ipv4_route(v4(lease.gateway));
        }
        let servers = [IpAddress::Ipv4(v4(lease.dns))];
        self.sockets.get_mut::<dns::Socket>(self.dns).update_servers(&servers[..usize::from(lease.dns != 0)]);
    }

    /// The local port the next connection takes (for tests).
    pub fn next_port(&self) -> u16 {
        self.next_port
    }

    /// One poll with nothing to fetch: keeps ARP and the radio's group-key answers going between fetches.
    pub fn service<L: Link>(&mut self, link: &mut L) {
        self.poll(link);
    }

    /// The host's IPv4 address: as written, or asked of the DNS server.
    fn resolve<L: Link>(&mut self, link: &mut L, host: &[u8]) -> Result<Ipv4Address, Error> {
        if let Some(a) = http::parse_ipv4(host) {
            return Ok(Ipv4Address::new(a[0], a[1], a[2], a[3]));
        }
        let name = core::str::from_utf8(host).map_err(|_| Error::Url)?;
        let q = {
            let s = self.sockets.get_mut::<dns::Socket>(self.dns);
            s.start_query(self.iface.context(), name, DnsQueryType::A).map_err(|_| Error::Dns)?
        };
        let t0 = link.now_us();
        loop {
            self.poll(link);
            match self.sockets.get_mut::<dns::Socket>(self.dns).get_query_result(q) {
                Ok(addrs) => {
                    for a in addrs.iter() {
                        #[allow(irrefutable_let_patterns)]
                        if let IpAddress::Ipv4(v) = a {
                            return Ok(*v);
                        }
                    }
                    return Err(Error::Dns);
                }
                Err(dns::GetQueryResultError::Pending) => {}
                Err(_) => return Err(Error::Dns),
            }
            if link.now_us() - t0 > self.idle_us {
                self.sockets.get_mut::<dns::Socket>(self.dns).cancel_query(q);
                return Err(Error::Dns);
            }
            link.idle();
        }
    }

    /// GET url over link, the body to sink as it arrives (false from it stops): the body's length. One fetch at a
    /// time. The connection is kept for the next GET to the same host and port when the server keeps it (HTTP/1.1, a
    /// body with a length): no new handshake. A kept connection the server has dropped meanwhile is noticed (closed
    /// before any reply) and the GET made once more on a new one.
    pub fn get<L: Link>(&mut self, link: &mut L, url: &[u8], sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<u32, Error> {
        let url: Url = http::parse_url(url).ok_or(Error::Url)?;
        let addr = self.resolve(link, url.host)?;
        // What has come in meanwhile first: a FIN the server sent on a kept connection, so it isn't used half closed.
        self.poll(link);
        let reuse = self.kept == Some((addr, url.port)) && {
            let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
            s.state() == tcp::State::Established && s.may_send() && s.may_recv() && !s.can_recv()
        };
        self.last_reused = reuse;
        // A connection that's gone before any reply (a kept one the server dropped; a new one reset at once, as
        // happened when an ARP entry expired mid-handshake, every 60 s): tried again afresh, a few times, a moment apart.
        let mut tries = 0;
        let mut r = self.get_on(link, &url, addr, reuse, sink);
        while let Err(Attempt::Gone) = r {
            tries += 1;
            if tries > 3 {
                break;
            }
            self.last_reused = false;
            self.retries += 1;
            self.wait(link, 100_000 * tries);
            r = self.get_on(link, &url, addr, false, sink);
        }
        r.map_err(Attempt::error)
    }

    /// Polls for a while (us), as the stack's own timers want.
    fn wait<L: Link>(&mut self, link: &mut L, us: i64) {
        let t0 = link.now_us();
        while link.now_us() - t0 < us {
            self.poll(link);
            link.idle();
        }
    }

    fn get_on<L: Link>(&mut self, link: &mut L, url: &Url, addr: Ipv4Address, reuse: bool, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<u32, Attempt> {
        let mut req = [0u8; REQUEST_MOST];
        let req_n = http::request(url, &mut req, true).ok_or(Attempt::Failed(Error::Url))?;
        if !reuse {
            self.kept = None;
            let port = self.next_port;
            self.next_port = if port >= 65000 { 49152 } else { port + 1 };
            let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
            s.abort();
            self.poll(link);
            let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
            s.set_timeout(Some(Duration::from_secs(20)));
            s.set_nagle_enabled(false);
            s.set_ack_delay(None);
            s.connect(self.iface.context(), (IpAddress::Ipv4(addr), url.port), port).map_err(|_| {
                self.why = 1;
                Attempt::Failed(Error::Connect)
            })?;
        }
        let mut resp = Response::new();
        let mut sent = 0;
        let mut got_any = false;
        let mut last_move = link.now_us();
        let result = loop {
            self.poll(link);
            let now = link.now_us();
            let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
            if sent < req_n && s.can_send() {
                match s.send_slice(&req[sent..req_n]) {
                    Ok(n) => {
                        sent += n;
                        if n > 0 {
                            last_move = now;
                        }
                    }
                    Err(_) => {
                        self.why = 2;
                        break Err(Error::Connect);
                    }
                }
            }
            if s.can_recv() {
                let got = s.recv(|b| (b.len(), (b.len(), resp.feed(b, sink))));
                match got {
                    Ok((n, fed)) => {
                        if n > 0 {
                            last_move = now;
                            got_any = true;
                        }
                        if let Err(e) = fed {
                            break Err(Error::Http(e));
                        }
                    }
                    Err(_) => break Err(Error::Connect),
                }
                if resp.done() {
                    break Ok(resp.received);
                }
                continue;
            }
            if resp.done() {
                break Ok(resp.received);
            }
            if !s.is_active() || !s.may_recv() && sent == req_n {
                if !got_any && (reuse || !s.is_active()) {
                    // The kept connection had gone, or a new one was refused or reset before any reply: try again. The
                    // old one closed properly (our FIN, sent again until acknowledged), not only reset: a lost reset
                    // left the server waiting on it (FIN-WAIT-2) for good, and a server has few of those.
                    let active = s.is_active();
                    self.why = 10 + s.state() as u32;
                    self.kept = None;
                    self.close(link, active);
                    return Err(Attempt::Gone);
                }
                break if sent == req_n && resp.has_headers() {
                    resp.closed().map(|()| resp.received).map_err(Error::Http)
                } else {
                    // Refused or reset (or timed out) before a reply: the state it ended in, for the log.
                    self.why = 10 + s.state() as u32;
                    Err(Error::Connect)
                };
            }
            if now - last_move > self.idle_us {
                break Err(Error::Timeout);
            }
            link.idle();
        };
        // Kept when the server keeps it and the body had a length (else only the close ended it).
        let keep = result.is_ok() && resp.keep_alive && (resp.content_length.is_some() || resp.chunked) && {
            let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
            s.state() == tcp::State::Established && s.may_recv()
        };
        if keep {
            self.kept = Some((addr, url.port));
        } else {
            self.kept = None;
            self.close(link, result.is_ok());
        }
        result.map_err(Attempt::Failed)
    }

    /// Closes the connection: politely (FIN) after a whole response, for a moment, or at once (RST).
    fn close<L: Link>(&mut self, link: &mut L, polite: bool) {
        let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
        if !polite {
            s.abort();
            self.poll(link);
            return;
        }
        s.close();
        let t0 = link.now_us();
        loop {
            self.poll(link);
            let s = self.sockets.get_mut::<tcp::Socket>(self.tcp);
            // Until it's closed both ways (our FIN acknowledged), with time for smoltcp to send it again if it's lost:
            // aborting sooner leaves a server waiting for it (FIN-WAIT-2) until its own timeout, if the reset is lost.
            if !s.is_open() || matches!(s.state(), tcp::State::TimeWait) || link.now_us() - t0 > 3_000_000 {
                break;
            }
            link.idle();
        }
        self.sockets.get_mut::<tcp::Socket>(self.tcp).abort();
        self.poll(link);
    }
}
