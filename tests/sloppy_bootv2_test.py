# SPDX-License-Identifier: MIT
"""Boot v2's picker side on the computer (tests/sloppy_bootv2_host.rs): trial heads, confirmation, the copy before it
as the fall back, power cuts across an update and the heal after it, the bootloader's settings record, the rollout."""
from pathlib import Path
import subprocess
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import build  # noqa: E402

host = build('sloppy_bootv2_host')
result = subprocess.run([host], capture_output=True, text=True, timeout=600)
print(result.stdout, end='')
if result.returncode or 'boot v2 OK' not in result.stdout:
    sys.exit(result.stderr or 'sloppy boot v2 FAILED')
