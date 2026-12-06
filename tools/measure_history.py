#!/usr/bin/env python3
"""Measure the release app on a dedicated, empty Xvfb display (no WM).
Requires Linux, xwininfo, Pillow/XCB. No media, user data or downloader.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import sqlite3
import statistics
import subprocess
import tempfile
import time

from PIL import ImageGrab

ROOT = Path(__file__).resolve().parents[1]


def fixture(binary, temp, n):
    profile = temp / f'profile-{n}'
    src = temp / f'electron-{n}.db'
    db = sqlite3.connect(src)
    for v in (1, 2):
        db.executescript((ROOT / f'src/history/v{v}.sql').read_text())
    with db:
        states = ['pending', 'queued', 'downloading', 'completed', 'failed', 'cancelled', 'check']
        db.executemany('INSERT INTO downloads(id,url_id,url,title,status,progress,start_time) VALUES(?,?,?,?,?,?,?)',
                       ((i, f'sample-{i}', f'https://example.invalid/{i}', f'Synthetic item {i:05}', states[i % 7],
                         100 if states[i % 7] == 'completed' else 0, '2026-01-01T12:00:00Z') for i in range(1, n + 1)))
    db.close()
    subprocess.run([binary, '--import-electron', src, '--profile', profile], check=True)
    return profile


def grab():
    return ImageGrab.grab(xdisplay=os.environ['DISPLAY']).convert('RGB')


def fingerprint(image):
    return hashlib.sha256(image.tobytes()).digest()


@contextmanager
def running(binary, profile, log):
    with log.open('wb') as output:
        start = time.monotonic_ns()
        proc = subprocess.Popen([binary, '--profile', profile], stdout=output, stderr=subprocess.STDOUT)
        try:
            yield proc, start
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def check_alive(proc):
    if proc.poll() is not None:
        raise RuntimeError(f'app exited {proc.returncode}')


def measure(binary, output, temp, trials):
    samples = []
    for n in (0, 10_000):
        profile = fixture(binary, temp, n)
        with running(binary, profile, output / f'{n}-reference.log') as (proc, _):
            time.sleep(2)
            check_alive(proc)
            subprocess.run(['xwininfo', '-name', 'duckTracker'], check=True, stdout=subprocess.DEVNULL)
            image = grab()
            reference = fingerprint(image)
            image.save(output / f'{n}-reference.png')
        for i in range(trials):
            if fingerprint(grab()) == reference:
                raise RuntimeError('previous window still visible')
            with running(binary, profile, output / f'{n}-{i}.log') as (proc, start):
                while fingerprint(grab()) != reference:
                    check_alive(proc)
                    if time.monotonic_ns() - start > 10_000_000_000:
                        raise RuntimeError('first page did not match its settled reference within 10s')
                    time.sleep(.005)
                elapsed_ms = (time.monotonic_ns() - start) / 1_000_000
                time.sleep(2)
                check_alive(proc)
                status = Path(f'/proc/{proc.pid}/status').read_text()
                match = re.search(r'^VmRSS:\s+(\d+) kB', status, re.M)
                if not match:
                    raise RuntimeError('missing VmRSS')
                rss = int(match[1])
                sample = dict(rows=n, run=i+1, first_page_ms=round(elapsed_ms, 2), idle_rss_kib=rss)
                samples.append(sample)
                print(sample, flush=True)
    return samples


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('binary', type=Path)
    ap.add_argument('output', type=Path)
    ap.add_argument('--trials', type=int, default=3)
    args = ap.parse_args()
    if args.trials < 1:
        ap.error('at least one trial required')
    tree = subprocess.check_output(['xwininfo', '-root', '-tree'], text=True)
    if '0 children.' not in tree:
        ap.error('requires a dedicated empty Xvfb display without a window manager')
    binary = args.binary.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as tmp:
        samples = measure(binary, args.output, Path(tmp), args.trials)
    summary = {n: {k: statistics.median(x[k] for x in samples if x['rows'] == n) for k in ('first_page_ms', 'idle_rss_kib')} for n in (0, 10000)}
    receipt = dict(binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), kernel=platform.platform(), samples=samples, medians=summary,
                   viewport='1024x720 app; X11 screen '+str(grab().size), methodology='warm caches after reference; spawn through first observed identical whole display; idle VmRSS after 2s; fixture creation/import excluded; no yt-dlp')
    (args.output / 'results.json').write_text(json.dumps(receipt, indent=2)+'\n')
    print(summary)


if __name__ == '__main__':
    main()
