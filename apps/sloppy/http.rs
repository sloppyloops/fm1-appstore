// SPDX-License-Identifier: MIT
//! HTTP/1.1, the client's side of one GET, with no allocation: a URL read, the request written, and the response read as
//! it comes, in pieces of any size, the body handed on as it arrives (Content-Length, chunked, or up to the close). No
//! hardware here: it builds on a computer, for the host tests, and everything it reads is untrusted.

/// A URL's parts: only `http://host[:port]/path`. The host is a name or a dotted IPv4 address.
#[derive(Clone, Copy)]
pub struct Url<'a> {
    pub host: &'a [u8],
    pub port: u16,
    /// From its `/`, query and all; `/` if it had none.
    pub path: &'a [u8],
}

/// The longest header line read; a longer one is skipped unless it's one we need.
pub const LINE_MOST: usize = 200;

/// What went wrong, without core::fmt (`code()` for the log).
#[derive(Clone, Copy, PartialEq)]
pub enum Error {
    /// Not `HTTP/1.x nnn`.
    BadStatusLine,
    /// A status other than 200: the code.
    Status(u16),
    /// A header we need was too long, or not a number.
    BadHeader,
    /// A chunk size that isn't hex, or too big.
    BadChunk,
    /// The connection closed before the body ended.
    Truncated,
    /// More body than Content-Length said.
    TooLong,
    /// The sink said stop.
    Stopped,
}

impl Error {
    /// A number for the log: the status itself, or 1-6.
    pub fn code(self) -> u32 {
        match self {
            Error::BadStatusLine => 1,
            Error::Status(s) => u32::from(s),
            Error::BadHeader => 2,
            Error::BadChunk => 3,
            Error::Truncated => 4,
            Error::TooLong => 5,
            Error::Stopped => 6,
        }
    }
}

fn digits(s: &[u8]) -> Option<u32> {
    if s.is_empty() || s.len() > 9 {
        return None;
    }
    let mut v = 0u32;
    for &c in s {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + u32::from(c - b'0');
    }
    Some(v)
}

/// `http://host[:port][/path]`, or None. No user info, no IPv6 literals, no https.
pub fn parse_url(u: &[u8]) -> Option<Url<'_>> {
    let rest = u.strip_prefix(b"http://")?;
    let end = rest.iter().position(|&c| c == b'/' || c == b'?').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    if authority.contains(&b'@') || authority.contains(&b'[') {
        return None;
    }
    let (host, port) = match authority.iter().position(|&c| c == b':') {
        Some(i) => {
            let p = digits(&authority[i + 1..])?;
            if p == 0 || p > 65535 {
                return None;
            }
            (&authority[..i], p as u16)
        }
        None => (authority, 80),
    };
    if host.is_empty() || host.len() > 63 || !host.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-') {
        return None;
    }
    if path.iter().any(|&c| c <= b' ' || c >= 0x7f) {
        return None;
    }
    Some(Url { host, port, path: if path.is_empty() { b"/" } else { path } })
}

/// A dotted IPv4 address, or None (then it's a name).
pub fn parse_ipv4(s: &[u8]) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = s.split(|&c| c == b'.');
    for o in out.iter_mut() {
        let p = parts.next()?;
        if p.len() > 3 {
            return None;
        }
        let v = digits(p)?;
        if v > 255 {
            return None;
        }
        *o = v as u8;
    }
    if parts.next().is_some() { None } else { Some(out) }
}

/// The GET request for url in out: its length, or None if it doesn't fit. With keep_alive, `Connection: keep-alive`,
/// so an HTTP/1.1 server keeps the connection for the next (netstack.rs reuses it); else `Connection: close`, so the
/// end of the connection also ends a body without a length.
pub fn request(url: &Url, out: &mut [u8], keep_alive: bool) -> Option<usize> {
    let mut n = 0;
    let mut put = |b: &[u8]| -> Option<()> {
        out.get_mut(n..n + b.len())?.copy_from_slice(b);
        n += b.len();
        Some(())
    };
    put(b"GET ")?;
    put(url.path)?;
    put(b" HTTP/1.1\r\nHost: ")?;
    put(url.host)?;
    if url.port != 80 {
        let mut p = [0u8; 6];
        let mut i = p.len();
        let mut v = url.port;
        while v > 0 {
            i -= 1;
            p[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        i -= 1;
        p[i] = b':';
        put(&p[i..])?;
    }
    put(b"\r\nUser-Agent: sloppy/0.2\r\nAccept-Encoding: identity\r\nConnection: ")?;
    put(if keep_alive { b"keep-alive\r\n\r\n" } else { b"close\r\n\r\n" })?;
    Some(n)
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Status,
    Headers,
    /// The body, to Content-Length or the close.
    Body,
    ChunkSize,
    ChunkData,
    /// The CRLF after a chunk's data.
    ChunkEnd,
    Trailers,
    Done,
}

/// A response, read as it comes.
pub struct Response {
    part: Part,
    line: [u8; LINE_MOST],
    line_n: usize,
    /// The line was longer than LINE_MOST: the rest of it is skipped.
    line_long: bool,
    pub status: u16,
    pub content_length: Option<u32>,
    pub chunked: bool,
    /// Body bytes handed on.
    pub received: u32,
    chunk_left: u32,
    /// The server keeps the connection after this response: HTTP/1.1 unless it says `Connection: close`, HTTP/1.0
    /// only if it says `Connection: keep-alive`.
    pub keep_alive: bool,
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

fn header_is(line: &[u8], name: &[u8]) -> Option<usize> {
    if line.len() > name.len() && line[name.len()] == b':' && line[..name.len()].eq_ignore_ascii_case(name) {
        Some(name.len() + 1)
    } else {
        None
    }
}

impl Response {
    pub const fn new() -> Response {
        Response {
            part: Part::Status,
            line: [0; LINE_MOST],
            line_n: 0,
            line_long: false,
            status: 0,
            content_length: None,
            chunked: false,
            received: 0,
            chunk_left: 0,
            keep_alive: false,
        }
    }

    pub fn done(&self) -> bool {
        self.part == Part::Done
    }

    /// The headers have all been read (the body, if any, is next).
    pub fn has_headers(&self) -> bool {
        !matches!(self.part, Part::Status | Part::Headers)
    }

    /// One complete line (without its CRLF) in the status or header part, or in a chunked body's framing.
    fn on_line(&mut self) -> Result<(), Error> {
        let long = self.line_long;
        let line = &self.line[..self.line_n];
        match self.part {
            Part::Status => {
                // HTTP/1.x nnn reason
                if long || line.len() < 12 || !line.starts_with(b"HTTP/1.") || line[8] != b' ' {
                    return Err(Error::BadStatusLine);
                }
                let code = digits(&line[9..12]).ok_or(Error::BadStatusLine)?;
                if line.len() > 12 && line[12] != b' ' {
                    return Err(Error::BadStatusLine);
                }
                self.status = code as u16;
                self.keep_alive = line[7] == b'1';
                // 1xx: an interim response, and its own headers, then the real one.
                self.part = Part::Headers;
            }
            Part::Headers => {
                if line.is_empty() && !long {
                    if self.status / 100 == 1 {
                        self.part = Part::Status;
                        return Ok(());
                    }
                    if self.status != 200 {
                        return Err(Error::Status(self.status));
                    }
                    self.part = if self.chunked {
                        Part::ChunkSize
                    } else if self.content_length == Some(0) {
                        Part::Done
                    } else {
                        Part::Body
                    };
                } else if let Some(at) = header_is(line, b"content-length") {
                    if long {
                        return Err(Error::BadHeader);
                    }
                    let v = digits(trim(&line[at..])).ok_or(Error::BadHeader)?;
                    if self.content_length.is_some_and(|c| c != v) {
                        return Err(Error::BadHeader);
                    }
                    self.content_length = Some(v);
                } else if let Some(at) = header_is(line, b"connection") {
                    let v = trim(&line[at..]);
                    if v.eq_ignore_ascii_case(b"close") {
                        self.keep_alive = false;
                    } else if v.eq_ignore_ascii_case(b"keep-alive") {
                        self.keep_alive = true;
                    }
                } else if let Some(at) = header_is(line, b"transfer-encoding") {
                    if long {
                        return Err(Error::BadHeader);
                    }
                    // Only `chunked` (last) is understood; anything else is an encoding we can't read.
                    let v = trim(&line[at..]);
                    if v.eq_ignore_ascii_case(b"chunked") {
                        self.chunked = true;
                    } else if !v.eq_ignore_ascii_case(b"identity") {
                        return Err(Error::BadHeader);
                    }
                }
            }
            Part::ChunkSize => {
                // hex[;extensions]
                if long {
                    return Err(Error::BadChunk);
                }
                let end = line.iter().position(|&c| c == b';').unwrap_or(line.len());
                let hex = trim(&line[..end]);
                if hex.is_empty() || hex.len() > 7 {
                    return Err(Error::BadChunk);
                }
                let mut v = 0u32;
                for &c in hex {
                    let d = (c as char).to_digit(16).ok_or(Error::BadChunk)?;
                    v = v << 4 | d;
                }
                self.chunk_left = v;
                self.part = if v == 0 { Part::Trailers } else { Part::ChunkData };
            }
            Part::ChunkEnd => {
                if !line.is_empty() || long {
                    return Err(Error::BadChunk);
                }
                self.part = Part::ChunkSize;
            }
            Part::Trailers => {
                if line.is_empty() && !long {
                    self.part = Part::Done;
                }
            }
            Part::Body | Part::ChunkData | Part::Done => {}
        }
        Ok(())
    }

    /// The next bytes of the response: the body's go to sink as they come, which returns false to stop. Bytes past the
    /// end of the response are ignored.
    pub fn feed(&mut self, mut data: &[u8], sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
        while !data.is_empty() {
            match self.part {
                Part::Done => return Ok(()),
                Part::Body | Part::ChunkData => {
                    let mut take = data.len();
                    if self.part == Part::ChunkData {
                        take = take.min(self.chunk_left as usize);
                    } else if let Some(cl) = self.content_length {
                        let left = (cl - self.received) as usize;
                        take = take.min(left);
                    }
                    let (body, rest) = data.split_at(take);
                    self.received = self.received.checked_add(take as u32).ok_or(Error::TooLong)?;
                    if !body.is_empty() && !sink(body) {
                        return Err(Error::Stopped);
                    }
                    data = rest;
                    if self.part == Part::ChunkData {
                        self.chunk_left -= take as u32;
                        if self.chunk_left == 0 {
                            self.part = Part::ChunkEnd;
                        }
                    } else if self.content_length == Some(self.received) {
                        self.part = Part::Done;
                    }
                }
                _ => {
                    // A line, up to LF; a CR before it is dropped.
                    let c = data[0];
                    data = &data[1..];
                    if c == b'\n' {
                        if self.line_n > 0 && self.line[self.line_n - 1] == b'\r' {
                            self.line_n -= 1;
                        }
                        self.on_line()?;
                        self.line_n = 0;
                        self.line_long = false;
                    } else if self.line_n < LINE_MOST {
                        self.line[self.line_n] = c;
                        self.line_n += 1;
                    } else {
                        self.line_long = true;
                    }
                }
            }
        }
        Ok(())
    }

    /// The connection has closed: whether the response was whole. A body without a length ends here.
    pub fn closed(&mut self) -> Result<(), Error> {
        if self.part == Part::Body && self.content_length.is_none() {
            self.part = Part::Done;
        }
        if self.part == Part::Done { Ok(()) } else { Err(Error::Truncated) }
    }
}

impl Default for Response {
    fn default() -> Response {
        Response::new()
    }
}
