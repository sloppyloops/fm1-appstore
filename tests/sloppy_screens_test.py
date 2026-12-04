# SPDX-License-Identifier: MIT
"""apps/sloppy/screens.rs on the computer (tests/sloppy_screens_host.rs): every screen drawn, with no panic, into PPM
files in build/host/sloppy-screens/ to look at."""
from pathlib import Path
import subprocess
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import build, ROOT  # noqa: E402

host = build('sloppy_screens_host')
out = ROOT / 'build/host/sloppy-screens'
out.mkdir(parents=True, exist_ok=True)
result = subprocess.run([host, str(out)], capture_output=True, text=True, timeout=60)
print(result.stdout, end='')
if result.returncode:
    sys.exit(result.stderr or 'sloppy screens FAILED')
