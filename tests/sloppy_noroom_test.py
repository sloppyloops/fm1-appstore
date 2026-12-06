# SPDX-License-Identifier: MIT
"""No room: a firmware that leaves the picker no slot (relocate::plan NoRoom; `stack` writes
0x97000..0xFE000) installed from the store, on picker.rs itself (tests/sloppy_demo_host.rs, the RC's own sfx in slot B,
SLOOP's data in slot A). Store policy (picker 0.16): the Install hold opens ONE clear screen, "Installing it removes
the store. Back any time: sloppyloops.io/get". REC, turning SELECT, or walking away leave the flash byte for byte as it
was; PLAY erases the picker's own copies (blank-or-ours only: SLOOP's data in slot A stays byte for byte) and installs
(then the firmware starts, no picker left: the same as a fresh unit)."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT  # noqa: E402

serve = ROOT.parent / 'serve-full'
sfx = ROOT / 'build/fm1/sloppy-sfx.app'
if not (serve / 'stack.man').exists() or not sfx.exists():
    print('sloppy noroom: no ../serve-full with stack, or no build/fm1/sloppy-sfx.app here, skipped')
    sys.exit(0)
subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
SLOTS, SLOT_SIZE = (0x9F000, 0xBD000), 0x1C000
# From home: type the name (search), PLAY opens its page, PLAY held 1.2 s installs: then the no-room screen.
TO_ASK = 'wait home; wait idle; type stack; wait 1500; play; wait 3000; hold play 1200; wait 3000'


def run(d, name, keys, fw=None, at=None):
    """fw: the /get state instead (the RAM picker, install=1, no stored copy) on a unit with firmware fw."""
    out = Path(d) / name
    script = Path(d) / f'{name}.txt'
    script.write_text(('settings: install=1\n' if fw else '') + f'keys: {keys}\n')
    env = dict(os.environ, SLOPPY_DEMO_FLASH_OUT=str(out / 'flash.bin'))
    env.pop('SLOPPY_DEMO_CUT', None)
    if fw:
        env['SLOPPY_DEMO_FW'] = fw
    out.mkdir()
    r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', at or serve, script, out] + ([] if fw else [sfx]), capture_output=True,
                       text=True, timeout=900, env=env)
    if r.returncode:
        sys.exit(f'sloppy noroom {name}: the host failed\n{r.stdout}\n{r.stderr}')
    ops = [(int(t), k, int(a, 16)) for t, k, a in (l.split() for l in (out / 'flash.bin.ops').read_text().splitlines())]
    return r.stdout, (out / 'log.txt').read_text(errors='replace'), (out / 'flash.bin').read_bytes(), ops


with tempfile.TemporaryDirectory() as d:
    # The flash before: the same host, no install (home, then away).
    _, _, before, ops0 = run(d, 'before', 'wait home; wait idle; wait 1000')
    if ops0:
        sys.exit(f'sloppy noroom: the picker wrote flash with nothing chosen: {ops0[:5]}')
    for name, keys in (('rec', f'{TO_ASK}; rec; wait 3000'),
                       ('select-then-rec', f'{TO_ASK}; next; wait 500; prev; wait 500; rec; wait 3000'),
                       ('left', f'{TO_ASK}; wait 20000')):
        said, log, after, ops = run(d, name, keys)
        if 'no free slot' not in log:
            sys.exit(f'sloppy noroom {name}: the install never reached the NoRoom choice\n{log[-1500:]}')
        if ops or after != before:
            sys.exit(f'sloppy noroom {name}: flash changed without PLAY: {len(ops)} ops, first {ops[:3]}')
        if 'its slots erased' in log:
            sys.exit(f'sloppy noroom {name}: the picker says it erased its slots')
        print(f'sloppy noroom: {name}: asked, nothing written (flash byte for byte as before)')
    said, log, after, ops = run(d, 'remove', f'{TO_ASK}; play; wait 60000')
    if 'its slots erased' not in log or 'reset' not in said + log:
        sys.exit(f'sloppy noroom remove: no erase and install after PLAY on the no-room screen\n{said}\n{log[-1500:]}')
    # Blank-or-ours: the erase took only the picker's own sectors; slot A (SLOOP's data, not ours) is as it was,
    # apart from what the firmware's own install writes there (its extents).
    a0 = SLOTS[0]
    first_install = next((n for n, o in enumerate(ops) if o[2] < 0x97000), len(ops))
    erased_a = [o for o in ops[:first_install] if a0 <= o[2] < a0 + SLOT_SIZE]
    if erased_a:
        sys.exit(f'sloppy noroom remove: the picker erased slot A (not its own) before the install: {erased_a[:3]}')
    # No copy left, so nothing (the install's history) is written beside where it was.
    if 'history: ' in log:
        sys.exit('sloppy noroom remove: the install history was written after the copies were erased')
    first = min(t for t, _, _ in ops)
    asked = None
    for line in log.splitlines():
        if 'no free slot' in line:
            asked = line
    slot_ops = [o for o in ops if any(s <= o[2] < s + SLOT_SIZE for s in SLOTS)]
    # No picker head left (SLOOP's own data at slot A's first sector stays: no clean start by default, rule 3).
    if any(after[s:s + 4] == b'SLP2' for s in SLOTS):
        sys.exit('sloppy noroom remove: a picker head left after the firmware that needs its room')
    if 'clean start:' not in log and not any(o[2] == a0 for o in ops) and after[a0:a0 + 0x1000] != before[a0:a0 + 0x1000]:
        sys.exit('sloppy noroom remove: SLOOP\'s data at slot A changed without a clean start')
    print(f'sloppy noroom: PLAY: own copy erased then installed ({len(ops)} flash ops from {first} ms, '
          f'{len(slot_ops)} in the slots), no picker head left')
    # Not kept yet (keep before the install) and the firmware about to go on leaves no room (aether on the unit,
    # stack chosen): the keep can't take (3302), and the unit shows the same no-room screen, not "Not kept yet" with its
    # 3 s hold. REC / walking away: nothing; PLAY: installed without SloppyLoops.
    # A catalog with picker-fm1 for the keep (../serve-full has none): the live one (read only), else skipped.
    prod = Path(os.environ.get('SLOPPY_NOROOM_PROD', str(ROOT.parent / 'serve-prod')))
    if not (prod / 'picker-fm1.sig').exists() or not (prod / 'stack.man').exists():
        print(f'sloppy noroom: not kept cases: no {prod}/picker-fm1.sig + stack.man, skipped')
        print('sloppy noroom OK')
        sys.exit(0)
    TO_ASK_GET = 'wait home; wait 2000; type stack; wait idle; play; wait idle; hold play 1500; wait 8000'
    for name, keys in (('get-rec', f'{TO_ASK_GET}; rec; wait 3000'), ('get-left', f'{TO_ASK_GET}; wait 20000')):
        said, log, after, ops = run(d, name, keys, fw='aether', at=prod)
        if 'not kept: 3302' not in log:
            sys.exit(f'sloppy noroom {name}: the keep before the install did not meet the no-room firmware\n{log[-1500:]}')
        if ops or 'install without it' in log or 'reset after the install' in said:
            sys.exit(f'sloppy noroom {name}: not kept + no-room firmware went on without PLAY: {len(ops)} ops')
        print(f'sloppy noroom: not kept, {name}: asked, nothing written')
    said, log, after, ops = run(d, 'get-play', f'{TO_ASK_GET}; play; wait 60000', fw='aether', at=prod)
    if 'install without it' not in log or 'reset after the install' not in said or 'present true' in said:
        sys.exit(f'sloppy noroom get-play: PLAY on the no-room screen did not install without SloppyLoops\n{said}\n{log[-1500:]}')
    print(f'sloppy noroom: not kept, PLAY: installed without SloppyLoops ({len(ops)} flash ops)')
print('sloppy noroom OK')
