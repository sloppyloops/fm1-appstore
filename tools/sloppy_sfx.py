#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""The self-extracting picker's stream (apps/sloppy/sfx): the built app packed as m-bootloader packs stage 1 (its
tools/pack_stage1.py's call filter, imported, and upkr -9 -p 2), as one pack with 32-bit lengths (upkr32.rs).

    sloppy_sfx.py stream APP OUT      the stream: "SFX1", the app's length, the packs' count, where the app's
                                      settings record is, the packs; and OUT.extra: an empty record (SLPYSLOT) and
                                      the app's build marker, kept uncompressed in the file for sloppy_cfg.py
    sloppy_sfx.py layout APP STREAM   the linker's -D flags: SFX_APP_END (where the unpacked app ends) and SFX_HI (where
                                      the unpacker runs: past the app and past the self-extracting file itself)
Needs UPKR (the upkr program) in the environment."""
import os
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'm-bootloader' / 'tools'))
from pack_stage1 import call_filter  # noqa: E402
from bankcb import crc16  # noqa: E402
import subprocess  # noqa: E402
import tempfile  # noqa: E402

APP = 0x01C30000
PIECE = 0xFFF0
# The stub and the unpacker, at most, beside the stream (checked by the linker script's asserts).
STUB_MOST = 0x2000


def pack(data, upkr):
    """pack_stage1.py's pack, but one pack of all of it with 32-bit lengths (apps/sloppy/sfx/upkr32.rs)."""
    with tempfile.TemporaryDirectory() as directory:
        source, target = Path(directory, 'in'), Path(directory, 'out')
        source.write_bytes(call_filter(data))
        subprocess.run([upkr, '-9', '-p', '2', str(source), str(target)], check=True, capture_output=True)
        packed = target.read_bytes()
    return struct.pack('<IIHH', len(packed), len(data), crc16(data), 0) + packed


def stream(app, upkr):
    packs = [pack(app, upkr)]
    at = app.find(b'SLPYSLOT')
    if at < 0 or app.find(b'SLPYSLOT', at + 1) >= 0:
        at = 0xFFFFFFFF
    return b'SFX1' + struct.pack('<III', len(app), len(packs), at) + b''.join(packs)


def extra(app):
    m = app.find(b'SLOPPY-BUILD:')
    marker = app[m:m + 20] if m >= 0 else b'SLOPPY-BUILD:UNKNOWN'
    return b'SLPYSLOT' + bytes(512 - 8) + marker


def main():
    cmd, app = sys.argv[1], Path(sys.argv[2]).read_bytes()
    if cmd == 'stream':
        Path(sys.argv[3]).write_bytes(stream(app, os.environ.get('UPKR', 'upkr')))
        Path(sys.argv[3] + '.extra').write_bytes(extra(app))
    elif cmd == 'layout':
        s = Path(sys.argv[3]).read_bytes()
        end = APP + len(app)
        hi = (max(end, APP + len(s) + STUB_MOST) + 0xFFF) & ~0xFFF
        print(f'-DSFX_APP_END={end:#x} -DSFX_HI={hi:#x}')
    else:
        sys.exit(__doc__)


if __name__ == '__main__':
    main()
