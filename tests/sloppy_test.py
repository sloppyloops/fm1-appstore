# SPDX-License-Identifier: MIT
"""apps/sloppy on the computer (tests/sloppy_host.rs): the seam, HTTP, the settings, and smoltcp fetching over a
simulated access point and server. Then tools/sloppy_cfg.py: a record it writes reads back in the app's own parser, and
an app it fills keeps a trailer the loaders accept. Dummy settings only."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import build, ROOT  # noqa: E402
sys.path.insert(0, str(ROOT / 'tools'))
import sloppy_cfg  # noqa: E402
import sloppy_catalog  # noqa: E402

host = build('sloppy_host')
result = subprocess.run([host], capture_output=True, text=True, timeout=600)
print(result.stdout, end='')
if result.returncode:
    sys.exit(result.stderr or 'sloppy FAILED')
# As a release build: the production keys only.
release = build('sloppy_release_host')
result = subprocess.run([release], capture_output=True, text=True, timeout=600)
if result.returncode or 'keys OK' not in result.stdout:
    sys.exit(result.stdout + result.stderr or 'sloppy release FAILED')
print('release build: keys OK (production keys only)')

with tempfile.TemporaryDirectory() as d:
    rec = Path(d) / 'rec.bin'
    env = dict(os.environ, SLOPPY_PASSWORD='dummy-pass-123')
    subprocess.run([sys.executable, str(ROOT / 'tools/sloppy_cfg.py'), '--record', str(rec), '--ssid', 'Test Net',
                    '--url', 'http://10.0.0.2:8080/catalog.bin'], check=True, env=env)
    got = subprocess.run([host, '--record', str(rec)], capture_output=True, text=True, check=True).stdout
    assert got == 'ssid=Test Net\npassword=dummy-pass-123\nurl=http://10.0.0.2:8080/catalog.bin\n', got

    # An app as built: code, the empty record, more, and the trailer stage2.py adds.
    body = b'\x01' * 100 + sloppy_cfg.EMPTY + bytes(sloppy_cfg.SIZE - 8) + b'\x02' * 50
    app = body + b'APP1' + sloppy_cfg.crc16_xmodem(body).to_bytes(2, 'little') + b'\x01\x01'
    r = sloppy_cfg.record('Cafe', '', 'http://a.test/x')
    out = sloppy_cfg.patch(app, r)
    assert len(out) == len(app) and out[100:100 + 512] == r and out[-2:] == b'\x01\x01'
    assert int.from_bytes(out[-4:-2], 'little') == sloppy_cfg.crc16_xmodem(out[:-8])
    for bad in (out, app[:-8], app + app):
        try:
            sloppy_cfg.patch(bad, r)
            sys.exit('sloppy_cfg: patched what it should refuse')
        except ValueError:
            pass
    for args in (('', 'short', 'http://a/'), ('x' * 33, '', 'http://a/'), ('a', '', 'https://a/'), ('a\n', '', 'http://a/')):
        try:
            sloppy_cfg.record(*args)
            sys.exit(f'sloppy_cfg: took {args}')
        except ValueError:
            pass

    # The built app, if there is one: its trailer's CRC is the one sloppy_cfg.py makes, and it has one empty record.
    built = ROOT / 'build/fm1/sloppy.app'
    if built.exists():
        a = built.read_bytes()
        assert int.from_bytes(a[-4:-2], 'little') == sloppy_cfg.crc16_xmodem(a[:-8]), 'trailer CRC differs'
        assert a.count(sloppy_cfg.EMPTY) == 1
        out = sloppy_cfg.patch(a, r)
        assert int.from_bytes(out[-4:-2], 'little') == sloppy_cfg.crc16_xmodem(out[:-8])
        print('sloppy_cfg: build/fm1/sloppy.app fills and keeps a good trailer')
    # The self-extracting files too: their record is kept uncompressed (the stub copies it in: sloppy_sfx_host checks).
    for name in ('sloppy-sfx.app', 'sloppy-dry-sfx.app'):
        sfx = ROOT / 'build/fm1' / name
        if sfx.exists():
            a = sfx.read_bytes()
            out = sloppy_cfg.patch(a, r)
            assert int.from_bytes(out[-4:-2], 'little') == sloppy_cfg.crc16_xmodem(out[:-8])
            kind = sloppy_cfg.build_kind(a)
            assert kind == ('DRY RUN' if 'dry' in name else 'INSTALL (WRITES FLASH after PLAY is held)'), kind
            print(f'sloppy_cfg: build/fm1/{name} fills, keeps a good trailer, and says {kind}')

# The catalog: made by sloppy_catalog.py from flash images of its own (no .fwsc needed here) with a test key, then read
# by the app's own parser, signature checker and hashes, from the files and over the simulated network.
try:
    import cryptography  # noqa: F401
except ImportError:
    cryptography = None
if cryptography is None:
    print('catalog: SKIPPED, no Python cryptography for signing')
else:
    with tempfile.TemporaryDirectory() as d:
        seed = bytes(range(32))
        pub = Path(d) / 'key.bin'
        pub.write_bytes(sloppy_catalog.public_key(seed))
        out = Path(d) / 'serve'
        out.mkdir()
        entries = []
        sums = {}
        for n, (fid, end, res) in enumerate([('alpha', 0x93000, None), ('beta.2', 0x3E0DC, (0xCB000, 0x3000))]):
            raw = bytes((i * 7 + n) & 0xFF for i in range(min(end, 0x93000)))
            if res:
                res = (res[0], bytes([n + 1]) * res[1])
            u = dict(raw=raw, key=0x980F, area=0x4000, size=end - 0x4000, end=end, res=res,
                     sha256=bytes([n]) * 32, identity='TEST')
            refused = sloppy_catalog.refused_chips(fid, f'1.{n}', [0xB36014] if n == 1 else [])
            body, image = sloppy_catalog.manifest_body(fid, f'Firmware {n}', 'A line about it', f'1.{n}', u, f'{fid}.img',
                                                       refused)
            man = sloppy_catalog.signed(body, seed)
            (out / f'{fid}.man').write_bytes(man)
            (out / f'{fid}.img').write_bytes(image)
            # A thumbnail: a gradient with a block in it, 120 x 120, through the generator's QOI encoder.
            w = 120
            rgb = bytes(v for y in range(w) for x in range(w) for v in
                        ((x * 2, y * 2, 128) if not (40 <= x < 80 and 40 <= y < 80) else (255, 255, 255 - n)))
            thumb = sloppy_catalog.qoi_encode(w, w, rgb)
            (out / f'{fid}.qoi').write_bytes(thumb)
            want = 0
            for i in range(w * w):
                r_, g_, b_ = rgb[3 * i:3 * i + 3]
                c = (r_ >> 3) << 11 | (g_ >> 2) << 5 | b_ >> 3
                want = (want + c * (i + 1)) & 0xFFFFFFFF
            sums[fid] = want
            entries.append(dict(id=fid, name=f'Firmware {n}', line='A line about it', version=f'1.{n}',
                                image_bytes=len(image), manifest=man, app=sloppy_catalog.extents_of(u)[0][1],
                                refused=refused, thumb=thumb, tags=sloppy_catalog.tag_bits(['drums', 'retro']),
                                author='Tester', rank=n + 1, added=1700000000 + n))
        (out / 'index.sig').write_bytes(sloppy_catalog.signed(sloppy_catalog.index_body(entries, 3, 0), seed))
        r = subprocess.run([host, '--catalog', str(out), str(pub)], capture_output=True, text=True, timeout=600)
        print(r.stdout, end='')
        if r.returncode:
            sys.exit(r.stderr or 'catalog FAILED')
        for fid, want in sums.items():
            assert f'{fid}: thumbnail 120x120' in r.stdout and f'pixel sum {want:08x}' in r.stdout, f'{fid}: thumbnail differs'
        print('catalog thumbnails: the generator\'s QOI decodes on the unit\'s code to the same pixels')
print('sloppy OK')
