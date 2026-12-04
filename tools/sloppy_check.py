#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Checks a built sloppy ELF's memory (SPEC §11.8; the picker never returns, it always resets):
- the slot (.text, .bss) ends by 0x01C7F000 (the log);
- .dma, the buffers below the slots, is within 0x01C0A800..0x01C20000 and ends where the stacks start;
- the stacks are within 0x01C16800..0x01C1FE00 (rows no route uses, under the settings record at 0x01C1FE00,
  apps/sloppy/config.rs RAM_RECORD), so the launcher's record (0x01C0A800 up) is read before anything is written
  there;
- the preview's sound buffer and decoder room are in .dma (below 0x01C20000: the DMA's), its scratch in .bss.

    sloppy_check.py LLVM_OBJDUMP build/fm1/sloppy.elf"""
import subprocess
import sys

objdump, elf = sys.argv[1:3]
sections = {}
for line in subprocess.run([objdump, '-h', elf], capture_output=True, text=True, check=True).stdout.splitlines():
    p = line.split()
    if len(p) >= 4 and p[0].isdigit():
        sections[p[1]] = (int(p[3], 16), int(p[2], 16))
symbols = {}
for line in subprocess.run([objdump, '-t', '-C', elf], capture_output=True, text=True, check=True).stdout.splitlines():
    p = line.split()
    at = next((i for i, w in enumerate(p) if w in ('.dma', '.bss', '.text')), None)
    if at is not None and len(p) > at + 2:
        symbols[' '.join(p[at + 2:])] = (p[at], int(p[0], 16))
ok = True
dma_at, dma_n = sections.get('.dma', (0x01C0A800, 0))
st_at, st_n = sections.get('.stacks', (0, 0))
if not 0x01C16800 <= st_at <= st_at + st_n <= 0x01C1FE00:
    print(f'the stacks at {st_at:#x}+{st_n:#x} are not within 0x1c16800..0x1c1fe00')
    ok = False
if dma_at < 0x01C0A800 or dma_at + dma_n > st_at:
    print(f'.dma at {dma_at:#x}+{dma_n:#x} is not within 0x1c0a800..the stacks ({st_at:#x})')
    ok = False
end = max(a + n for name, (a, n) in sections.items() if name in ('.text', '.bss'))
if end > 0x01C7F000:
    print(f'the slot ends at {end:#x}, past the log at 0x1c7f000')
    ok = False
# The sound's buffers, where the DMA and the decoder need them: in a build with sound (SLOPPY_AUDIO=1) all three; one
# without has none of them (unused, so not linked).
sound = [(name, where) for name, where in (('sloppy::SOUND_BUF', '.dma'), ('sloppy::PREVIEW_ROOM', '.dma'),
                                           ('sloppy::PREVIEW_WORK', '.bss'))]
audio = any(k.startswith(name) for name, _ in sound for k in symbols)
for name, where in sound if audio else []:
    found = [s for k, s in symbols.items() if k.startswith(name)]
    if not found or any(s[0] != where for s in found):
        print(f'{name} is not in {where}: {found}')
        ok = False
print(f'sloppy_check: .dma {dma_at:#x}..{dma_at + dma_n:#x} ({st_at - dma_at - dma_n} B free), stacks '
      f'{st_at:#x}..{st_at + st_n:#x} (to 0x1c1fe00), slot to {end:#x} (to 0x1c7f000: {0x01C7F000 - end} B free), '
      f"{'with' if audio else 'no'} sound: "
      + ('OK' if ok else 'FAILED'))
sys.exit(0 if ok else 1)
