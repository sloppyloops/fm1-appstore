# SPDX-License-Identifier: MIT
"""A field report from a unit: the /get route started the RAM
picker 0.16 (install=1) over a flash holding Felucca and an OLDER copy of ours in slot B (0.14, SLP2 gen 2, v 0x0e, body
whole), and 0.16 did not keep itself: no keep metric, slot B still 0.14. An older copy of ours is ours: the /get keep
must replace it (every 0.13/0.14 unit takes this path).

Starts from the real flash read off that unit before the picker ran (B0.bin, sha c7f65ff6..., not in this repository:
SLOPPY_KEEP016_B0), the RAM picker with install=1 over a catalog (SLOPPY_KEEP016_SERVE) (its picker-fm1 is 0.16), and checks:
- kept: "picker: kept in bd000", metric ev=selfinstall (no why), slot B now this catalog's picker (v16), confirmed, its
  body whole (head + APP1 + CRC16 as boot v2 checks), the history beside it (0xD8000) still there;
- nothing else: every byte outside slot B's own copy [0xBD000, 0xD8000) is B0's (Felucca's projects, presets, USR1-3,
  banks, slot A 'FELU', boot and key areas).

SLOPPY_KEEP016_B0 / SLOPPY_KEEP016_SERVE name them elsewhere; skipped without them."""
from pathlib import Path
import hashlib
import os
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT  # noqa: E402

b0 = Path(os.environ.get('SLOPPY_KEEP016_B0', str(ROOT.parent / 'B0.bin')))
serve = Path(os.environ.get('SLOPPY_KEEP016_SERVE', str(ROOT.parent / 'serve-keep016')))
B0_SHA = 'c7f65ff6ac63bbba67b05651b3c815da9e64e5e715869ffffbdf8389b036e582'
if not b0.exists() or not all((serve / f).exists() for f in ('picker-fm1.sig', 'picker-fm1.bin', 'felucca.man')):
    print(f'sloppy keep016: no {b0} or no {serve} with picker-fm1 + felucca, skipped')
    sys.exit(0)
unit = b0.read_bytes()
if hashlib.sha256(unit).hexdigest() != B0_SHA:
    sys.exit(f'sloppy keep016: {b0} is not the expected B0 (sha {B0_SHA[:8]}...)')
host = os.environ.get('SLOPPY_KEEP016_HOST')
if not host:
    subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
    host = ROOT / 'build/host/sloppy_demo_host'
B, KEEP, SLOT_END = 0xBD000, 0xD8000, 0xD9000


def crc16(data, crc=0):
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) if crc & 0x8000 else crc << 1
            crc &= 0xFFFF
    return crc


def copy_at(f, base):
    """(size, generation, confirmed, version) of a copy at base that checks in full (relocate::valid), else None."""
    h = f[base:base + 16]
    if h[:4] != b'SLP2' or int.from_bytes(h[14:16], 'little') != crc16(h[12:14], crc16(h[:10])):
        return None
    n = int.from_bytes(h[4:8], 'little')
    body, t = f[base + 16:base + 16 + n - 8], f[base + 16 + n - 8:base + 16 + n]
    if t[:4] != b'APP1' or t[6] not in (0, 1) or t[7] != 1 or int.from_bytes(t[4:6], 'little') != crc16(body):
        return None
    return n, int.from_bytes(h[8:10], 'little'), h[10] == 0, int.from_bytes(h[12:14], 'little')


def fail(why, said, log):
    sys.exit(f'sloppy keep016: {why}\n--- stdout\n{said[-3000:]}\n--- log\n{log[-3000:]}')


old = copy_at(unit, B)
assert old and old[3] == 14, f'B0: slot B is not the 0.14 copy: {old}'
def run(d, name, flash):
    out = d / name
    out.mkdir(parents=True)
    (d / f'{name}.in').write_bytes(flash)
    script = d / f'{name}.txt'
    script.write_text('settings: install=1\nkeys: wait home; wait 12000\n')
    env = dict(os.environ, SLOPPY_DEMO_FLASH_OUT=str(out / 'flash.bin'), SLOPPY_DEMO_FLASH_IN=str(d / f'{name}.in'),
               SLOPPY_DEMO_FW='felucca')
    for k in ('SLOPPY_DEMO_CUT', 'SLOPPY_DEMO_FROM', 'SLOPPY_DEMO_TRIAL'):
        env.pop(k, None)
    r = subprocess.run([str(host), serve, script, out], capture_output=True, text=True, timeout=900, env=env)
    log = (out / 'log.txt').read_text(errors='replace') if (out / 'log.txt').exists() else ''
    if r.returncode:
        fail(f'{name}: the host failed', r.stdout + r.stderr, log)
    ops = [(int(t), k, int(a, 16)) for t, k, a in (l.split() for l in (out / 'flash.bin.ops').read_text().splitlines())]
    return r.stdout, log, (out / 'flash.bin').read_bytes(), ops


old = copy_at(unit, B)
assert old and old[3] == 14, f'B0: slot B is not the 0.14 copy: {old}'
with (tempfile.TemporaryDirectory() if not os.environ.get('SLOPPY_KEEP016_OUT') else open(os.devnull)) as tmp:
    d = Path(os.environ.get('SLOPPY_KEEP016_OUT') or tmp)
    said, log, after, ops = run(d, 'get-keep', unit)
    new = copy_at(after, B)
    if 'picker: kept in bd000' not in log or 'ev=selfinstall' not in said or 'why=' in said.split('ev=selfinstall', 1)[1].split('"', 1)[0]:
        fail(f'0.16 did not keep itself over the 0.14 copy in B (slot B now {new})', said, log)
    if not new or new[3] != 16 or not new[2]:
        fail(f'slot B is not a whole, confirmed 0.16 copy: {new}', said, log)
    if new[0] != (serve / 'picker-fm1.bin').stat().st_size - 16:
        fail(f'slot B is not the catalog\'s picker-fm1 (size {new[0]})', said, log)
    outside = [o for o in ops if not (B <= o[2] < KEEP)]
    if outside:
        fail(f'flash written outside slot B\'s own copy: {outside[:4]}', said, log)
    diff = [a for a in range(0, len(unit), 0x1000) if not (B <= a < KEEP) and after[a:a + 0x1000] != unit[a:a + 0x1000]]
    if diff:
        fail(f'sectors outside slot B\'s copy changed: {[hex(a) for a in diff[:6]]}', said, log)
    if after[KEEP:KEEP + 8] != b'SLPYHIS1':
        fail('the history beside the copy (0xD8000) is gone', said, log)
    print(f'sloppy keep016: from B0: 0.14 in B replaced by 0.16 (confirmed, gen {new[1]}), {len(ops)} flash ops all in '
          f'[0xBD000, 0xD8000), every other byte = B0 (Felucca data, slot A FELU, boot + key areas), history kept')
    # The /get route again on that unit: the copy in B is the catalog's already: nothing written.
    said, log, again, ops = run(d, 'get-again', after)
    if 'picker: from RAM, the kept copy is 16' not in log or ops or again != after:
        fail(f'get-again: a current copy in B was written over ({len(ops)} ops)', said, log)
    print('sloppy keep016: get-again: the copy in B is current (16): 0 flash ops, flash byte for byte as before')
print('sloppy keep016 OK')
