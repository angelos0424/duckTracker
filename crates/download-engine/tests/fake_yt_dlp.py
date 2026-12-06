#!/usr/bin/env python3
"""Stand-in for yt-dlp. No network, external media or credentials. Each test copies
this script into a private directory; only its test driver creates control files."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time
from urllib.parse import parse_qs, urlsplit

control = Path(__file__).resolve().parent
args = sys.argv[1:]
query = parse_qs(urlsplit(args[-1]).query)
key = (query.get('v') or query['list'])[0]
mode = (control / (key + '.mode')).read_text() if (control / (key + '.mode')).exists() else 'ok'
with (control / (key + '.runs')).open('a') as f:
    print(json.dumps(args), file=f)

def marker(name, value):
    target = control / (key + name)
    tmp = target.with_suffix('.new')
    tmp.write_text(str(value))
    tmp.replace(target)

def emit(vid, path):
    print('DT_FINAL\t' + json.dumps(vid) + '\t' + json.dumps(str(path)), flush=True)

print('DT_TITLE\t' + json.dumps('테스트 제목'), flush=True)
print('DT_PROGRESS\t 43.5%', file=sys.stderr, flush=True)
if mode in ('hold', 'tree'):
    if mode == 'tree':
        # Inherit the worker process group, like a postprocessor. Ignore TERM.
        child = subprocess.Popen([sys.executable, '-c', 'import time,signal; signal.signal(signal.SIGTERM,signal.SIG_IGN); time.sleep(45)'])
        marker('.child', child.pid)
    marker('.ready', os.getpid())
    deadline = time.monotonic() + 30
    while not (control / (key + '.release')).exists() and time.monotonic() < deadline:
        time.sleep(.01)
    if time.monotonic() >= deadline:
        sys.exit(24)
if mode == 'exit':
    print('private diagnostics intentionally discarded', file=sys.stderr)
    sys.exit(23)
if mode == 'noisy':
    for output in (sys.stderr, sys.stdout):
        print('x' * 350000, file=output, flush=True)
if mode == 'no-final':
    print('[download] 100% of something\n[Merger] Merging formats into "not-a-final.mp4"')
    sys.exit(0)

ids = [key] if 'v' in query else ['AAAAAAAAAAA', 'BBBBBBBBBBB']
for video in ids:
    template = args[args.index('-o') + 1]
    name = template % dict(id=video, uploader_id='creator', uploader='creator', title='한글 제목', ext='mp4', upload_date='20260101', playlist_index='1')
    path = Path.cwd() / name
    (Path.cwd() / (video + '.f137.mp4')).write_bytes(b'intermediate video only')
    print('[Merger] Merging formats into "ignore this human-readable message"', flush=True)
    if mode == 'missing' or (mode == 'playlist-missing' and video == ids[-1]):
        pass
    elif mode == 'outside':
        path = control / 'outside.mp4'
    elif mode == 'symlink':
        path.symlink_to(control / 'outside.mp4')
    elif mode == 'directory':
        path.mkdir()
    elif mode == 'partial':
        path = path.with_suffix('.part')
        path.write_bytes(b'partial')
    elif mode == 'unreadable':
        path.write_bytes(b'not readable')
        path.chmod(0)
    else:
        path.write_bytes(b'' if mode == 'empty' else b'synthetic merged fixture')
    emit(video, path)
    if mode == 'duplicate-final':
        emit(video, path)
print('DT_PROGRESS\t100%', flush=True)
