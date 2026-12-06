#!/usr/bin/env python3
"""Exercise the installed yt-dlp CLI's *already downloaded* path, offline.
Supply only this test's info JSON and preexisting arbitrary bytes, not media.
This adapter is not part of the production executable or request surface.
"""
import json
import os
from pathlib import Path
import sys

if sys.argv[1] != '--fixture-python':
    py = os.environ['DUCKTRACKER_YTDLP_PYTHON']
    os.execv(py, [py, '-I', __file__, '--fixture-python', *sys.argv[1:]])

def forbid_network_and_helpers(event, args):
    if event.startswith('socket.') or event in ('subprocess.Popen', 'os.system', 'os.posix_spawn'):
        raise PermissionError('offline CLI fixture: network and subprocesses disabled')

sys.addaudithook(forbid_network_and_helpers)
import yt_dlp
from yt_dlp.version import __version__

info = {'id': 'AAAAAAAAAAA', 'title': '한글 제목', 'ext': 'mp4', 'uploader_id': 'tester',
        'extractor': 'synthetic', 'extractor_key': 'Synthetic',
        'formats': [{'format_id': '1', 'url': 'https://fixture.invalid/unused.mp4', 'ext': 'mp4',
                     'height': 720, 'width': 1280, 'vcodec': 'h264', 'acodec': 'aac'}]}
Path('input.info.json').write_text(json.dumps(info))
Path('합성 한글 제목 [AAAAAAAAAAA].mp4').write_bytes(b'not media: offline protocol fixture')
Path(__file__).with_suffix('.version').write_text(__version__)
yt_dlp.main(['--load-info-json', 'input.info.json', '--fixup', 'never', *sys.argv[2:]])
