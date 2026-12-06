#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Builds sloppy's device catalog (docs/CATALOG.md) from FM-1 update packages (.fwsc): for each firmware
the flash image an install writes (the app area from 0x4000 to the protected image's end, scrambled with the chip key
as stored, whole 4 KiB sectors; and the resource region, where the package's loader writes one), a signed manifest
with the SHA-256 of every sector, and a signed index of them all.

    sloppy_catalog.py --key SEED_FILE --out DIR [--registry fm1-registry.json] [--serial N] ID=PACKAGE.fwsc ...
    sloppy_catalog.py --new-key SEED_FILE          a new Ed25519 key: 32 random bytes, kept private
    sloppy_catalog.py --public SEED_FILE OUT.bin   its public key, for apps/sloppy/catalog_key.bin

Writes DIR/index.sig, DIR/<id>.man and DIR/<id>.img. The package parsing follows fm1-native's
crates/fm1-soc/src/fwsc.rs (MIT, Copyright (c) 2026 Joakim Eriksson): container, directory, raw_flash, unpack (chip
key, app area, PRCT end) and resources. Ed25519 signing needs Python's `cryptography`."""
import argparse
import hashlib
import json
import os
import struct
import sys
import time

SECTOR = 0x1000
FLASH_LO, FLASH_HI = 0x4000, 0xFF000
DEVICE_FM1 = 1
RES_TYPE, RES_LO, RES_HI, RES_MELODEE = 101, 0x97000, 0xE0000, 0xCB000
MAGIC_MELODEE, MAGIC_BASE = 0x3153524D, 0x31534552
JEDEC_UC25HQ80 = 0xB36014
FLAG_NOT_UC25HQ80 = 1
# Index entry flags bit 2: no picker slot is free next to it (picker_slot None), so the list says it removes SloppyLoops.
FLAG_NO_PICKER_ROOM = 4
# Index entry flags bit 3: the store stays beside it (store policy 05-12: footprint measured and user-data ranges known
# clear of the picker slots and keep sectors; build_full.py sets it from the reviewed table). Unreviewed firmwares get
# `footprint unknown` (all of VM) instead, so the picker says installing them removes the store.
FLAG_STORE_VERIFIED = 8
# Firmwares known not to save, nor to start an update, on the newer flash chip (UC25HQ80, 0xB36014): built before
# felucca-bsp knew it (Felucca's 1.8.2 notes). (family, last bad version)
# by id prefix; versions compared as numbers. Felucca up to 1.8.2 counts, to be safe (its notes say 1.8.1 and earlier).
CHIP_RULES = [('felucca', (1, 8, 2), JEDEC_UC25HQ80), ('choralroot', (0, 29, 0), JEDEC_UC25HQ80)]


# The index's tags, bit 0 first (apps/sloppy/catalog.rs TAGS, the same order), and the registry's words for each.
TAGS = ['Synth', 'Drums', 'Groovebox', 'Generative', 'Chords', 'Chiptune', 'Sequencer', 'Ambient', 'Experimental',
        'Retro', 'Sampler', 'Game']
TAG_WORDS = {
    'Synth': {'synth', 'fm', 'wavetable', 'dx7', 'analog'}, 'Drums': {'drums', 'drum-machine', '808', 'percussive'},
    'Groovebox': {'groovebox'}, 'Generative': {'generative', 'euclidean'}, 'Chords': {'chords'},
    'Chiptune': {'chiptune', 'sid'}, 'Sequencer': {'sequencer', 'tracker', 'arpeggiator'}, 'Ambient': {'ambient', 'drone'},
    'Experimental': {'experimental', 'glitch'}, 'Retro': {'retro', 'lo-fi'}, 'Sampler': {'sampler', 'looper'},
    'Game': {'platform', 'game'},
}
MEDIA_THUMB, MEDIA_PREVIEW = 1, 2
# A thumbnail is kept on the unit in a slot of this many bytes (apps/sloppy/main.rs THUMB_MOST: five, for the
# focused tile and two each side); bigger ones aren't listed as thumbnails.
THUMB_MOST = (8192 + 3 * 4096) // 5
# A preview clip is fetched whole into this much (apps/sloppy/preview.rs CLIP_MOST): 5 s at up to 32 kbps.
PREVIEW_MOST = 24 * 1024


def tag_bits(words):
    words = {w.lower() for w in words if w}
    return sum(1 << i for i, t in enumerate(TAGS) if words & TAG_WORDS[t])


def qoi_encode(w, h, rgb):
    """QOI (qoiformat.org 1.0) of w x h RGB pixels (bytes, row by row), 3 channels."""
    out = bytearray(b'qoif' + struct.pack('>II', w, h) + bytes([3, 0]))
    index = [(0, 0, 0, 0)] * 64
    prev = (0, 0, 0, 255)
    run = 0
    n = w * h
    for i in range(n):
        px = (rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2], 255)
        if px == prev:
            run += 1
            if run == 62 or i == n - 1:
                out.append(0xC0 | (run - 1))
                run = 0
            continue
        if run:
            out.append(0xC0 | (run - 1))
            run = 0
        h_ = (px[0] * 3 + px[1] * 5 + px[2] * 7 + px[3] * 11) % 64
        if index[h_] == px:
            out.append(h_)
        else:
            index[h_] = px
            dr, dg, db = ((px[k] - prev[k] + 128) % 256 - 128 for k in range(3))
            if -2 <= dr <= 1 and -2 <= dg <= 1 and -2 <= db <= 1:
                out.append(0x40 | (dr + 2) << 4 | (dg + 2) << 2 | (db + 2))
            elif -32 <= dg <= 31 and -8 <= dr - dg <= 7 and -8 <= db - dg <= 7:
                out += bytes([0x80 | (dg + 32), (dr - dg + 8) << 4 | (db - dg + 8)])
            else:
                out += bytes([0xFE, px[0], px[1], px[2]])
        prev = px
    return bytes(out + b'\0' * 7 + b'\1')


def placeholder_thumb(fid, name, tags):
    """A 120 x 120 stand-in until the emulator's screenshot exists: the name on a colour of its first tag."""
    from PIL import Image, ImageDraw, ImageFont
    colours = [(56, 136, 228), (214, 72, 64), (236, 132, 40), (52, 176, 104), (120, 96, 210), (40, 52, 66)]
    first = next((i for i in range(len(TAGS)) if tags >> i & 1), 0)
    c = colours[first % len(colours)]
    im = Image.new('RGB', (120, 120), c)
    d = ImageDraw.Draw(im)
    d.rectangle([8, 8, 111, 111], outline=(255, 255, 255), width=2)
    d.text((60, 52), name[:1].upper(), fill=(255, 255, 255), anchor='mm', font=ImageFont.load_default(size=56))
    d.text((60, 96), name[:14], fill=(255, 255, 255), anchor='mm', font=ImageFont.load_default(size=13))
    return qoi_encode(120, 120, im.tobytes())


def thumb_from_png(path):
    """A screenshot (fm1-emu --snap, the site's fm1-screens: 240 x 240) as a thumbnail that fits the unit's slot:
    halved by taking every other pixel (sharp, no new colours) and cut to 16 colours, then 8, then 4 if still too big.
    Smooth scaling made real screenshots 14 KB (median) in QOI; this, 3 KB (max 6.8 KB over 40 of them)."""
    from PIL import Image
    im = Image.open(path).convert('RGB').resize((120, 120), Image.NEAREST)
    for colours in (16, 8, 4):
        q = qoi_encode(120, 120, im.quantize(colours).convert('RGB').tobytes())
        if len(q) <= THUMB_MOST:
            return q
    return q


def version_tuple(v):
    import re
    m = re.match(r'v?(\d+(?:\.\d+)*)', v or '')
    return tuple(int(x) for x in m.group(1).split('.')) if m else None


def refused_chips(fid, version, extra=()):
    """The JEDEC IDs a firmware is known not to work on: CHIP_RULES by id prefix and version, and extra."""
    out = list(extra)
    v = version_tuple(version)
    for family, last_bad, jedec in CHIP_RULES:
        if fid == family or fid.startswith(family + '-'):
            if v is None or v <= last_bad:
                out.append(jedec)
    return sorted(set(out))


def u16(b, o):
    return struct.unpack_from('<H', b, o)[0]


def u32(b, o):
    return struct.unpack_from('<I', b, o)[0]


def unmask(buf, key=0xFFFF):
    out = bytearray(buf)
    for i in range(len(out)):
        out[i] ^= key & 0xFF
        key = ((key << 1) ^ (0x1021 if key & 0x8000 else 0)) & 0xFFFF
    return bytes(out)


def crc16(buf):
    c = 0
    for x in buf:
        c ^= x << 8
        for _ in range(8):
            c = ((c << 1) ^ 0x1021) & 0xFFFF if c & 0x8000 else (c << 1) & 0xFFFF
    return c


def crc32(buf):
    import zlib
    return zlib.crc32(buf) & 0xFFFFFFFF


# ---- the package (fwsc.rs) ----

def container(f):
    def marker(i):
        return f[i * 0x30 + 0x2F] if i * 0x30 + 0x2F < len(f) else None
    n = 0
    while marker(n) is not None:
        if n >= 20 and marker(n) != 0x7D:
            break
        n += 1
    end = n
    while end > 0 and marker(end - 1) == 0x7D:
        end -= 1
    return n, ''.join(chr((marker(i) - i - 1) & 0xFF) for i in range(end))


def directory(f, blocks):
    if len(f) < blocks * 0x30 or blocks < 20:
        raise ValueError('too short for an FM-1 update package')
    hdr = bytearray()
    for i in range(blocks):
        hdr += f[i * 0x30:i * 0x30 + 0x2F]
    hdr[:0x40] = unmask(hdr[:0x40])
    if crc16(hdr[2:0x40]) != u16(hdr, 0):
        raise ValueError('not an FM-1 update package')
    entries = []
    for k in range(u16(hdr, 8)):
        at = 0x40 + k * 0x50
        if at + 0x50 > len(hdr):
            break
        entries.append(unmask(hdr[at:at + 0x50]))
    return bytes(hdr) + f[blocks * 0x30:], entries


def entry_data(stream, e):
    off, n = u32(e, 8), u32(e, 12)
    if off + n > len(stream):
        raise ValueError('truncated package')
    return stream[off:off + n]


def head(b, o):
    return dict(name=b[o + 16:o + 32].split(b'\0')[0].decode('latin1'), offset=u32(b, o + 4), size=u32(b, o + 8),
                flags=b[o + 12], last=u16(b, o + 14) != 0)


def chip_key(blob):
    s = sum(blob[:16]) & 0xFF
    s = 0xAA if s >= 0xE0 else (0x55 if s <= 0x10 else s)
    return sum(1 << i for i in range(16) if (blob[16 + i] ^ blob[15 - i]) < s)


def unscramble(buf, frm, n, base, key):
    i = 0
    while i < n:
        m = min(32, n - i)
        buf[frm + i:frm + i + m] = unmask(buf[frm + i:frm + i + m], key ^ (((frm + i - base) >> 2) & 0xFFFF))
        i += 32


def resources(stream, entries):
    """(flash address, bytes) of the resource region the package's loader writes, or None (fwsc.rs resources_n)."""
    es = [e for e in entries if u16(e, 0) == RES_TYPE]
    if not es:
        return None
    e = es[-1]
    data = entry_data(stream, e)
    if len(data) < 32 or len(data) % SECTOR or u32(data, 28) != crc32(data[:28]):
        return None
    magic = u32(data, 0)
    if magic == MAGIC_MELODEE:
        base = RES_MELODEE
    elif magic == MAGIC_BASE:
        base = u32(e, 0x14)
    else:
        return None
    if base % SECTOR or base < RES_LO or base >= RES_HI or len(data) > RES_HI - base:
        return None
    n = u32(data, 4)
    if n > len(data) - 32:
        return None
    region = bytearray(data)
    if crc32(data[32:32 + n]) != u32(data, 8):
        region[:32] = b'\xff' * 32
    return base, bytes(region)


def unpack(f, blocks):
    stream, entries = directory(f, blocks)
    flash_entries = [e for e in entries if u16(e, 0) == 0]
    if not flash_entries:
        raise ValueError('no flash image in the package')
    raw = entry_data(stream, flash_entries[0])
    flash = bytearray(raw)
    key = key_unchecked = area = None
    o = 32
    while o + 32 <= len(flash):
        flash[o:o + 32] = unmask(flash[o:o + 32])
        h = head(flash, o)
        if h['name'] == 'isd_config.ini' and h['offset'] + 34 <= len(flash):
            blob = flash[h['offset']:h['offset'] + 32]
            if crc16(blob) == u16(flash, h['offset'] + 32):
                key = chip_key(blob)
            else:
                key_unchecked = chip_key(blob)
        if h['name'] == 'app_dir_head' and h['flags'] == 0x81 and area is None:
            area = h['offset']
        if h['last']:
            break
        o += 32
    key = key if key is not None else key_unchecked
    if key is None or area is None:
        raise ValueError('no chip key or app area in the flash image')
    first = ((area + 32 + 31) & ~31) - area
    unscramble(flash, area, first, area, key)
    size = head(flash, area)['size']
    if area + size > len(flash):
        raise ValueError('app area runs past the flash image')
    if size > first:
        unscramble(flash, area + first, size - first, area, key)
    dirs, o = [], area + 32
    while o + 32 <= area + size:
        h = head(flash, o)
        dirs.append(h)
        if h['last']:
            break
        o += 32
    if not any(h['name'] == 'app.bin' for h in dirs):
        raise ValueError('no app.bin in the app area')
    prct = [h['size'] for h in dirs if h['name'] == 'PRCT' and h['offset'] == 0]
    end = prct[0] if prct and area + size < prct[0] <= len(flash) else area + size
    return dict(raw=raw, key=key, area=area, size=size, end=end, res=resources(stream, entries))


def read_package(path):
    f = open(path, 'rb').read()
    blocks, ident = container(f)
    try:
        u = unpack(f, blocks)
    except ValueError:
        if blocks == 20:
            raise
        u = unpack(f, 20)
    u['identity'] = ident
    u['sha256'] = hashlib.sha256(f).digest()
    return u


# ---- the image an install writes ----

def extents_of(u):
    """[(flash address, bytes, flags)]: the app area (0x4000 to the protected image's end, as stored, scrambled),
    whole sectors, and the resource region if the package has one."""
    if u['area'] != FLASH_LO:
        raise ValueError(f"app area at {u['area']:#x}, not 0x4000")
    end = (u['end'] + SECTOR - 1) & ~(SECTOR - 1)
    app = u['raw'][FLASH_LO:end]
    app += b'\xff' * (end - FLASH_LO - len(app))
    out = [(FLASH_LO, app, 0)]
    if u['res']:
        base, data = u['res']
        if base < end:
            raise ValueError('resource region over the app')
        out.append((base, data, 1))
    return out


def ascii(s):
    """The unit's fonts are ASCII: accents dropped (Hügelton -> Hugelton), anything else '?'."""
    import unicodedata
    return unicodedata.normalize('NFKD', s).encode('ascii', 'ignore').decode() if isinstance(s, str) else s


def pad(b, n):
    b = ascii(b).encode() if isinstance(b, str) else b
    if len(b) > n:
        b = b[:n]
        while b and (b[-1] & 0xC0) == 0x80:  # don't cut a UTF-8 character in two
            b = b[:-1]
        if b and b[-1] >= 0xC0:
            b = b[:-1]
    return b.ljust(n, b'\0')


CLEAN_OVER_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'sloppy_clean_over.txt')


def clean_over_list(path=CLEAN_OVER_FILE):
    """{new id: [old id or '*', ...]} from the hand-maintained list (tools/sloppy_clean_over.txt)."""
    out = {}
    if not os.path.exists(path):
        return out
    for n, raw in enumerate(open(path), 1):
        line = raw.split('#', 1)[0].split()
        if not line:
            continue
        if len(line) != 3 or line[1] != 'over':
            raise SystemExit(f'{path}:{n}: want "<new id> over <old id or *>"')
        out.setdefault(line[0], []).append(line[2])
    return out


def clean_tag(old):
    """The 4 bytes a manifest names a firmware by in its clean-over list: SHA-256 of its id; 0 for "*"."""
    return b'\0' * 4 if old == '*' else hashlib.sha256(old.encode()).digest()[:4]


def manifest_body(fid, name, line, version, u, url, refused=(), footprint=None, clean_over=None):
    exts = extents_of(u)
    image = b''.join(d for _, d, _ in exts)
    sectors = len(image) // SECTOR
    body = bytearray(b'SLPYFWM1')
    body += struct.pack('<HHHH', DEVICE_FM1, u['key'], len(exts), 12)
    body += pad(fid, 32) + pad(name, 32) + pad(line, 64) + pad(version, 16)
    body += hashlib.sha256(image).digest()
    body += struct.pack('<II', len(image), sectors)
    body += u['sha256']
    url = url.encode()
    body += struct.pack('<HH', len(url), len(refused))
    assert len(body) == 236 and len(refused) <= 4
    first = 0
    for flash, data, flags in exts:
        body += struct.pack('<IIII', flash, len(data), first, flags)
        first += len(data) // SECTOR
    for j in refused:
        body += struct.pack('<I', j)
    # Where it writes at runtime (None: not surveyed, and the unit assumes all of VM).
    fp = footprint or []
    assert len(fp) <= 16
    # Installed over these (catalog ids; "*" any other), it needs a clean start (footprint flags bit 1, then the list).
    over = clean_over_list().get(fid, []) if clean_over is None else clean_over
    assert len(over) <= 8
    body += struct.pack('<HH', len(fp), (1 if footprint is not None else 0) | (2 if over else 0))
    for a, n in fp:
        body += struct.pack('<II', a, n)
    if over:
        body += struct.pack('<HH', len(over), 0)
        for o in over:
            body += clean_tag(o)
    body += url
    body += b'\0' * (-len(body) % 4)
    for i in range(sectors):
        body += hashlib.sha256(image[i * SECTOR:(i + 1) * SECTOR]).digest()
    return bytes(body), image


def catalog_head_body(pages, serial, created):
    """Rev 6: the catalog's head (catalog.sig): one signature for all its pages, each named by its SHA-256 (the whole
    index-pN.sig file as served). SLPYCAT1, u16 device 1, u16 pages, u32 serial, u32 created, 4 zeros, then 32 bytes a
    page."""
    assert 1 <= len(pages) <= 16
    body = b'SLPYCAT1' + struct.pack('<HHII', DEVICE_FM1, len(pages), serial, created) + bytes(4)
    return body + b''.join(hashlib.sha256(p).digest() for p in pages)


def head_for(directory, seed):
    """catalog.sig for the pages already in a directory (index-p0.sig, index-p1.sig, ...): their serial and created."""
    pages = []
    while os.path.exists(os.path.join(directory, f'index-p{len(pages)}.sig')):
        pages.append(open(os.path.join(directory, f'index-p{len(pages)}.sig'), 'rb').read())
    if not pages:
        raise SystemExit(f'{directory}: no index-p0.sig')
    serial, created = struct.unpack_from('<IQ', pages[0], 80 + 12)
    created &= 0xFFFFFFFF
    head = signed(catalog_head_body(pages, serial, created), seed)
    open(os.path.join(directory, 'catalog.sig'), 'wb').write(head)
    return len(pages), len(head), serial


def crc16_xmodem(data, crc=0):
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


def picker_files(sfx, version, seed, out):
    """The picker's own slot image for self-install/update (apps/sloppy/selfinstall.rs): picker-fm1.bin = a 16-byte
    head (relocate.rs head: "SLP2", u32 size, u16 generation 0, confirmed, tries FF, u16 version, CRC16/XMODEM of bytes
    0..10 and 12..14; the unit writes its own in its place) and the sfx app as built (its settings record empty);
    picker-fm1.sig = signed SLPYPKR1, u16 1, u16 0, u32 version, u32 image bytes, u32 the empty record's offset in the
    image, SHA-256 of the image."""
    if sfx[-8:-4] != b'APP1':
        raise SystemExit('the picker file has no APP1 trailer')
    at = sfx.find(b'SLPYSLOT')
    if at < 0 or sfx.find(b'SLPYSLOT', at + 1) >= 0 or any(sfx[at + 8:at + 512]):
        raise SystemExit('the picker file has not one empty settings record')
    h = b'SLP2' + struct.pack('<IHBBH', len(sfx), 0, 0, 0xFF, version & 0xFFFF)
    head = h + struct.pack('<H', crc16_xmodem(h[12:14], crc16_xmodem(h[:10])))
    image = head + sfx
    n = len(image)
    if (n - 4) // SECTOR != (n - 3) // SECTOR:
        raise SystemExit('the trailer CRC straddles two sectors: build the picker again (any change moves it)')
    body = b'SLPYPKR1' + struct.pack('<HHIII', DEVICE_FM1, 0, version, n, 16 + at) + hashlib.sha256(image).digest()
    open(os.path.join(out, 'picker-fm1.bin'), 'wb').write(image)
    open(os.path.join(out, 'picker-fm1.sig'), 'wb').write(signed(body, seed))
    return n, 16 + at


def rollout_file(version, permille, seed, out, stopped=False, stable=False, min_from=0):
    """Boot v2's staged rollout (apps/sloppy/rollout.rs): picker-fm1.roll = signed SLPYROL1, u32 the version it's about
    (picker-fm1.sig's), u16 the share of units that take it by themselves in thousandths, u16 flags (bit 0 stopped,
    bit 1 stable: units with no second slot take it too), u32 the oldest version that takes it by itself, u32 0. No
    file: nobody updates by themselves. To stop a bad release: sign it again with --rollout 0 or stopped."""
    if not 0 <= permille <= 1000:
        raise SystemExit('the rollout share is in thousandths: 0 to 1000')
    body = b'SLPYROL1' + struct.pack('<IHHII', version, permille, int(stopped) | int(stable) << 1, min_from, 0)
    open(os.path.join(out, 'picker-fm1.roll'), 'wb').write(signed(body, seed))
    return body


def signed(body, seed):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives import serialization
    k = Ed25519PrivateKey.from_private_bytes(seed)
    pub = k.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    return b'SLPYSIG1' + struct.pack('<I', len(body)) + hashlib.sha256(pub).digest()[:4] + k.sign(body) + body


def public_key(seed):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives import serialization
    return Ed25519PrivateKey.from_private_bytes(seed).public_key().public_bytes(
        serialization.Encoding.Raw, serialization.PublicFormat.Raw)


def index_body(entries, serial, created):
    body = bytearray(b'SLPYIDX1')
    body += struct.pack('<HHIQ', DEVICE_FM1, len(entries), serial, created) + bytes(8)
    for e in entries:
        body += pad(e['id'], 32) + pad(e['name'], 32) + pad(e['line'], 64) + pad(e['version'], 16)
        body += struct.pack('<II', e['image_bytes'], len(e['manifest'])) + hashlib.sha256(e['manifest']).digest()
        body += struct.pack('<I', len(e['app'])) + hashlib.sha256(e['app']).digest()
        body += struct.pack('<I', (FLAG_NOT_UC25HQ80 if JEDEC_UC25HQ80 in e.get('refused', ()) else 0)
                            | (FLAG_NO_PICKER_ROOM if e.get('no_picker_room') else 0)
                            | (FLAG_STORE_VERIFIED if e.get('store_verified') else 0))
        thumb, preview = e.get('thumb') or b'', e.get('preview') or b''
        media = (MEDIA_THUMB if thumb else 0) | (MEDIA_PREVIEW if preview else 0)
        body += pad(e.get('author', ''), 32) + struct.pack('<IHHII', e.get('tags', 0), e.get('rank', 0), media,
                                                           e.get('added', 0), len(thumb))
        body += hashlib.sha256(thumb).digest() if thumb else bytes(32)
        body += struct.pack('<I', len(preview)) + bytes(12)
    return bytes(body)


def footprint_of(runs, sha_hex):
    """The sectors a package's firmware wrote in the emulator's survey (<sha256>.json: boot and
    exercise, written ranges and erases), above its app area, merged into runs of whole sectors; None if not surveyed."""
    if not runs:
        return None
    path = os.path.join(runs, sha_hex + '.json')
    if not os.path.exists(path):
        return None
    d = json.load(open(path))
    sectors = set()
    for phase in ('boot', 'exercise'):
        p = d.get(phase) or {}
        if p.get('rc', 0) != 0 and not p.get('ranges'):
            return None
        for a, b in list(p.get('ranges') or []) + [(e, e + SECTOR) if isinstance(e, int) else tuple(e) for e in p.get('erased') or []]:
            for s in range(a // SECTOR, (b + SECTOR - 1) // SECTOR):
                if s * SECTOR >= 0x93000:
                    sectors.add(s)
    # Off-limits for any picker slot whatever the survey saw (fm1-bootloader): what Felucca-family firmware erases
    # at every start (0xE0000..0xE8FFF, update staging).
    for s in range(0xE0000 // SECTOR, 0xE9000 // SECTOR):
        sectors.add(s)
    out = []
    for s in sorted(sectors):
        if out and out[-1][0] + out[-1][1] == s * SECTOR:
            out[-1] = (out[-1][0], out[-1][1] + SECTOR)
        else:
            out.append((s * SECTOR, SECTOR))
    if len(out) > 16:
        # Too many runs for the manifest: the span of them all, which is safe (more than it writes).
        out = [(out[0][0], out[-1][0] + out[-1][1] - out[0][0])]
    return out


# The picker's slots on the unit (apps/sloppy/relocate.rs SLOTS, SLOT_SIZE: two of 112 KiB with the head, fm1-bootloader
# d9e9de3) and what no slot may overlap whatever a footprint says (OFF_LIMITS).
PICKER_SLOTS = (0x9F000, 0xBD000)
PICKER_SLOT_SIZE = 0x1C000
PICKER_OFF_LIMITS = (0xE0000, 0x9000)
assert all(a + PICKER_SLOT_SIZE <= b for a, b in zip(PICKER_SLOTS, PICKER_SLOTS[1:])) and PICKER_SLOTS[-1] + PICKER_SLOT_SIZE <= 0xE0000


def picker_slot(extents, footprint):
    """The first picker slot a firmware leaves free (as relocate.rs `plan` picks one), or None: it then needs the
    picker's space, and the unit asks before erasing it. footprint None: unknown, all of VM (0x93000..0xE9000)."""
    runs = [(a, n) for a, n in extents] + (list(footprint) if footprint is not None else [(0x93000, 0xE9000 - 0x93000)])
    runs.append(PICKER_OFF_LIMITS)
    for s in PICKER_SLOTS:
        if not any(a < s + PICKER_SLOT_SIZE and s < a + n for a, n in runs):
            return s
    return None


def registry_meta(path):
    """sha256 of a package -> (name, line, version), from a registry JSON (optional; docs/CATALOG.md "Registry")."""
    if not path:
        return {}
    d = json.load(open(path))
    out = {}
    for fw in d.get('firmwares', []):
        sha = (fw.get('package') or {}).get('sha256') or fw.get('sha256')
        if sha:
            published = ((fw.get('release') or {}).get('published') or '')[:10]
            added = int(time.mktime(time.strptime(published, '%Y-%m-%d'))) if published else 0
            out[sha] = dict(name=fw.get('name') or fw['id'], line=fw.get('description') or '', version=fw.get('version') or '',
                            author=(fw.get('author') or {}).get('name') or '', stars=fw.get('stars') or 0, added=added,
                            tags=tag_bits([fw.get('category')] + list(fw.get('tags') or [])))
    return out


def build(items, seed, out, serial, created, meta, extra_refused=None, media=None, extra_tags=None, footprints=None):
    extra_refused = extra_refused or {}
    extra_tags = extra_tags or {}
    os.makedirs(out, exist_ok=True)
    entries = []
    for fid, path, name, line, version in items:
        u = read_package(path)
        m = meta.get(u['sha256'].hex()) or {}
        name = name or m.get('name') or fid
        line = line or m.get('line', '')
        version = version or m.get('version', '')
        tags = m.get('tags', 0) or tag_bits(extra_tags.get(fid, ()))
        refused = refused_chips(fid, version, extra_refused.get(fid, ()))
        fp = footprint_of(footprints, u['sha256'].hex())
        body, image = manifest_body(fid, name, line, version, u, f'{fid}.img', refused, fp)
        man = signed(body, seed)
        open(os.path.join(out, f'{fid}.man'), 'wb').write(man)
        open(os.path.join(out, f'{fid}.img'), 'wb').write(image)
        entries.append(dict(id=fid, name=name, line=line, version=version, image_bytes=len(image), manifest=man,
                            app=extents_of(u)[0][1], refused=refused, tags=tags, author=m.get('author', ''),
                            stars=m.get('stars', 0), added=m.get('added', 0),
                            key=u['key'], end=u['end'], res=u['res'], identity=u['identity']))
        print(f"{fid}: {u['identity']} key {u['key']:#06x} app 0x4000-{u['end']:#x}"
              f"{' res %#x+%#x' % (u['res'][0], len(u['res'][1])) if u['res'] else ''}: image {len(image)} B, "
              f"manifest {len(man)} B{' refuses ' + ' '.join(hex(j) for j in refused) if refused else ''}, footprint "
              f"{' '.join('%#x+%#x' % f for f in fp) if fp else ('none' if fp is not None else 'unknown (all of VM)')}, "
              f"picker slot {('%#x' % slot) if (slot := picker_slot([(a, len(d)) for a, d, _ in extents_of(u)], fp)) else 'none free'}",
              file=sys.stderr)
    # Thumbnails and previews: DIR/<id>.qoi and <id>.mp3 from --media where they exist (the emulator's screenshots and
    # renders), else a drawn stand-in thumbnail and no preview. Popularity: by the registry's stars, 1 the most.
    for r, e in enumerate(sorted(entries, key=lambda e: -e['stars']), 1):
        e['rank'] = r if e['stars'] else 0
    for e in entries:
        fid = e['id']
        thumb = None
        if media and os.path.exists(os.path.join(media, fid + '.qoi')):
            thumb = open(os.path.join(media, fid + '.qoi'), 'rb').read()
        elif media and os.path.exists(os.path.join(media, fid + '.png')):
            thumb = thumb_from_png(os.path.join(media, fid + '.png'))
        if thumb is None:
            thumb = placeholder_thumb(fid, e['name'], e['tags'])
        if len(thumb) > THUMB_MOST:
            print(f'{fid}: thumbnail {len(thumb)} B is over {THUMB_MOST} B: not listed', file=sys.stderr)
            thumb = b''
        e['thumb'] = thumb
        if thumb:
            open(os.path.join(out, fid + '.qoi'), 'wb').write(thumb)
        mp3 = os.path.join(media, fid + '.mp3') if media else ''
        e['preview'] = open(mp3, 'rb').read() if mp3 and os.path.exists(mp3) else b''
        if len(e['preview']) > PREVIEW_MOST:
            print(f"{fid}: preview {len(e['preview'])} B is over {PREVIEW_MOST} B (5 s at 32 kbps): not listed", file=sys.stderr)
            e['preview'] = b''
        if e['preview']:
            open(os.path.join(out, fid + '.mp3'), 'wb').write(e['preview'])
        print(f"{fid}: rank {e['rank']}, tags {[t for i, t in enumerate(TAGS) if e['tags'] >> i & 1]}, thumb {len(thumb)} B"
              f"{', preview %d B' % len(e['preview']) if e['preview'] else ''}", file=sys.stderr)
    idx = signed(index_body(entries, serial, created), seed)
    open(os.path.join(out, 'index.sig'), 'wb').write(idx)
    print(f'index.sig: {len(entries)} firmwares, {len(idx)} B, serial {serial}', file=sys.stderr)
    return entries


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('--new-key')
    a.add_argument('--head', metavar='DIR', help='sign catalog.sig (rev 6) for the index pages already in DIR, with --key')
    a.add_argument('--picker', nargs=3, metavar=('SFX', 'VERSION', 'DIR'),
                   help="the picker's own slot image for self-install/update: picker-fm1.bin and .sig into DIR, with --key")
    a.add_argument('--rollout', metavar='PERMILLE[,stopped][,stable][,min=N]',
                   help="with --picker (or alone with --picker's VERSION and DIR as --rollout-for): picker-fm1.roll, the "
                        "share of units (thousandths) that take this picker by themselves; 'stopped' stops it")
    a.add_argument('--rollout-for', nargs=2, metavar=('VERSION', 'DIR'), help='--rollout without --picker: for this version')
    a.add_argument('--public', nargs=2, metavar=('SEED', 'OUT'))
    a.add_argument('--key')
    a.add_argument('--out')
    a.add_argument('--registry')
    a.add_argument('--serial', type=int, default=1)
    a.add_argument('--refuse-chip', action='append', default=[], metavar='ID=JEDEC',
                   help='a flash chip this firmware is known not to work on (besides CHIP_RULES)')
    a.add_argument('--footprint', help="the emulator's flash-write survey: a folder of <package sha256>.json")
    a.add_argument('--media', help='a folder of <id>.qoi thumbnails (120 x 120) or <id>.png screenshots (made into one), and <id>.mp3 previews (5 s)')
    a.add_argument('--tags', action='append', default=[], metavar='ID=word,word', help='tags for one not in the registry')
    a.add_argument('--created', type=int, default=None, help='unix time (default: now); fixed makes the output repeatable')
    a.add_argument('packages', nargs='*', help='ID=PATH.fwsc[:name:line:version]')
    o = a.parse_args()
    if o.picker or o.rollout_for:
        if not o.key:
            a.error('--picker and --rollout-for need --key')
        if o.picker:
            sfx, version, d = o.picker
            n, at = picker_files(open(sfx, 'rb').read(), int(version), open(o.key, 'rb').read(), d)
            print(f'{d}/picker-fm1.bin: {n} B, version {version}, record at {at}', file=sys.stderr)
        else:
            version, d = o.rollout_for
        if o.rollout is not None:
            parts = o.rollout.split(',')
            mins = [int(p[4:]) for p in parts if p.startswith('min=')]
            rollout_file(int(version), int(parts[0]), open(o.key, 'rb').read(), d, 'stopped' in parts, 'stable' in parts,
                         mins[0] if mins else 0)
            print(f'{d}/picker-fm1.roll: version {version}, {o.rollout}', file=sys.stderr)
        return
    if o.head:
        if not o.key:
            a.error('--head needs --key')
        n, size, serial = head_for(o.head, open(o.key, 'rb').read())
        print(f'{o.head}/catalog.sig: {n} pages, serial {serial}, {size} B', file=sys.stderr)
        return
    if o.new_key:
        fd = os.open(o.new_key, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        os.write(fd, os.urandom(32))
        os.close(fd)
        return
    if o.public:
        open(o.public[1], 'wb').write(public_key(open(o.public[0], 'rb').read()))
        return
    if not (o.key and o.out and o.packages):
        a.error('--key, --out and packages are needed')
    seed = open(o.key, 'rb').read()
    if len(seed) != 32:
        a.error('the key file is 32 bytes')
    items = []
    for p in o.packages:
        fid, rest = p.split('=', 1)
        path, *m = rest.split(':')
        m += [''] * (3 - len(m))
        items.append((fid, path, *m[:3]))
    extra = {}
    for r in o.refuse_chip:
        fid, j = r.split('=', 1)
        extra.setdefault(fid, []).append(int(j, 0))
    tags = {r.split('=', 1)[0]: r.split('=', 1)[1].split(',') for r in o.tags}
    build(items, seed, o.out, o.serial, o.created if o.created is not None else int(time.time()),
          registry_meta(o.registry), extra, o.media, tags, o.footprint)


if __name__ == '__main__':
    main()
