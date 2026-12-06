"""Linux-only private subreaper so even a deliberately orphaned child is reaped.
Do not install subreaper policy in the engine or the parallel Rust test runner.
"""
import ctypes
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

runner, root = sys.argv[1], Path(sys.argv[2])
libc = ctypes.CDLL(None, use_errno=True)
if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
    raise OSError(ctypes.get_errno(), 'cannot establish fixture subreaper')

def start(role):
    return subprocess.Popen([runner, '--exact', 'crash_helper', '--ignored'], env={**os.environ, 'DT_TEST_ROLE': role, 'DT_TEST_ROOT': str(root)})

def run(role):
    with start(role) as p:
        if p.wait(timeout=10) != 0:
            raise RuntimeError(f'helper {role} failed')

owner = start('owner')
leader = None
try:
    end = time.monotonic() + 8
    ready = root / 'AAAAAAAAAAA.ready'
    while not ready.exists() and time.monotonic() < end:
        time.sleep(.01)
    leader = int(ready.read_text())
    record = json.loads((root / 'state/job-1.json').read_text())
    assert record['status'] == 'Downloading' and record['process_group'] == leader
    owner.kill()
    assert owner.wait(timeout=3) == -signal.SIGKILL
    run('blocked')
    assert len((root / 'AAAAAAAAAAA.runs').read_text().splitlines()) == 1
    (root / 'AAAAAAAAAAA.release').touch()
    # The owned fixture is bounded even if the engine never reads its pipe again.
    os.waitpid(leader, 0)
    leader = None
    run('recover')
    run('terminal')
    assert len((root / 'AAAAAAAAAAA.runs').read_text().splitlines()) == 2
finally:
    if owner.poll() is None:
        owner.kill()
        owner.wait()
    if leader is not None:
        # Check that this is still our waitable child, never signal a saved PID blindly.
        if os.waitpid(leader, os.WNOHANG)[0] == 0:
            os.kill(leader, signal.SIGKILL)
            os.waitpid(leader, 0)
