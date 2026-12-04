# SPDX-License-Identifier: MIT
"""WiFi setup over USB MIDI (apps/sloppy/wire.rs, docs/WEB-INSTALLER.md section 7): tools/sloppy_wifi_usb.py, the
page's reference, first on its own (frames as MIDI mode's, damaged ones refused), then against picker.rs itself on the
simulated unit (tests/sloppy_demo_host.rs with SLOPPY_DEMO_USB): HELLO, SCAN, a JOIN that fails with a wrong password
(the exact code), one that works and is kept, the store's BUSY, and the backoff after three failures in a row."""
from pathlib import Path
import os
import socket
import subprocess
import sys
import tempfile
import threading
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from host import ROOT  # noqa: E402
import sloppy_wifi_usb as w  # noqa: E402

# Frames: MIDI mode's identity request, packed as m-bootloader packs it; round trips; damage refused.
assert w.frame(0x11) == bytes([0xF0, 0x00, 0x32, 0x45, 0x00, 0x00, 0x00, 0x40, 0x7F, 0xF7]), w.frame(0x11).hex()
for n in (0, 1, 7, 8, 98, 594):
    body = bytes((k * 37 + n) & 0xFF for k in range(n))
    m = w.frame(w.SCAN, body)
    assert w.parse(m) == (w.SCAN, body)
    for k in range(1, len(m) - 1):
        bad = bytearray(m)
        bad[k] ^= 1
        assert w.parse(bytes(bad)) in (None,) or w.parse(bytes(bad))[1] != body or w.parse(bytes(bad))[0] != w.SCAN
assert w.join_body(b'studio', b'secret-pass') == bytes([1, 6]) + b'studio' + bytes([11]) + b'secret-pass'
for ssid, pw in ((b'', b'secret-pass'), (b'x' * 33, b'secret-pass'), (b'studio', b'short'), (b'studio', b'p' * 64)):
    try:
        w.join_body(ssid, pw)
        raise SystemExit(f'join_body took {ssid!r} {pw!r}')
    except ValueError:
        pass
print('sloppy wifi usb: frames OK')

serve = ROOT.parent / 'serve-full'
if not (serve / 'index-p0.sig').exists():
    print('sloppy wifi usb: no ../serve-full here, the simulated unit skipped')
    sys.exit(0)
subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
sfx = ROOT / 'build/fm1/sloppy-sfx.app'


def session(d, name, script, env=None, stored=True):
    """The simulated unit started with `script`, its USB to a socket here: a connected Picker, and the process."""
    lsock = socket.socket()
    lsock.bind(('127.0.0.1', 0))
    lsock.listen(1)
    port = lsock.getsockname()[1]
    path = Path(d) / f'{name}.txt'
    path.write_text(script)
    args = [ROOT / 'build/host/sloppy_demo_host', serve, path, Path(d) / name] + ([sfx] if stored and sfx.exists() else [])
    proc = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                            env={**os.environ, 'SLOPPY_DEMO_USB': str(port), **(env or {})})
    out = []
    threading.Thread(target=lambda: out.extend(proc.stdout), daemon=True).start()
    lsock.settimeout(60)
    conn, _ = lsock.accept()
    steps = []
    p = w.Picker(w.SocketTransport(conn), log=lambda *a: steps.append(a))
    return p, proc, out, steps


def end(proc, out):
    proc.wait(timeout=300)
    return ''.join(out)


with tempfile.TemporaryDirectory() as d:
    # No network named (the page leaves it to the unit, or to itself): the list waits; the page asks.
    p, proc, out, steps = session(d, 'setup', 'settings: nossid\nwait 90000\n')
    st = p.hello(tries=40)
    assert st and st['version'] >= 12 and st['ssid'] == '', st
    nets = p.scan()
    assert isinstance(nets, list) and [n['name'] for n in nets] == ['studio', 'Neighbours', 'Cafe free WiFi', 'Office'], nets
    assert [(n['rssi'], n['bars'], n['security'], n['channel']) for n in nets] == [(-48, 4, 0, 6), (-71, 2, 0, 1), (-80, 1, 1, 11), (-88, 1, 2, 13)], nets
    st = p.hello()
    assert st['state'] == 1 and st['taking_wifi'], st
    assert p.ask(w.JOIN, bytes([0, 6]) + b'studio' + bytes([3]) + b'abc') == (w.JOIN, bytes([w.BAD]))
    assert p.ask(0x23, bytes(8)) == (0, bytes([1]))  # MIDI mode's flash read: refused, as MIDI mode refuses what it doesn't take
    r = p.join(nets[0]['ssid'], b'secret-pass', keep=True)
    assert isinstance(r, dict) and r['code'] == 0 and r['ip'] != '0.0.0.0' and r['saved'] in (0, 2), r
    stepped = [s[1] for s in steps if s[0] == 'step']
    assert stepped[:5] == ['radio', 'finding the network', 'making the key', 'joining', 'getting an address'] and 'getting the catalog' in stepped, steps
    st = p.hello(tries=10)
    assert st['state'] == 4 and st['ssid'] == 'studio' and st['last'] == 0, st
    assert p.scan() == 'busy' and p.join(b'studio', b'secret-pass') == 'busy'
    said = end(proc, out)
    if sfx.exists():
        assert r['saved'] == 0 and 'kept network beside it' in said, (r, said[-2000:])
    print(f"sloppy wifi usb: HELLO, SCAN (4 networks), a bad JOIN refused, JOIN studio: {r['why']}, "
          f"{w.SAVES[r['saved']]}; in the store SCAN and JOIN are busy")

    # A wrong password (the code, 4, not 5: the signal was decent), the page tries again: joined. Then three failures in a
    # row to one network: the next waits (STEP 7, 15 s) before trying.
    p, proc, out, steps = session(d, 'wrong', 'settings: nossid\nwait 200000\n', {'SLOPPY_DEMO_JOIN': '4,5,4,4,0'})
    p.hello(tries=40)
    r = p.join(b'studio', b'wrong-pass1', keep=False)
    assert r['code'] == 4 and r['why'] == 'wrong password' and r['rssi'] == -52, r
    st = p.hello()
    assert st['state'] == 1 and st['last'] == 4, st
    r = p.join(b'studio', b'wrong-pass2', keep=False)
    assert r['code'] == 5, r
    r = p.join(b'studio', b'wrong-pass3', keep=False)
    assert r['code'] == 4, r
    steps.clear()
    r = p.join(b'studio', b'wrong-pass4', keep=False)
    assert r['code'] == 4 and ('step', 'waiting before trying again', 15) in steps, steps
    r = p.join(b'studio', b'secret-pass', keep=False, timeout=120)
    assert r['code'] == 0 and 'saved' not in r and ('step', 'waiting before trying again', 15) in steps, (r, steps)
    said = end(proc, out)
    log = (Path(d) / 'wrong' / 'log.txt').read_text()
    assert log.count('waiting 15 s') == 2 and 'kept network beside it' not in said and 'wifi: kept' not in log, log[-3000:]
    print('sloppy wifi usb: wrong password said as 4 (too far as 5), joined on the next try; after three failures in a row '
          'each try waits 15 s (STEP 7); a network not to keep was not kept, a failed one never')
