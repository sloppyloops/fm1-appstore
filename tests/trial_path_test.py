# SPDX-License-Identifier: MIT
"""The trial path model (tests/trial_path_host.rs): head
bytes 10/11 through a fresh keep, a self-update, firmware boots and cut starts; the fix (a copy on trial confirmed
before a firmware install writes) keeps a runnable copy after the clean start erased the fall back."""
import subprocess
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import build  # noqa: E402

r = subprocess.run([build('trial_path_host')], capture_output=True, text=True)
print(r.stdout.strip().splitlines()[-1] if r.stdout.strip() else '')
if r.returncode or 'trial path OK' not in r.stdout:
    sys.exit(r.stdout + r.stderr + '\ntrial path FAILED')
