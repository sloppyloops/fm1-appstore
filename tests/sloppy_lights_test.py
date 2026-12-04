# SPDX-License-Identifier: MIT
"""The picker's button lights per screen and the kit's LED plan, and the preview's volume from the MASTER pot
(tests/sloppy_lights_host.rs)."""
from pathlib import Path
import subprocess
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import build  # noqa: E402

host = build('sloppy_lights_host')
result = subprocess.run([host], capture_output=True, text=True, timeout=60)
print(result.stdout, end='')
if result.returncode or 'sloppy lights OK' not in result.stdout:
    sys.exit(result.stderr or 'sloppy lights FAILED')
