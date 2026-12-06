# SPDX-License-Identifier: MIT
"""The web installer's picker keeps itself before the first firmware install.

/get runs the picker from RAM with install=1; it keeps itself after the WiFi and the catalog (offer_self). That keep
fails when the firmware on the unit isn't known yet (the stock firmware, or one on a catalog page not loaded at that
point: all of VM counts as written, no slot), when picker-fm1 can't be fetched or doesn't check. The store opened
anyway, and a firmware installed from it reset the unit into that firmware with no stored picker: no splash, no
SloppyLoops in the PLAY menu (boot v2's present() false). Now the picker keeps itself first, beside the flash the new
firmware writes; still not kept, it says so: PLAY tries again, a 3 s hold installs anyway, REC stops.

Runs picker.rs itself on the simulated unit (tests/sloppy_demo_host.rs) over the full catalog (../serve-full) with a
picker-fm1 package signed by the dev key (../keys/dev-catalog.seed, or SLOPPY_DEV_KEY) of build/fm1/sloppy-sfx.app."""
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT  # noqa: E402

serve = ROOT.parent / 'serve-full'
key = Path(os.environ.get('SLOPPY_DEV_KEY', ROOT.parent / 'keys/dev-catalog.seed'))
sfx = ROOT / 'build/fm1/sloppy-sfx.app'
for need, what in ((serve / 'index-p0.sig', '../serve-full'), (key, 'the dev catalog key'), (sfx, 'build/fm1/sloppy-sfx.app')):
    if not need.exists():
        print(f'sloppy keep: no {what} here, skipped')
        sys.exit(0)
subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host'], check=True)
HOST = ROOT / 'build/host/sloppy_demo_host'
# The metrics' v= (picker.rs VERSION_SHORT), not a fixed number: the test outlives a version bump.
V = re.search(rb'const VERSION_SHORT: &\[u8\] = b"([^"]+)"', (ROOT / 'apps/sloppy/picker.rs').read_bytes()).group(1).decode()
# Not on the catalog's first page: unknown to the picker when it first tries to keep itself (3302, no room).
FW = 'fm-switch'
SIREN = 'keys: wait home; wait 2000; type siren; wait idle; play; wait idle; hold play 1500; wait 30000'


def run(serve_dir, keys, out, **env):
    script = out.parent / f'{out.name}.txt'
    script.write_text(f'settings: install=1\n{keys}\n')
    e = dict(os.environ, SLOPPY_DEMO_FW=FW, **env)
    r = subprocess.run([HOST, serve_dir, script, out], capture_output=True, text=True, timeout=900, env=e)
    if r.returncode:
        sys.exit(f'sloppy keep: {out.name}: the host failed\n{r.stdout}{r.stderr}')
    return r.stdout, (out / 'log.txt').read_text()


def fail(why, stdout, log):
    sys.exit(f'sloppy keep: {why}\n--- stdout\n{stdout}--- log\n{log}')


with tempfile.TemporaryDirectory() as d:
    d = Path(d)
    # The catalog with this build's picker as picker-fm1 (as serve-prod has it), and one without picker-fm1.
    full, bare = d / 'serve', d / 'serve-bare'
    for s in (full, bare):
        s.mkdir()
        for f in serve.iterdir():
            if not f.name.startswith('picker-fm1.'):
                (s / f.name).symlink_to(f)
    subprocess.run([sys.executable, str(ROOT / 'tools/sloppy_catalog.py'), '--key', str(key), '--picker', str(sfx), '14', str(full)],
                   check=True, capture_output=True)

    # 1. Not kept after the catalog (the firmware on it unknown yet), kept before siren goes on: the unit comes back
    #    with a stored picker the bootloader shows.
    out, log = run(full, f'{SIREN}; wait 60000', d / 'unknown-fw')
    if 'picker: not kept: 3302' not in log:
        fail('the keep after the catalog was expected to find no room (firmware not known yet)', out, log)
    if '(before the install)' not in log or 'installed siren' not in log:
        fail('not kept before the install of siren', out, log)
    if 'boot v2: present true, picker start slot' not in out or 'reset after the install' not in out:
        fail('after the store install the bootloader finds no SloppyLoops', out, log)
    if f'ev=selfinstall&v={V}&chip=new&why=room' not in out or f'ev=selfinstall&v={V}&chip=new&why=pre&t=' not in out:
        fail('the selfinstall metrics do not say why (room) and that the keep before the install took (pre)', out, log)
    print('sloppy keep: firmware unknown at the keep (3302): kept before siren, bootloader sees SloppyLoops after')

    # 2. No picker-fm1 at all: never kept. Said before the install; REC stops (nothing installed) ...
    out, log = run(bare, f'{SIREN}; rec; wait 5000', d / 'nosig-stop')
    if f'ev=selfinstall&v={V}&chip=new&why=nosig' not in out or 'why=pre-net' not in out:
        fail('no picker-fm1: the metrics do not say why', out, log)
    if 'installed siren' in log or 'reset after the install' in out:
        fail('no picker-fm1, REC on "Not kept yet": siren was installed anyway', out, log)
    # ... and a 3 s hold installs anyway (the person chose it): no stored picker, as asked.
    out, log = run(bare, f'{SIREN}; hold play 3500; wait 60000', d / 'nosig-anyway')
    if 'picker: install without it' not in log or 'installed siren' not in log or 'boot v2: present false' not in out:
        fail('no picker-fm1, hold PLAY 3 s on "Not kept yet": not installed without it', out, log)
    print('sloppy keep: no picker-fm1: "Not kept yet" before the install; REC stops it, a 3 s hold installs without it')
