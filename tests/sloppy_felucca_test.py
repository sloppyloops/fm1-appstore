# SPDX-License-Identifier: MIT
"""Store policy rule 3, the Felucca case (observed on a unit) on picker.rs itself
(tests/sloppy_demo_host.rs): Felucca 1.8.4 keeps projects at [0x97000, 0x9F000), FM6 presets at 0x9F000, samples
USR1-3 at [0xA0000, 0xDC000) (over both picker slots) and preset banks up to 0xE0000, while its catalog footprint says
only [0xE0000, 0xE9000). A SloppyLoops head left at 0x9F000 over that data (report step 2). The picker never erases or
programs a sector that isn't blank or provably its own (a copy that checks in full):

- get-keep: the /get keep (RAM picker, install=1) refuses: "Not kept / This firmware's data is there. / Back any time:
  sloppyloops.io/get", metric why=foreign, 0 flash operations, the flash byte for byte as before (report step 1).
- get-install: then a store install (siren): the keep before it refuses the same way, then the no-room screen; REC:
  0 flash operations.
- start: a copy of ours in slot B (as step 1 left it), started from it (heal, clean-up of an older copy): nothing in
  slot A, nothing of Felucca's data touched (report step 2).
- remove: Remove SloppyLoops from there: B's copy erased, slot A byte for byte as it was.

Uses the live catalog read only (picker-fm1 for the keep), like sloppy_noroom_test.py; skipped without it."""
from pathlib import Path
import os
import random
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT  # noqa: E402

prod = Path(os.environ.get('SLOPPY_NOROOM_PROD', str(ROOT.parent / 'serve-prod')))
sfx = ROOT / 'build/fm1/sloppy-sfx.app'
if not all((prod / f).exists() for f in ('picker-fm1.sig', 'felucca.img', 'siren.man')) or not sfx.exists():
    print(f'sloppy felucca: no {prod} with picker-fm1 + felucca + siren, or no build/fm1/sloppy-sfx.app, skipped')
    sys.exit(0)
host = os.environ.get('SLOPPY_FELUCCA_HOST')
if not host:
    subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
    host = ROOT / 'build/host/sloppy_demo_host'
SLOTS, SLOT_SIZE, SEC = (0x9F000, 0xBD000), 0x1C000, 0x1000
FELUCCA_DATA = [(0x97000, 0x8000), (0x9F000, 0x1000), (0xA0000, 0x14000), (0xB4000, 0x14000), (0xC8000, 0x14000), (0xDC000, 0x4000)]


def crc16(data, crc=0):
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) if crc & 0x8000 else crc << 1
            crc &= 0xFFFF
    return crc


def head(size, generation, version, confirmed):
    h = bytearray(b'SLP2' + size.to_bytes(4, 'little') + generation.to_bytes(2, 'little') + bytes([0 if confirmed else 0xFF, 0xFF])
                  + version.to_bytes(2, 'little'))
    return bytes(h) + crc16(h[12:14], crc16(h[:10])).to_bytes(2, 'little')


def felucca_unit():
    """Felucca installed, its data where its source says, a stale SloppyLoops head at 0x9F000 over it."""
    f = bytearray(b'\xff' * 0x100000)
    img = (prod / 'felucca.img').read_bytes()[:0x8F000]
    f[0x4000:0x4000 + len(img)] = img
    rng = random.Random(0xFE1)
    for at, n in FELUCCA_DATA:
        f[at:at + n] = bytes(rng.randrange(256) for _ in range(n))
    for k, at in enumerate((0xA0000, 0xB4000, 0xC8000)):
        f[at:at + 8] = b'USR' + bytes([0x31 + k]) + bytes([0, 0, 1, 0])
    f[SLOTS[0]:SLOTS[0] + 16] = head(108_552, 1, 13, True)
    return f


def run(d, name, keys, flash, get=False, env_extra=None):
    out = Path(d) / name
    out.mkdir()
    (Path(d) / f'{name}.in').write_bytes(flash)
    script = Path(d) / f'{name}.txt'
    script.write_text(('settings: install=1\n' if get else '') + f'keys: {keys}\n')
    env = dict(os.environ, SLOPPY_DEMO_FLASH_OUT=str(out / 'flash.bin'), SLOPPY_DEMO_FLASH_IN=str(Path(d) / f'{name}.in'),
               SLOPPY_DEMO_FW='felucca')
    for k in ('SLOPPY_DEMO_CUT', 'SLOPPY_DEMO_FROM', 'SLOPPY_DEMO_TRIAL'):
        env.pop(k, None)
    env.update(env_extra or {})
    r = subprocess.run([str(host), prod, script, out] + ([] if get else [sfx]), capture_output=True, text=True, timeout=900, env=env)
    if r.returncode:
        sys.exit(f'sloppy felucca {name}: the host failed\n{r.stdout[-3000:]}\n{r.stderr[-3000:]}')
    ops = [(int(t), k, int(a, 16)) for t, k, a in (l.split() for l in (out / 'flash.bin.ops').read_text().splitlines())]
    return r.stdout, (out / 'log.txt').read_text(errors='replace'), (out / 'flash.bin').read_bytes(), ops


def fail(name, why, said, log):
    sys.exit(f'sloppy felucca {name}: {why}\n--- stdout\n{said[-2500:]}\n--- log\n{log[-2500:]}')


keep_out = os.environ.get('SLOPPY_FELUCCA_OUT')  # a new dir to keep every case's flash, log and frames in
with (tempfile.TemporaryDirectory() if not keep_out else open(os.devnull)) as tmp:
    d = keep_out or tmp
    unit = felucca_unit()
    # Report step 1: the /get keep.
    said, log, after, ops = run(d, 'get-keep', 'wait home; wait 12000', unit, get=True)
    if 'not kept: 3311' not in log or 'why=foreign' not in said:
        fail('get-keep', 'the /get keep did not refuse with why=foreign (3311)', said, log)
    if ops or after != unit:
        fail('get-keep', f'flash written: {len(ops)} ops, first {ops[:3]}', said, log)
    print('sloppy felucca: get-keep: not kept (why=foreign), 0 flash ops, flash byte for byte as before')
    # ...then a store install from the not-kept RAM picker: the keep before it refuses too, then the no-room screen.
    keys = 'wait home; wait 2000; type siren; wait idle; play; wait idle; hold play 1500; wait 4000; rec; wait 2000; rec; wait 3000'
    said, log, after, ops = run(d, 'get-install', keys, unit, get=True)
    if 'not kept: 3311' not in log or 'why=pre-foreign' not in said:
        fail('get-install', 'the keep before the install did not refuse (pre-foreign)', said, log)
    if ops or after != unit or 'reset after the install' in said:
        fail('get-install', f'flash written or installed without PLAY: {len(ops)} ops', said, log)
    print('sloppy felucca: get-install: keep before the install refused (pre-foreign), no-room screen, REC: 0 flash ops')
    # Report step 2: a copy of ours in B (this build's), the stale head in A over USR1/USR2; started from B.
    two = bytearray(unit)
    sx = sfx.read_bytes()
    b0 = SLOTS[1]
    two[b0:b0 + SLOT_SIZE] = b'\xff' * SLOT_SIZE
    two[b0:b0 + 16] = head(len(sx), 2, 16, True)
    two[b0 + 16:b0 + 16 + len(sx)] = sx
    said, log, after, ops = run(d, 'start', 'wait home; wait 7000; rec', two, env_extra={'SLOPPY_DEMO_FROM': '0xBD000'})
    a = slice(SLOTS[0], SLOTS[0] + SLOT_SIZE)
    if after[a] != two[a] or any(SLOTS[0] <= o[2] < SLOTS[0] + SLOT_SIZE for o in ops):
        fail('start', f'slot A (Felucca data under a stale head) written: {[o for o in ops if SLOTS[0] <= o[2] < SLOTS[1]][:3]}', said, log)
    foot = b0 + ((16 + len(sx) + SEC - 1) // SEC + 1) * SEC
    outside = [o for o in ops if not (b0 <= o[2] < foot)]
    if outside:
        fail('start', f'flash outside B written: {outside[:3]}', said, log)
    print(f'sloppy felucca: start from B: slot A untouched, {len(ops)} ops all in B\'s own copy/keep sector')
    # Remove from there: B's copy goes, A stays byte for byte.
    said, log, after, ops = run(d, 'remove', 'wait home; glo; prev; play; hold play 1500; wait 3000; play; wait 10000', two,
                                env_extra={'SLOPPY_DEMO_FROM': '0xBD000'})
    if 'remove: done' not in log or after[b0:b0 + 16] == two[b0:b0 + 16]:
        fail('remove', 'Remove did not erase the copy in B', said, log)
    if after[a] != two[a] or any(not (b0 <= o[2] < foot) for o in ops):
        fail('remove', f'Remove wrote outside B\'s own copy: {[o for o in ops if not (b0 <= o[2] < foot)][:3]}', said, log)
    print(f'sloppy felucca: remove: B\'s copy erased ({len(ops)} ops, all in B), slot A byte for byte as it was')
print('sloppy felucca OK')
