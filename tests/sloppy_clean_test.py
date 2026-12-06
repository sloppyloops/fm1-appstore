# SPDX-License-Identifier: MIT
"""Store policy rule 3 (picker 0.16, clean start): a firmware's saved data is never erased unasked. On picker.rs itself
(tests/sloppy_demo_host.rs: SLOOP installed, its data in VM [0x97000, 0xA0000), the picker's own copy in slot B):

- default-off: a normal install over another firmware (siren over SLOOP) runs no clean start: every SLOOP data sector
  siren's own image doesn't cover is byte for byte as before.
- forced-rec: a firmware whose manifest forces a clean start over SLOOP (choralroot, tools/sloppy_clean_over.txt):
  one screen ("needs a clean start. It erases the current firmware's saved data (samples, presets).") before anything
  is written; REC: 0 flash operations.
- forced-play: PLAY on that screen: the clean start erases as before (all of VM but the picker's slot and the image's
  extents), then the install.
- chosen-rec: the clean start picked on a firmware's page (OCT+): the same screen; REC: 0 flash operations.

SLOPPY_CLEAN_HOST: another demo host (the RC's, red before: its clean start was on by default)."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT  # noqa: E402

serve = ROOT.parent / 'serve-full'
sfx = ROOT / 'build/fm1/sloppy-sfx.app'
if not all((serve / f'{x}.man').exists() for x in ('siren', 'choralroot', 'sloop')) or not sfx.exists():
    print('sloppy clean: no ../serve-full with siren, choralroot and sloop, or no build/fm1/sloppy-sfx.app here, skipped')
    sys.exit(0)
host = os.environ.get('SLOPPY_CLEAN_HOST')
if not host:
    subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
    host = ROOT / 'build/host/sloppy_demo_host'
SEC, VM_LO, VM_HI = 0x1000, 0x93000, 0xE9000
SLOOP_DATA = (0x97000, 0xA0000)
SLOT_B, SLOT_SIZE = 0xBD000, 0x1C000


def page(name, extra=''):
    return f'wait home; wait idle; type {name}; wait 1500; play; wait 3000; {extra}hold play 1200; wait 3000'


def run(d, name, keys):
    out = Path(d) / name
    script = Path(d) / f'{name}.txt'
    script.write_text(f'keys: {keys}\n')
    env = dict(os.environ, SLOPPY_DEMO_FLASH_OUT=str(out / 'flash.bin'))
    for k in ('SLOPPY_DEMO_CUT', 'SLOPPY_DEMO_FW', 'SLOPPY_DEMO_FLASH_IN', 'SLOPPY_DEMO_FROM', 'SLOPPY_DEMO_TRIAL'):
        env.pop(k, None)
    out.mkdir()
    r = subprocess.run([str(host), serve, script, out, sfx], capture_output=True, text=True, timeout=900, env=env)
    if r.returncode:
        sys.exit(f'sloppy clean {name}: the host failed\n{r.stdout[-3000:]}\n{r.stderr[-3000:]}')
    ops = [(int(t), k, int(a, 16)) for t, k, a in (l.split() for l in (out / 'flash.bin.ops').read_text().splitlines())]
    return r.stdout, (out / 'log.txt').read_text(errors='replace'), (out / 'flash.bin').read_bytes(), ops


def fail(name, why, said, log):
    sys.exit(f'sloppy clean {name}: {why}\n--- stdout\n{said[-2500:]}\n--- log\n{log[-2500:]}')


keep_out = os.environ.get('SLOPPY_CLEAN_OUT')  # a new dir to keep every case's flash, log and frames in
with (tempfile.TemporaryDirectory() if not keep_out else open(os.devnull)) as tmp:
    d = keep_out or tmp
    _, _, before, ops0 = run(d, 'before', 'wait home; wait idle; wait 1000')
    if ops0:
        sys.exit(f'sloppy clean: the picker wrote flash with nothing chosen: {ops0[:5]}')
    if before[SLOOP_DATA[0]:SLOOP_DATA[1]] == b'\xff' * (SLOOP_DATA[1] - SLOOP_DATA[0]):
        sys.exit('sloppy clean: the demo unit has no SLOOP data in VM')

    # default-off: siren over SLOOP, a normal install.
    said, log, after, ops = run(d, 'default-off', f'{page("siren")}; wait 60000')
    if 'reset after the install' not in said:
        fail('default-off', 'siren was not installed', said, log)
    if 'clean start:' in log:
        fail('default-off', 'a clean start ran on a normal install (default must be off)', said, log)
    programmed = {a for _, k, a in ops if k == 'P'}
    touched = []
    for at in range(SLOOP_DATA[0], SLOOP_DATA[1], SEC):
        if at in programmed:
            continue  # siren's own image or the picker's own copy wrote it: not SLOOP's data any more by design
        if after[at:at + SEC] != before[at:at + SEC] or any(a == at for _, _, a in ops):
            touched.append(hex(at))
    if touched:
        fail('default-off', f'SLOOP data sectors erased/changed without a clean start: {touched[:6]}', said, log)
    kept = sum(1 for at in range(SLOOP_DATA[0], SLOOP_DATA[1], SEC) if at not in programmed)
    print(f'sloppy clean: default-off: siren installed, no clean start, {kept} SLOOP data sectors byte for byte ({len(ops)} ops)')

    # forced: choralroot over SLOOP (its manifest's clean-over list).
    said, log, after, ops = run(d, 'forced-rec', f'{page("choralroot")}; rec; wait 3000')
    if 'choralroot: failed 3030' not in log:
        fail('forced-rec', 'the clean-start screen was not asked (no 3030 after REC)', said, log)
    if ops or after != before:
        fail('forced-rec', f'flash written after REC on the clean-start screen: {len(ops)} ops, first {ops[:3]}', said, log)
    print('sloppy clean: forced-rec: clean-start screen, REC: 0 flash ops, flash byte for byte as before')

    said, log, after, ops = run(d, 'forced-play', f'{page("choralroot")}; play; wait 60000')
    if 'clean start: erased' not in log or 'reset after the install' not in said:
        fail('forced-play', 'PLAY on the clean-start screen did not clean and install', said, log)
    programmed = {a for _, k, a in ops if k == 'P'}
    left = [hex(at) for at in range(VM_LO, VM_HI, SEC)
            if not (SLOT_B <= at < SLOT_B + SLOT_SIZE) and at not in programmed and after[at:at + SEC] != b'\xff' * SEC]
    if left:
        fail('forced-play', f'VM sectors outside the picker\'s slot and the image left uncleaned: {left[:6]}', said, log)
    if after[SLOT_B:SLOT_B + 16] != before[SLOT_B:SLOT_B + 16]:
        fail('forced-play', 'the picker\'s kept copy (slot B) went', said, log)
    n = next(l for l in log.splitlines() if 'clean start: erased' in l)
    print(f'sloppy clean: forced-play: {n.strip()}, VM clean but the picker\'s slot and the image, installed')

    # chosen: the clean start picked on siren's page (OCT+), then REC on the screen.
    said, log, after, ops = run(d, 'chosen-rec', f'{page("siren", "next; wait 500; ")}; rec; wait 3000')
    if 'siren: failed 3030' not in log:
        fail('chosen-rec', 'the clean-start screen was not asked for a chosen clean start', said, log)
    if ops or after != before:
        fail('chosen-rec', f'flash written after REC: {len(ops)} ops, first {ops[:3]}', said, log)
    print('sloppy clean: chosen-rec: clean-start screen, REC: 0 flash ops')
print('sloppy clean OK')
