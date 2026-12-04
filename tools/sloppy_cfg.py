#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Writes sloppy's settings into a copy of its built app: which WiFi network to join, its password, and the catalog's
URL (apps/sloppy/config.rs). The build stays without them; the copy is for the one unit, made where it's run from, and
shouldn't be committed or shared.

    tools/sloppy_cfg.py build/fm1/sloppy.app /tmp/sloppy-mine.app --ssid Home --url http://192.168.1.5:8080/catalog.bin
    (the password from $SLOPPY_PASSWORD, or asked for; --open for a network without one)

    tools/sloppy_cfg.py --record out.bin --ssid ...   the 512-byte record alone, for a loader to put at 0x01C1FE00
    --auto ID|all (dry-run builds only): check that firmware, or all, without anyone at the keys

The app's file holds an empty record, `SLPYSLOT` then zeros; this fills it and makes the trailer's CRC16 again
(m-bootloader's SPEC §11.8)."""
import argparse
import getpass
import os
import sys
import zlib

SIZE = 512
HEAD = 16
EMPTY = b'SLPYSLOT'
MAGIC = b'SLPYCFG1'


def crc16_xmodem(data):
    crc = 0
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) if crc & 0x8000 else crc << 1
            crc &= 0xFFFF
    return crc


def record(ssid, password, url, auto='', clock='', keys='', install=False):
    for v in (ssid, password, url, auto, clock, keys):
        if '\n' in v or '\r' in v:
            raise ValueError('no line breaks in a setting')
    if not 1 <= len(ssid.encode()) <= 32:
        raise ValueError('the network name is 1 to 32 bytes')
    if password and not 8 <= len(password) <= 63:
        raise ValueError('a WPA2 password is 8 to 63 characters (none for an open network)')
    if not url.startswith('http://'):
        raise ValueError('the URL is http://host[:port]/path')
    text = f'ssid={ssid}\npassword={password}\nurl={url}\n'
    if auto:
        text += f'auto={auto}\n'
    if clock:
        text += f'clock={clock}\n'
    if keys:
        text += f'keys={keys}\n'
    if install:
        text += 'install=1\n'
    text = text.encode()
    if len(text) > SIZE - HEAD:
        raise ValueError('the settings are too long')
    head = MAGIC + len(text).to_bytes(2, 'little') + b'\0\0' + zlib.crc32(text).to_bytes(4, 'little')
    return (head + text).ljust(SIZE, b'\0')


def patch(app, rec):
    """The app's bytes with rec in place of its empty record, and its trailer made again."""
    if len(app) < 16 or app[-8:-4] != b'APP1':
        raise ValueError('not an app: no APP1 trailer')
    body = bytearray(app[:-8])
    at = body.find(EMPTY)
    if at < 0 or body.find(EMPTY, at + 1) >= 0:
        raise ValueError('no single empty record in it: an app that already has settings, or not sloppy')
    if any(body[at + 8:at + SIZE]):
        raise ValueError('the empty record is not all zeros')
    body[at:at + SIZE] = rec
    trailer = bytearray(app[-8:])
    trailer[4:6] = crc16_xmodem(body).to_bytes(2, 'little')
    return bytes(body + trailer)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('app', nargs='?')
    a.add_argument('out', nargs='?')
    a.add_argument('--record', help='write the record alone to this file')
    a.add_argument('--ssid', required=True)
    a.add_argument('--url', required=True)
    a.add_argument('--open', action='store_true', help='an open network: no password')
    a.add_argument('--clock', default='', choices=['', 'keep', 'fast'],
                   help='keep: leave the CPU clock as started; fast: from run-ram too, raise it to 320 MHz (the ROM\'s '
                        'clocks are put back at the end); default: 320 MHz from the bootloader, as started from run-ram')
    a.add_argument('--auto', default='', help='dry-run builds only: check this firmware id (or all) without keys')
    a.add_argument('--install', action='store_true', help='keep the picker on the FM-1 without asking (self-install: '
                   'the catalog has picker-fm1.sig/.bin); the kept copy gets only the network and the URL')
    a.add_argument('--keys', default='', help='dry-run builds only: a key script, e.g. "wait 3000; next x10 every 150; play; '
                   'wait 2000; rec" (apps/sloppy/keyscript.rs); the picker ends after it')
    o = a.parse_args()
    if o.open:
        password = ''
    else:
        password = os.environ.get('SLOPPY_PASSWORD') or getpass.getpass('WiFi password: ')
    rec = record(o.ssid, password, o.url, o.auto, o.clock, o.keys, o.install)
    if o.record:
        with open(o.record, 'wb') as f:
            f.write(rec)
        return
    if not (o.app and o.out):
        a.error('give the app and the copy to write, or --record')
    with open(o.app, 'rb') as f:
        app = f.read()
    kind = build_kind(app)
    if o.auto and kind != 'DRY RUN':
        a.error('--auto is only for a dry-run build (make build/fm1/sloppy-dry.app)')
    if o.keys and kind != 'DRY RUN' and not kind.startswith('TEST'):
        a.error('--keys is only for a dry-run or test build (make build/fm1/sloppy-dry-sfx.app or sloppy-test-sfx.app)')
    with open(o.out, 'wb') as f:
        f.write(patch(app, rec))
    print(f'{o.out}: settings for {o.ssid!r} written; keep this copy to yourself', file=sys.stderr)
    words = {'DRY RUN': 'DRY RUN: checks everything, never erases or programs flash'}.get(kind, kind)
    print(f'{o.out}: this build is {words}', file=sys.stderr)


def build_kind(app):
    """What a sloppy build does, from the marker main.rs puts in it."""
    if b'SLOPPY-BUILD:DRY-RUN' in app:
        return 'DRY RUN'
    if b'SLOPPY-BUILD:TESTKEY' in app:
        return 'TEST (INSTALLS for real, takes --keys; test units only)'
    if b'SLOPPY-BUILD:INSTALL' in app:
        return 'INSTALL (WRITES FLASH after PLAY is held)'
    return 'unknown (an older build)'


if __name__ == '__main__':
    main()
