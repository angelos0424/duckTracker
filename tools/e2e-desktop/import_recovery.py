#!/usr/bin/env python3
"""English iced recovery controls, synthetic Electron input, no browser or real media.
Run on an empty private 1152x800 X11 display and session bus (see docs/import-recovery.md).
"""

import json
import os
import shutil
import sqlite3
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path

from native_ui import Window
from PIL import ImageGrab

ROOT = Path(__file__).resolve().parents[2]
BAD = "%(channel)s - %(title)s.%(ext)s"
SAFE = "[%(uploader_id)s] %(title)s [%(id)s].%(ext)s"


def wait(test):
    until = time.monotonic() + 8
    while time.monotonic() < until:
        result = test()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError("timed out: " + str(test))


def exercise(binary, out, home):
    assert (
        os.environ["DUCKTRACKER_DISPOSABLE_X11"] == "1"
        and os.environ["DBUS_SESSION_BUS_ADDRESS"]
    )
    assert "0 children." in sp.check_output(["xwininfo", "-root", "-tree"], text=True)
    source, profile, tool, media = [
        home / n for n in ("electron.db", "private", "yt-dlp", "original.mp4")
    ]
    cfg = {
        "outputTemplate": BAD,
        "downloadPath": str(home / "out"),
        "videoQuality": "720p",
        "maxConcurrentDownloads": 2,
        "httpPort": 38132,
        "wsPort": 38133,
        "minimizeToTray": False,
        "showNotifications": False,
        "language": "en",
        "unknown": {"nested": [True, None, "keep"]},
    }
    raw = json.dumps(cfg, indent=2)
    source_db = sqlite3.connect(source)
    for version in (1, 2):
        source_db.executescript((ROOT / f"src/history/v{version}.sql").read_text())
    source_db.execute(
        "INSERT INTO settings VALUES('app_settings',?,'original')", (raw,)
    )
    source_db.execute(
        "INSERT INTO downloads(id,url_id,url,status,start_time) VALUES(2,'BBBBBBBBBBB','https://youtu.be/BBBBBBBBBBB','check','2019-01-01')"
    )
    source_db.execute(
        "INSERT INTO downloads(id,url_id,url,status,title,progress,start_time,file_path,file_size) VALUES(9,'AAAAAAAAAAA','https://youtu.be/AAAAAAAAAAA','downloading','Electron title',47,'2020-01-01',?,17)",
        (str(media),),
    )
    source_db.commit()
    source_db.close()
    source_bytes = source.read_bytes()
    media.write_bytes(b"keep me")
    shutil.copyfile(ROOT / "crates/download-engine/tests/fake_yt_dlp.py", tool)
    tool.chmod(0o700)
    env = dict(
        os.environ,
        HOME=str(home),
        XDG_CONFIG_HOME=str(home / "config"),
        XDG_DATA_HOME=str(home / "data"),
        DUCKTRACKER_YT_DLP=str(tool),
    )
    sp.run(
        [binary, "--import-electron", source, "--profile", profile], env=env, check=True
    )
    db = sqlite3.connect(f"file:{profile}/history.sqlite3?mode=ro", uri=True)

    def value(sql):
        return db.execute(sql).fetchone()[0]

    def settings():
        return value("SELECT value FROM settings WHERE key='app_settings'")

    def state():
        return value("SELECT status FROM downloads WHERE id=9")

    def idle():
        assert value("SELECT count(*) FROM engine_jobs") == 0 and not list(
            home.glob("*.runs")
        )
        assert source.read_bytes() == source_bytes and media.read_bytes() == b"keep me"

    def snap(name):
        ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).save(out / (name + ".png"))

    def window_id():
        res = sp.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^duckTracker$"],
            check=False,
            capture_output=True,
            text=True,
        )
        ids = res.stdout.split()
        assert len(ids) <= 1
        return ids[0] if ids else None

    with (out / "app.log").open("w") as log:
        app = None

        def launch():
            nonlocal app
            app = sp.Popen(
                [binary, "--profile", profile], env=env, stdout=log, stderr=log
            )
            w = Window(wait(window_id))
            w.shell = True
            time.sleep(0.45)
            return w

        try:
            w = launch()
            snap("01-paused")
            w.click(86, 474)
            idle()
            assert settings() == raw
            w.click(140, 365)
            w.click(83, 444)
            snap("02-review")
            w.click(43, 199)
            assert settings() == raw
            w.click(83, 444)
            w.click(125, 199)
            wait(lambda: json.loads(settings()).get("outputTemplate") == SAFE)
            assert json.loads(settings()) == dict(cfg, outputTemplate=SAFE)
            idle()
            snap("03-saved")
            w.quit(app)
            w = launch()
            snap("04-reopened")
            idle()
            w.click(951, 280)
            snap("05-interrupted")
            w.click(178, 424)
            snap("06-confirm")
            w.click(73, 639)
            idle()
            assert state() == "downloading"
            w.click(178, 424)
            w.click(225, 639)
            wait(lambda: state() == "cancelled")
            idle()
            snap("07-resolved")
            assert db.execute(
                "SELECT id,title,progress,file_path FROM downloads WHERE id=9"
            ).fetchone() == (9, "Electron title", 47, str(media))
            (home / "AAAAAAAAAAA.mode").write_text("hold")
            w.click(190, 450)
            wait(lambda: (home / "AAAAAAAAAAA.ready").exists())
            snap("08-owned")
            (home / "AAAAAAAAAAA.release").touch()
            wait(lambda: state() == "completed")
            time.sleep(0.3)
            snap("09-completed")
            assert value("SELECT public_attempt FROM engine_jobs WHERE row_id=9") > 1
            assert (
                Path(value("SELECT file_path FROM downloads WHERE id=9")).read_bytes()
                == b"synthetic merged fixture"
            )
            assert (
                len((home / "AAAAAAAAAAA.runs").read_text().splitlines()) == 1
                and value("SELECT COUNT(*) FROM downloads") == 2
            )
            assert value("SELECT status FROM downloads WHERE id=2") == "check"
            archive = json.loads(
                value("SELECT original_record FROM import_resolutions WHERE row_id=9")
            )
            assert (
                archive["title"] == "Electron title"
                and archive["progress"] == 47
                and archive["file_path"] == str(media)
            )
            assert (
                source.read_bytes() == source_bytes and media.read_bytes() == b"keep me"
            )
            w.quit(app)
            print(
                "PASS repair -> confirmed save -> quit/relaunch; interrupted -> keep -> mark cancelled -> explicit retry, one child, verified bytes, original settings/row/media preserved"
            )
        except BaseException:
            snap("failure")
            raise
        finally:
            if app and app.poll() is None:
                app.terminate()
                app.wait(timeout=5)
            db.close()


if __name__ == "__main__":
    out = Path(sys.argv[2]).resolve()
    out.mkdir(exist_ok=False)
    with tempfile.TemporaryDirectory() as d:
        exercise(Path(sys.argv[1]).resolve(), out, Path(d))
