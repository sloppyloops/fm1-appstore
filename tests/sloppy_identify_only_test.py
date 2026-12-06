# SPDX-License-Identifier: MIT
"""Identify-only catalog records (for stock units): an index entry with image_bytes 0 (image_kib 0, no package
served) names a firmware the picker must RECOGNISE on a unit (find_installed: its app-area hash; its manifest then
says where that firmware writes) but never LIST or OFFER: stock M-VAVE V15 units, the common new-user case, whose
firmware we don't redistribute. dir.rs `search` skips such records; picker.rs `cat_list` compacts them out of every
carousel page (Popular, New, the genre pages, A-Z, My Library). find_installed is untouched.

On picker.rs itself (tests/sloppy_demo_host.rs), with a dev-key catalog made here from ../serve-full's first firmwares
plus one record "zz-stock" (name "Aardvark Stock": first in A-Z; rank 1, newest, every carousel tag: it belongs on
every page) whose app hash is the unit's app area and whose manifest has a narrow measured footprint:
- walk (the stored copy in slot B, the unit's app = zz-stock's): every carousel page opened (its first firmware's page
  opened, then SELECT along it), then a search for "aardvark" and "stock" with PLAY: zz-stock's thumbnail is never
  asked for, its page never opens ("open zz-stock"), its image never fetched (never installable);
  recognised: heal() reads zz-stock's manifest (the request is there) and, its footprint clear of slot A, makes a
  second copy in slot A; every flash op in the picker's slots [0x9F000, 0xD9000), none in the app area or the
  footprint, every byte outside the slots as before;
- listed (control: the same record with a real image): the same walk DOES ask for its thumbnail and open its page, so
  the walk would catch a listing;
- unknown (control: no zz-stock record): heal() is not "a second copy made in slot A" (all of VM assumed), so the
  identify-only record is what made it recognised;
- get-keep (/get: the RAM picker, install=1, no stored copy, blank slots as on a stock unit): it keeps itself and heal()
  makes the second copy (zz-stock's footprint clears both slots), nothing written outside the picker slots, and a
  second /get writes nothing.

Skipped without ../serve-full, ../keys/dev-catalog.seed or build/fm1/sloppy-sfx.app."""
from pathlib import Path
import hashlib
import os
import shutil
import struct
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT  # noqa: E402
sys.path.insert(0, str(ROOT / 'tools'))
import sloppy_catalog as sc  # noqa: E402

full = ROOT.parent / 'serve-full'
seed_file = ROOT.parent / 'keys/dev-catalog.seed'
sfx = ROOT / 'build/fm1/sloppy-sfx.app'
if not (full / 'index-p0.sig').exists() or not seed_file.exists() or not sfx.exists():
    print('sloppy identify-only: no ../serve-full, ../keys/dev-catalog.seed or build/fm1/sloppy-sfx.app here, skipped')
    sys.exit(0)
try:
    import cryptography  # noqa: F401
except ImportError:
    print('sloppy identify-only: no Python cryptography for signing, skipped')
    sys.exit(0)
subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
HOST = ROOT / 'build/host/sloppy_demo_host'
seed = seed_file.read_bytes()
FID, NAME = 'zz-stock', 'Aardvark Stock'
APP_AT, APP_END = 0x4000, 0x93000
FOOTPRINT = [(0xE0000, 0x9000), (0xF0000, 0x2000)]
SLOTS_LO, SLOTS_HI = 0x9F000, 0xD9000
ENTRY, HEAD = 320, 32
KEEP = 12

# The unit's app area: bytes of no catalog firmware (a stock unit's, as far as the catalog is concerned).
raw = bytearray(b'\xff' * APP_END)
for i in range(APP_AT, APP_END):
    raw[i] = (i * 131 + (i >> 9)) & 0xFF
u = dict(raw=bytes(raw), key=0x980F, area=APP_AT, size=APP_END - APP_AT, end=APP_END, res=None,
         sha256=hashlib.sha256(b'zz-stock package').digest(), identity='TEST')
app = sc.extents_of(u)[0][1]
assert len(app) == APP_END - APP_AT
body, image = sc.manifest_body(FID, NAME, 'Stock firmware', '15', u, f'{FID}.img', (), FOOTPRINT, clean_over=[])
man = sc.signed(body, seed)
thumb = sc.qoi_encode(120, 120, bytes(v for y in range(120) for x in range(120) for v in (200, 255 - y, 77)))


def serve(d, name, record, image_bytes=0, picker=False):
    """A one-page catalog: ../serve-full's first KEEP firmwares (their files linked), and zz-stock in front if record."""
    out = Path(d) / name
    out.mkdir()
    for f in full.iterdir():
        if not f.name.startswith(('index', 'catalog', 'picker-fm1')):
            (out / f.name).symlink_to(f)
    p0 = (full / 'index-p0.sig').read_bytes()[80:]
    assert p0[:8] == b'SLPYIDX1'
    _, count, serial, created = struct.unpack_from('<HHIQ', p0, 8)
    records = [p0[HEAD + k * ENTRY:HEAD + (k + 1) * ENTRY] for k in range(min(KEEP, count))]
    if record:
        e = dict(id=FID, name=NAME, line='Stock firmware', version='15', image_bytes=image_bytes, manifest=man, app=app,
                 refused=(), thumb=thumb, tags=0xCF, author='M-VAVE', rank=1, added=created)
        records.insert(0, sc.index_body([e], serial, created)[HEAD:])
        (out / f'{FID}.man').write_bytes(man)
        (out / f'{FID}.qoi').write_bytes(thumb)
        if image_bytes:
            (out / f'{FID}.img').write_bytes(image)
    body = bytearray(p0[:HEAD])
    struct.pack_into('<H', body, 10, len(records))
    body += b''.join(records)
    signed = sc.signed(bytes(body), seed)
    (out / 'index-p0.sig').write_bytes(signed)
    (out / 'index.sig').write_bytes(signed)
    (out / 'catalog.sig').write_bytes(sc.signed(sc.catalog_head_body([signed], serial, created), seed))
    # The unit's firmware for the demo host (SLOPPY_DEMO_FW=unit-app): not in the index, never asked for.
    (out / 'unit-app.img').write_bytes(app)
    if picker:
        sc.picker_files(sfx.read_bytes(), 16, seed, str(out))
    return out


# Every carousel page (dir::CATS: 10; NEXT goes along them), one run each (a key script is one settings line: 512 B
# at most): the page's first firmware opened and left, then SELECT along it; then a search for the name and one for
# "stock", PLAY on what it found.
PAGES = ['wait home; wait idle; ' + (f'next x{i} every 700; wait idle; ' if i else '')
         + 'play; wait 2500; rec; wait 1500; sel +6 every 250; wait idle; wait 500' for i in range(10)]
SEARCHES = [f'wait home; wait idle; type {w}; wait 2500; play; wait 2500; rec; wait 1500' for w in ('aardvark', 'stock')]


def walk(d, name, at):
    """Every page and both searches: the logs and requests joined, every run's flash and ops."""
    logs, asked, runs = [], [], []
    for k, keys in enumerate(PAGES + SEARCHES):
        log, a, flash, ops = run(d, f'{name}-{k}', at, keys)
        logs.append(log)
        asked += a
        runs.append((flash, ops))
    return '\n'.join(logs), asked, runs


def run(d, name, at, keys, get=False, flash_in=None):
    out = Path(d) / f'out-{name}'
    out.mkdir()
    script = Path(d) / f'{name}.txt'
    script.write_text(('settings: install=1\n' if get else '') + f'keys: {keys}\n')
    env = dict(os.environ, SLOPPY_DEMO_FW='unit-app', SLOPPY_DEMO_FLASH_OUT=str(out / 'flash.bin'))
    for k in ('SLOPPY_DEMO_CUT', 'SLOPPY_DEMO_FROM', 'SLOPPY_DEMO_TRIAL', 'SLOPPY_DEMO_FALLBACK', 'SLOPPY_DEMO_FLASH_IN'):
        env.pop(k, None)
    if flash_in is not None:
        (Path(d) / f'{name}.in').write_bytes(flash_in)
        env['SLOPPY_DEMO_FLASH_IN'] = str(Path(d) / f'{name}.in')
    r = subprocess.run([str(HOST), str(at), str(script), str(out)] + ([] if get else [str(sfx)]), capture_output=True,
                       text=True, timeout=900, env=env)
    log = (out / 'log.txt').read_text(errors='replace') if (out / 'log.txt').exists() else ''
    if r.returncode:
        sys.exit(f'sloppy identify-only {name}: the host failed\n{r.stdout[-2000:]}\n{r.stderr[-2000:]}\n{log[-2000:]}')
    ops = [(int(t), k, int(a, 16)) for t, k, a in (l.split() for l in (out / 'flash.bin.ops').read_text().splitlines())]
    asked = (out / 'requests.txt').read_text().split()
    return log, asked, (out / 'flash.bin').read_bytes(), ops


def fail(name, why, log):
    sys.exit(f'sloppy identify-only {name}: {why}\n--- log\n{log[-3000:]}')


def heal_line(log):
    return next((l for l in log.splitlines() if l.startswith('picker: copies: ')), '(no heal line)')


def in_runs(a, runs):
    return any(s <= a < s + n for s, n in runs)


with (tempfile.TemporaryDirectory() if not os.environ.get('SLOPPY_IDONLY_OUT') else open(os.devnull)) as tmp:
    d = os.environ.get('SLOPPY_IDONLY_OUT') or tmp
    # The flash the walk starts from, outside the picker's slots (the demo host's: unit-app in the app area, erased
    # elsewhere; the sfx in slot B).
    base = serve(d, 'serve-id', True)
    flash0 = bytearray(b'\xff' * 0x10_0000)
    flash0[APP_AT:APP_AT + len(app)] = app
    log, asked, runs = walk(d, 'walk', base)
    if f'open {FID}' in log:
        fail('walk', 'zz-stock\'s page opened: it is listed', log)
    for f in (f'{FID}.qoi', f'{FID}.img', f'{FID}.inf', f'{FID}.mp3'):
        if any(p.endswith('/' + f) or p == f for p in asked):
            fail('walk', f'{f} was asked for: zz-stock is listed or offered', log)
    opened = sorted({l.split()[1] for l in log.splitlines() if l.startswith('open ')})
    if len(opened) < 3:
        fail('walk', f'the walk opened too few pages to mean anything: {opened}', log)
    if not any(p.endswith(f'/{FID}.man') for p in asked):
        fail('walk', 'zz-stock\'s manifest was never read: not recognised', log)
    if 'a second copy made in slot A' not in heal_line(log):
        fail('walk', f'heal did not use zz-stock\'s footprint: {heal_line(log)}', log)
    for after, ops in runs:
        bad = [o for o in ops if not (SLOTS_LO <= o[2] < SLOTS_HI) or in_runs(o[2], FOOTPRINT) or APP_AT <= o[2] < APP_END]
        if not ops or bad:
            fail('walk', f'{len(ops)} flash ops, outside the picker slots (or in the app / footprint): {bad[:4]}', log)
        changed = [a for a in range(0, len(after), 0x1000) if not (SLOTS_LO <= a < SLOTS_HI) and after[a:a + 0x1000] != flash0[a:a + 0x1000]]
        if changed:
            fail('walk', f'sectors outside the picker slots changed: {[hex(a) for a in changed[:6]]}', log)
    ops = runs[0][1]
    print(f'sloppy identify-only: walk: 10 carousel pages + 2 searches, pages opened {len(opened)} '
          f'({", ".join(opened[:5])}...), zz-stock never listed, opened or fetched (.qoi/.img/.inf/.mp3: 0 requests); '
          f'recognised: its manifest read, "{heal_line(log)[16:]}", {len(ops)} flash ops all in the picker slots')

    # Control: the same record with a real image is listed: the walk catches it.
    listed = serve(d, 'serve-listed', True, image_bytes=len(image))
    log, asked, _ = walk(d, 'listed', listed)
    if f'open {FID}' not in log or not any(p.endswith(f'/{FID}.qoi') for p in asked):
        fail('listed', 'with a real image zz-stock was not shown: the walk proves nothing', log)
    print(f'sloppy identify-only: control listed: with image_bytes {len(image)} the same walk shows it (thumbnail '
          f'asked for {sum(p.endswith(f"/{FID}.qoi") for p in asked)}x, its page opened)')

    # Control: no record: not recognised, all of VM assumed.
    unknown = serve(d, 'serve-unknown', False)
    log, _, _, _ = run(d, 'unknown', unknown, 'wait home; wait idle; end')
    if 'a second copy made in slot A' in heal_line(log):
        fail('unknown', 'heal made a second copy with the firmware unknown: the control proves nothing', log)
    print(f'sloppy identify-only: control unknown (no record): "{heal_line(log)[16:]}"')

    # /get on that unit: the RAM picker keeps itself clear of zz-stock's footprint; then again: nothing written.
    fresh = bytes(flash0)
    getserve = serve(d, 'serve-get', True, picker=True)
    log, asked, kept, ops = run(d, 'get-keep', getserve, 'wait home; wait idle; wait 8000', get=True, flash_in=fresh)
    slot = next((l.split()[3] for l in log.splitlines() if l.startswith('picker: kept in ')), None)
    if slot not in ('9f000', 'bd000'):
        fail('get-keep', 'the /get picker did not keep itself', log)
    # Kept in that slot, and heal() makes the second copy in the other (zz-stock's footprint clears both).
    bad = [o for o in ops if not (SLOTS_LO <= o[2] < SLOTS_HI) or in_runs(o[2], FOOTPRINT) or APP_AT <= o[2] < APP_END]
    if bad:
        fail('get-keep', f'flash written outside the picker slots: {bad[:4]}', log)
    changed = [a for a in range(0, len(kept), 0x1000) if not (SLOTS_LO <= a < SLOTS_HI) and kept[a:a + 0x1000] != fresh[a:a + 0x1000]]
    if changed or any(p.endswith(f'/{FID}.img') for p in asked):
        fail('get-keep', f'sectors outside the picker slots changed: {[hex(a) for a in changed[:6]]}', log)
    log2, _, again, ops2 = run(d, 'get-again', getserve, 'wait home; wait idle; wait 8000', get=True, flash_in=kept)
    if ops2 or again != kept:
        fail('get-again', f'a second /get wrote {len(ops2)} ops', log2)
    print(f'sloppy identify-only: /get: kept in {slot}, "{heal_line(log)[16:]}" ({len(ops)} flash ops, all in the '
          f'picker slots, none in the app area or the footprint); /get again: 0 ops')
print('sloppy identify-only OK')
