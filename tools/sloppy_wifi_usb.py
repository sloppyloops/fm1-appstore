#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""WiFi setup of a running SloppyLoops picker over USB MIDI: the host side of apps/sloppy/wire.rs, as a reference for the
web installer's page (docs/WEB-INSTALLER.md section 7).

    sloppy_wifi_usb.py [--port NAME] hello
    sloppy_wifi_usb.py [--port NAME] scan
    SLOPPY_PASSWORD=... sloppy_wifi_usb.py [--port NAME] join SSID [--no-keep]

Needs mido (and python-rtmidi) for a real port; the protocol itself (frame, parse, Picker) needs nothing, and takes any
transport with send(bytes) and recv(timeout_s) -> bytes or None (one whole F0..F7 message each). tests/sloppy_wifi_usb_test.py
runs it against picker.rs itself on the simulated unit (tests/sloppy_demo_host.rs, SLOPPY_DEMO_USB).
"""
import os
import sys
import time

HELLO, SCAN, JOIN, RESULT, SAVED, STEP = 0x40, 0x41, 0x42, 0x43, 0x44, 0x45
ACCEPTED, BUSY, BAD = 0, 1, 2
STATES = {0: 'starting', 1: 'choosing a network', 2: 'joining', 3: 'getting the catalog', 4: 'in the store'}
STEPS = {0: 'radio', 1: 'finding the network', 2: 'making the key', 3: 'joining', 4: 'getting an address', 5: 'joined',
         6: 'getting the catalog', 7: 'waiting before trying again'}
SECURITY = {0: 'WPA2', 1: 'open', 2: "can't join (WPA3/enterprise/WEP)"}
# apps/sloppy/why.rs: the result codes, never renumbered.
WHY = {0: 'connected', 1: 'not found (5 GHz only? the FM-1 needs 2.4 GHz)', 2: 'WPA3 or company login: not supported',
       3: 'needs a password', 4: 'wrong password', 5: 'too far from the router', 6: "the router didn't answer",
       7: 'the router turned it away', 8: 'the router is full', 9: "the router didn't start the handshake",
       10: 'joined, but no address', 11: 'no internet (name lookup failed)', 12: "can't reach the catalog",
       13: 'this WiFi needs a sign-in page', 14: "the firmware list didn't load right"}
SAVES = {0: 'kept on the FM-1', 1: 'kept with the picker, stored just now', 2: 'not kept: no picker stored on this FM-1',
         3: "the FM-1's memory didn't take it", 4: 'dry run: nothing written'}


def pack7(data):
    """8-to-7, least significant bits first (m-bootloader's send_message, the page's wire.ts)."""
    out, acc, bits, at = [], 0, 0, 0
    while at < len(data) or bits:
        if bits < 7 and at < len(data):
            acc |= data[at] << bits
            bits += 8
            at += 1
        out.append(acc & 0x7F)
        acc >>= 7
        bits = max(bits - 7, 0)
    return out


def unpack7(data):
    out, acc, bits = [], 0, 0
    for b in data:
        acc |= (b & 0x7F) << bits
        bits += 7
        if bits >= 8:
            out.append(acc & 0xFF)
            acc >>= 8
            bits -= 8
    return out


def frame(cmd, body=b''):
    """cmd and body as a whole F0..F7 message: 00 59 cmd, 24-bit length, body, ~sum(body), 7-bit packed."""
    body = bytes(body)
    n = len(body)
    raw = [0x00, 0x59, cmd, n & 0xFF, (n >> 8) & 0xFF, (n >> 16) & 0xFF, *body, ~sum(body) & 0xFF]
    return bytes([0xF0, *pack7(raw), 0xF7])


def parse(msg):
    """A whole message -> (cmd, body bytes), or None if it isn't one of these frames or its sum is wrong."""
    if len(msg) < 2 or msg[0] != 0xF0 or msg[-1] != 0xF7 or any(b & 0x80 for b in msg[1:-1]):
        return None
    u = unpack7(msg[1:-1])
    if len(u) < 7 or u[0] != 0 or u[1] != 0x59:
        return None
    n = u[3] | u[4] << 8 | u[5] << 16
    if len(u) != 7 + n or (~sum(u[6:6 + n]) & 0xFF) != u[6 + n]:
        return None
    return u[2], bytes(u[6:6 + n])


def join_body(ssid, password, keep=True):
    ssid, password = bytes(ssid), bytes(password)
    if not 1 <= len(ssid) <= 32 or not (len(password) == 0 or 8 <= len(password) <= 63):
        raise ValueError('a name of 1-32 bytes, a password empty (open) or 8-63')
    return bytes([1 if keep else 0, len(ssid), *ssid, len(password), *password])


def read_status(b):
    if len(b) < 19 or b[:4] != b'SLPY':
        raise ValueError('not a picker status')
    n = b[18]
    return {'protocol': b[4], 'version': int.from_bytes(b[5:9], 'little'), 'state': b[9],
            'last': None if b[10] == 0xFF else b[10], 'dry': bool(b[11] & 1), 'kept_copy': bool(b[11] & 2),
            'taking_wifi': bool(b[11] & 4), 'rssi': int.from_bytes(b[12:13], 'little', signed=True), 'channel': b[13],
            'ip': '.'.join(map(str, b[14:18])), 'ssid': b[19:19 + n].decode('utf-8', 'replace')}


def read_scan(b):
    if not b or b[0] != ACCEPTED:
        return None
    nets, at = [], 2
    for _ in range(b[1]):
        rssi, bars, sec, ch, n = b[at], b[at + 1], b[at + 2], b[at + 3], b[at + 4]
        name = b[at + 5:at + 5 + n]
        nets.append({'ssid': name, 'name': name.decode('utf-8', 'replace'), 'rssi': rssi - 256 if rssi > 127 else rssi,
                     'bars': bars, 'security': sec, 'channel': ch})
        at += 5 + n
    return nets


def read_result(b):
    return {'code': b[0], 'why': WHY.get(b[0], f'code {b[0]}'), 'step': b[1], 'rssi': b[2] - 256 if b[2] > 127 else b[2],
            'channel': b[3], 'refused': (b[4], b[5] | b[6] << 8), 'ip': '.'.join(map(str, b[7:11]))}


class Picker:
    """The page's side. Timeouts (contract section 7): HELLO 1 s (try every 0.5 s for up to 15 s after the picker
    starts: it comes back on USB as a new device), SCAN 6 s, JOIN's answer 1 s, its RESULT 60 s from the answer
    (a backoff adds 15 s), SAVED 30 s after RESULT."""

    def __init__(self, transport, log=lambda *a: None):
        self.t, self.log = transport, log

    def ask(self, cmd, body=b'', timeout=1.0, want=None):
        self.t.send(frame(cmd, body))
        return self.wait(want or {cmd, 0}, timeout)

    def wait(self, cmds, timeout):
        """The next message with one of cmds (STEPs on the way are logged): (cmd, body), or None at the timeout."""
        end = time.monotonic() + timeout
        while (left := end - time.monotonic()) > 0:
            m = self.t.recv(left)
            p = parse(m) if m else None
            if not p:
                continue
            if p[0] == STEP and STEP not in cmds:
                self.log('step', STEPS.get(p[1][0], p[1][0]), *p[1][1:])
                continue
            if p[0] in cmds:
                return p
            self.log('unexpected', hex(p[0]), p[1].hex())
        return None

    def hello(self, tries=1, gap=0.5):
        for _ in range(tries):
            p = self.ask(HELLO)
            if p and p[0] == HELLO:
                return read_status(p[1])
            if p and p[0] == 0:
                return None  # MIDI mode (or another frame speaker) refused: not the picker
            time.sleep(gap)
        return None

    def scan(self):
        p = self.ask(SCAN, timeout=6.0)
        if not p or p[0] != SCAN:
            return None
        return read_scan(p[1]) if p[1][:1] == bytes([ACCEPTED]) else 'busy'

    def join(self, ssid, password, keep=True, timeout=75.0):
        """Joins; the result as read_result, with 'saved' (SAVES' key) if it worked and was to be kept. None: no
        answer; 'busy' / 'bad': refused at once."""
        p = self.ask(JOIN, join_body(ssid, password, keep))
        if not p or p[0] != JOIN:
            return None
        if p[1][0] != ACCEPTED:
            return {BUSY: 'busy', BAD: 'bad'}.get(p[1][0], 'refused')
        p = self.wait({RESULT}, timeout)
        if not p:
            return None
        r = read_result(p[1])
        if r['code'] == 0 and keep:
            s = self.wait({SAVED}, 30.0)
            r['saved'] = s[1][0] if s else None
        return r


class MidoTransport:
    """A real port (mido + python-rtmidi). The picker is `FM-1 SloppyLoops` (Windows may keep MIDI mode's name,
    `FM-1 Update`: ask HELLO to tell them apart)."""

    def __init__(self, name=None):
        import mido
        names = [n for n in mido.get_input_names() if 'FM-1' in n] if name is None else [name]
        if not names:
            raise SystemExit('no FM-1 port (is the picker running, the cable in?)')
        outs = [n for n in mido.get_output_names() if n == names[0] or 'FM-1' in n]
        self.inp, self.out = mido.open_input(names[0]), mido.open_output(outs[0])

    def send(self, msg):
        import mido
        self.out.send(mido.Message('sysex', data=list(msg[1:-1])))

    def recv(self, timeout):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            m = self.inp.poll()
            if m is not None and m.type == 'sysex':
                return bytes([0xF0, *m.data, 0xF7])
            time.sleep(0.005)
        return None


class SocketTransport:
    """Raw MIDI bytes over a TCP connection (the simulated unit's SLOPPY_DEMO_USB)."""

    def __init__(self, conn):
        self.c, self.buf = conn, b''

    def send(self, msg):
        self.c.sendall(msg)

    def recv(self, timeout):
        end = time.monotonic() + timeout
        while True:
            s = self.buf.find(0xF0)
            e = self.buf.find(0xF7, s) if s >= 0 else -1
            if e >= 0:
                m, self.buf = self.buf[s:e + 1], self.buf[e + 1:]
                return m
            left = end - time.monotonic()
            if left <= 0:
                return None
            self.c.settimeout(left)
            try:
                d = self.c.recv(4096)
            except OSError:
                return None
            if not d:
                return None
            self.buf += d


def main(argv):
    port = None
    if len(argv) > 2 and argv[1] == '--port':
        port, argv = argv[2], argv[:1] + argv[3:]
    if len(argv) < 2 or argv[1] not in ('hello', 'scan', 'join'):
        raise SystemExit(__doc__)
    p = Picker(MidoTransport(port), log=lambda *a: print(' ', *a))
    st = p.hello(tries=30)
    if not st:
        raise SystemExit('no picker answered HELLO (MIDI mode answers 0x40 with a refusal)')
    print(f"picker {st['version']}: {STATES.get(st['state'], st['state'])}, network {st['ssid']!r}, last "
          f"{WHY.get(st['last'], st['last'])}, {st['ip']}")
    if argv[1] == 'scan':
        nets = p.scan()
        if nets in (None, 'busy'):
            raise SystemExit(f'scan: {nets or "no answer"}')
        for n in nets:
            print(f"{n['name']!r:34} {n['rssi']:4} dBm {'#' * n['bars']:4} ch {n['channel']:2} {SECURITY.get(n['security'])}")
    elif argv[1] == 'join':
        r = p.join(argv[2].encode(), os.environ.get('SLOPPY_PASSWORD', '').encode(), keep='--no-keep' not in argv)
        if not isinstance(r, dict):
            raise SystemExit(f'join: {r or "no answer"}')
        print(f"join: {r['why']} ({r['rssi']} dBm, ch {r['channel']}, {r['ip']})"
              + (f"; {SAVES.get(r.get('saved'), r.get('saved'))}" if 'saved' in r else ''))
        return 0 if r['code'] == 0 else 1
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
