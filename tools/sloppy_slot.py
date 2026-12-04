#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot v2's unattended tests on a unit (fm1-bootloader docs/BOOT-V2.md, "Unattended tests"): a picker copy as it
sits in a slot (apps/sloppy/relocate.rs head: "SLP2", u32 size, u16 generation, state FF on trial / 00 confirmed,
tries, u16 version, CRC16/XMODEM of bytes 0..10 and 12..14; then the sfx app), padded with 0xFF to whole 4 KiB sectors,
for M-Flasher to write at a slot (0x9F000 or 0xBD000). The settings record in it stays empty: the picker started by
the test gets its settings in RAM (picker settings `then=slot`).

  sloppy_slot.py SFX OUT --generation 2 --version 14 [--trial] [--tries 0|1|2]"""
import argparse
import struct
import sys


def crc16_xmodem(data, crc=0):
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


def slot_image(sfx, generation, version, trial=False, tries=0):
    if sfx[-8:-4] != b'APP1':
        raise SystemExit('not a RAM app (no APP1 trailer)')
    h = b'SLP2' + struct.pack('<IHBBH', len(sfx), generation, 0xFF if trial else 0, (0xFF << tries) & 0xFF, version)
    head = h + struct.pack('<H', crc16_xmodem(h[12:14], crc16_xmodem(h[:10])))
    image = head + sfx
    return image + b'\xff' * (-len(image) % 4096)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('sfx')
    a.add_argument('out')
    a.add_argument('--generation', type=int, required=True)
    a.add_argument('--version', type=int, required=True)
    a.add_argument('--trial', action='store_true', help='on trial, as an update writes it (default: confirmed)')
    a.add_argument('--tries', type=int, default=0, choices=(0, 1, 2), help='starts the bootloader has counted already')
    o = a.parse_args()
    img = slot_image(open(o.sfx, 'rb').read(), o.generation, o.version, o.trial, o.tries)
    if len(img) + 4096 > 0x1C000:
        sys.exit('too big for a slot with its keep sector')
    open(o.out, 'wb').write(img)
    print(f'{o.out}: {len(img)} B, generation {o.generation}, version {o.version}, '
          f'{"on trial" if o.trial else "confirmed"}, tries used {o.tries}')


if __name__ == '__main__':
    main()
