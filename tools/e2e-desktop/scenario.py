"""Private namespace entrypoint; never run on a user's display. Product writes only via UI."""

import contextlib
import hashlib
import importlib.metadata
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess as sp
import sys
import time
from pathlib import Path

from native_ui import Window, command
from playwright.sync_api import expect, sync_playwright

HOME = Path("/tmp/home")
PROFILE = HOME / "profile"
CONTROL = HOME / "fixture"
VIDEO, CHECK, DENIED = "DDDDDDDDDDD", "CCCCCCCCCCC", "NNNNNNNNNNN"
URL = "https://www.youtube.com/"
PAYLOAD = b"synthetic merged fixture"
TIMEOUT = 8000
phase = "isolation"


def log(gate, **values):
    print(json.dumps(dict(gate=gate, **values), sort_keys=True), flush=True)


def stage(name):
    global phase
    phase = name


def wait(probe, tick=time.sleep):
    end = time.monotonic() + TIMEOUT / 1000
    while time.monotonic() < end:
        if value := probe():
            return value
        tick(0.04)
    raise TimeoutError(phase)


@contextlib.contextmanager
def process(cmd):
    with sp.Popen(cmd, stdout=sp.DEVNULL, stderr=sp.DEVNULL) as p:
        try:
            yield p
        finally:
            p.terminate()
            try:
                p.wait(timeout=4)
            except sp.TimeoutExpired:
                p.kill()
                p.wait(timeout=3)


def capture_frames(ctx, worker_url):
    # A read-only CDP observer. Ignore outgoing frames, handshake headers, URLs and all
    # frame bodies except the safe public state projection for the synthetic test ID.
    session = ctx.new_cdp_session(ctx.pages[0])
    frames = []
    target = next(
        t
        for t in session.send("Target.getTargets")["targetInfos"]
        if t["url"] == worker_url
    )
    sid = session.send(
        "Target.attachToTarget", {"targetId": target["targetId"], "flatten": False}
    )["sessionId"]

    def packet(e):
        if e["sessionId"] != sid:
            return
        msg = json.loads(e["message"])
        if msg.get("method") == "Network.webSocketFrameReceived":
            f = msg["params"]["response"]
            if f["opcode"] == 1:
                obj = json.loads(f["payloadData"])
                if (
                    obj.get("type") == "download-status"
                    and obj["payload"]["urlId"] == VIDEO
                ):
                    t = obj["payload"]
                    frames.append(
                        [t[k] for k in ("attempt", "revision", "status", "percent")]
                    )

    session.on("Target.receivedMessageFromTarget", packet)
    session.send(
        "Target.sendMessageToTarget",
        {
            "sessionId": sid,
            "message": json.dumps({"id": 1, "method": "Network.enable"}),
        },
    )
    return frames, session, sid


def scenario(ctx, app):
    ctx.set_default_timeout(TIMEOUT)
    expect.set_options(timeout=TIMEOUT)
    worker = next(iter(ctx.service_workers), None) or ctx.wait_for_event(
        "serviceworker"
    )
    origin, script = worker.url.rsplit("/js/", 1)
    assert script == "background.js"
    ext = origin.removeprefix("chrome-extension://")
    assert re.fullmatch("[a-p]{32}", ext)
    opts = ctx.new_page()
    opts.goto(origin + "/options.html")
    expect(opts.locator("code")).to_have_text(ext)
    frames, observer, sid = capture_frames(ctx, worker.url)

    def window_id():
        assert app.poll() is None
        ids = sp.run(
            [
                "xdotool",
                "search",
                "--onlyvisible",
                "--pid",
                str(app.pid),
                "--name",
                "^duckTracker$",
            ],
            check=False,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        return ids[0] if len(ids) == 1 else None

    win = Window(wait(window_id))
    time.sleep(0.4)
    with Path(f"/proc/{app.pid}/exe").open("rb") as f:
        assert hashlib.file_digest(f, "sha256").hexdigest() == os.environ["BIN_SHA"]
    stage("native listener configuration")
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    win.configure(ext, port)
    db = sqlite3.connect((PROFILE / "history.sqlite3").as_uri() + "?mode=ro", uri=True)

    def scalar(sql, *params):
        return db.execute(sql, params).fetchone()[0]

    wait(
        lambda: (
            scalar("select count(*) from bridge_config where extension_id=?", ext) == 1
        )
    )
    cfg = json.loads(scalar("select value from settings where key='app_settings'"))
    assert cfg["httpPort"] == cfg["wsPort"] == port
    dest = Path(cfg["downloadPath"]).resolve()
    assert dest.is_relative_to(HOME)
    stage("pair via native approval / options")
    base = f"http://127.0.0.1:{port}"
    opts.get_by_label("Desktop endpoint").fill(base)
    opts.get_by_label("One-time pairing code").fill(win.approve())
    opts.get_by_role("button", name="Pair", exact=True).click()
    expect(opts.get_by_role("status")).to_have_text("Paired with " + base)
    log("paired", extension_id=ext, port=port)
    stage("check-only toolbar mark")
    html = (
        '<!doctype html><style>ytd-rich-item-renderer{display:block;position:relative;height:100px;width:700px}</style><ytd-app><div id="content"><ytd-page-manager id="page-manager">'
        + "".join(
            f'<ytd-rich-item-renderer><ytd-thumbnail><a id="thumbnail" href="/watch?v={k}&amp;list=PL-context">{k}</a></ytd-thumbnail></ytd-rich-item-renderer>'
            for k in (CHECK, VIDEO, DENIED)
        )
        + "</ytd-page-manager></div></ytd-app>"
    )
    page = ctx.new_page()
    page.route(URL + "**", lambda r: r.fulfill(content_type="text/html", body=html))
    page.goto(URL)
    bar = lambda key: page.locator(".url-" + key)
    saved = lambda key: bar(key).locator(".save-history-btn")
    status = bar(VIDEO).get_by_role("status")
    button = bar(VIDEO).locator(".download-btn")
    saved(CHECK).click()
    expect(saved(CHECK)).to_have_class(re.compile(r"\bsaved\b"))

    def check_only():
        return (
            db.execute(
                "select d.status,d.file_path,e.row_id from downloads d left join engine_jobs e on d.id=e.row_id where d.url_id=?",
                (CHECK,),
            ).fetchall()
            == [("check", None, None)]
            and not (CONTROL / (CHECK + ".runs")).exists()
        )

    assert check_only()
    log("check-only", jobs=0, status="check")

    def job():
        return db.execute(
            "select d.id,e.public_attempt,e.revision,d.status,d.progress,d.file_path,d.file_size from downloads d join engine_jobs e on d.id=e.row_id where url_id=?",
            (VIDEO,),
        ).fetchone()

    def runs():
        return [
            json.loads(l)
            for l in (CONTROL / (VIDEO + ".runs")).read_text().splitlines()
        ]

    stage("real extension download")
    (CONTROL / (VIDEO + ".mode")).write_text("hold")
    button.click()
    expect(status).to_have_text("downloading")
    expect(saved(VIDEO)).not_to_have_class(re.compile(r"\bsaved\b"))
    before = wait(
        lambda: r if (r := job()) and r[3] == "downloading" and 0 < r[4] < 100 else None
    )
    pid = int((CONTROL / (VIDEO + ".ready")).read_text())
    os.kill(pid, 0)
    assert (
        before[5:] == (None, 0)
        and len(runs()) == 1
        and runs()[0][-1] == URL + "watch?v=" + VIDEO
    )
    expect(bar(VIDEO).locator(".progress-bar")).to_have_attribute(
        "style", re.compile(rf"width: {int(before[4])}%")
    )
    pump = lambda seconds: opts.wait_for_timeout(seconds * 1000)
    wait(
        lambda: any(
            f == [before[1], before[2], "downloading", before[4]] for f in frames
        ),
        pump,
    )
    assert any(f[0] == before[1] and f[2:] == ["queued", 0] for f in frames)
    assert all(
        f[0] == before[1]
        and f[2] in ("queued", "pending", "downloading")
        and f[3] < 100
        for f in frames
    )
    log(
        "extension-start",
        status=before[3],
        row=before[0],
        attempt=before[1],
        revision=before[2],
        percent=before[4],
        child_runs=1,
        frames=frames,
    )
    stage("desktop duplicate receipt")
    win.duplicate("https://youtu.be/" + VIDEO)
    pattern = re.compile(
        rf"request receipt:\s*{VIDEO}\s*[^\w]*\s*downloading at revision {before[2]}\s*\(attempt {before[1]}\)",
        re.IGNORECASE,
    )
    wait(lambda: pattern.search(win.receipt_line()))
    assert job() == before and len(runs()) == 1
    os.kill(pid, 0)
    log(
        "native-duplicate",
        row=before[0],
        attempt=before[1],
        revision=before[2],
        child_runs=1,
    )
    recover = os.environ["COMPLETION"] == "recover"
    version = {}
    if recover:
        stage("suspend extension before completion")
        observer.send("Target.detachFromTarget", {"sessionId": sid})
        observer.detach()
        cdp = ctx.new_cdp_session(opts)

        def versions(ev):
            for v in ev["versions"]:
                if v["scriptURL"] == worker.url:
                    version.update(v)

        cdp.on("ServiceWorker.workerVersionUpdated", versions)
        cdp.send("ServiceWorker.enable")
        wait(lambda: version.get("runningStatus") == "running", pump)
        cdp.send("ServiceWorker.stopWorker", {"versionId": version["versionId"]})
        wait(lambda: version.get("runningStatus") == "stopped", pump)
    stage("release child and verify durable artifact")
    (CONTROL / (VIDEO + ".release")).touch()
    end = wait(lambda: r if (r := job()) and r[3] == "completed" else None, pump)
    assert end[:2] == before[:2] and end[2] > before[2] and end[4] == 100
    artifact = Path(end[5]).resolve(strict=True)
    assert (
        artifact.is_relative_to(dest)
        and artifact.read_bytes() == PAYLOAD
        and artifact.stat().st_size == end[6] == len(PAYLOAD)
    )
    if recover:
        assert version.get("runningStatus") == "stopped"
        expect(status).to_have_text("downloading")
        expect(saved(VIDEO)).not_to_have_class(re.compile(r"\bsaved\b"))
        stage("worker wake and reconcile")
        opts.evaluate("chrome.runtime.sendMessage({action:'wake'}).catch(()=>{})")
        wait(lambda: version.get("runningStatus") == "running", pump)
    else:
        stage("live terminal frame")
        wait(lambda: [end[1], end[2], "completed", 100] in frames, pump)
        log("terminal-frame", frame=[end[1], end[2], "completed", 100])
    expect(status).to_have_text("completed")
    expect(saved(VIDEO)).to_have_class(re.compile(r"\bsaved\b"))
    assert sorted(
        opts.evaluate(
            "(async()=> (await chrome.storage.local.get('history')).history.data)()"
        )
    ) == sorted([CHECK, VIDEO])
    log(
        "worker-recovered" if recover else "live-completed",
        toolbar="completed",
        row=end[0],
        attempt=end[1],
        revision=end[2],
        progress=end[4],
        artifact_bytes=end[6],
        artifact_sha256=hashlib.sha256(artifact.read_bytes()).hexdigest(),
    )
    stage("desktop revocation")
    win.revoke()
    # Projecting only presence: never fetch a credential to the driver. Removal is the
    # worker's response to failed authenticated reconnect after the native revocation.
    opts.wait_for_function(
        "async()=>!(await chrome.storage.session.get('bridge')).bridge"
    )
    bar(DENIED).get_by_role("button", name="Download video").click()
    expect(bar(DENIED).get_by_role("status")).to_contain_text("Desktop unavailable")
    assert (
        job() == end
        and check_only()
        and scalar("select count(*) from downloads") == 2
        and scalar("select count(*) from engine_jobs") == 1
    )
    assert (
        scalar("select count(*) from downloads where url_id=?", DENIED) == 0
        and sorted(p.name for p in CONTROL.glob("*.runs")) == [VIDEO + ".runs"]
        and len(runs()) == 1
    )
    assert app.poll() is None
    db.close()
    log("revoked-write-denied", rows=2, jobs=1, child_runs=1, denied_rows=0)
    stage("graceful desktop quit")
    win.quit(app)
    with contextlib.closing(
        sqlite3.connect((PROFILE / "history.sqlite3").as_uri() + "?mode=ro", uri=True)
    ) as persisted:
        assert persisted.execute("pragma quick_check").fetchall() == [("ok",)]
        assert persisted.execute(
            "select status,file_path,file_size from downloads where url_id=?", (VIDEO,)
        ).fetchall() == [("completed", str(artifact), len(PAYLOAD))]
    assert artifact.read_bytes() == PAYLOAD
    log(
        "post-quit",
        desktop_exit=app.returncode,
        sqlite="ok",
        persisted_artifact_bytes=artifact.stat().st_size,
    )


def main():
    assert (
        __debug__
        and socket.if_nameindex() == [(1, "lo")]
        and HOME == Path.home()
        and not PROFILE.exists()
    )
    os.chmod("/tmp/runtime", 0o700)
    CONTROL.mkdir()
    tool = CONTROL / "yt-dlp"
    shutil.copyfile("/inputs/fake_yt_dlp.py", tool)
    tool.chmod(0o700)
    Path("/tmp/.X11-unix").mkdir(mode=0o1777)
    os.chmod("/tmp/.X11-unix", 0o1777)
    with process(
        ["Xvfb", ":99", "-screen", "0", "1152x800x24", "-nolisten", "tcp", "-noreset"]
    ) as x:
        stage("private Xvfb startup")

        def display():
            assert x.poll() is None
            return (
                sp.run(
                    ["xdpyinfo"], check=False, stdout=sp.DEVNULL, stderr=sp.DEVNULL
                ).returncode
                == 0
            )

        wait(display)
        with (
            process(["/app/ducktracker", "--profile", PROFILE]) as app,
            sync_playwright() as pw,
        ):
            stage("Chrome startup")
            ctx = pw.chromium.launch_persistent_context(
                str(HOME / "chromium"),
                executable_path=os.environ["CHROME"],
                headless=True,
                args=[
                    "--load-extension=/extension",
                    "--disable-extensions-except=/extension",
                    "--disable-background-networking",
                ],
                timeout=TIMEOUT,
            )
            try:
                log(
                    "runtime",
                    chrome=command(os.environ["CHROME"], "--version"),
                    playwright=importlib.metadata.version("playwright"),
                    network="private-loopback",
                    binary_sha256=os.environ["BIN_SHA"],
                )
                scenario(ctx, app)
            finally:
                ctx.close()
    shutil.rmtree(PROFILE)
    shutil.rmtree(HOME / "chromium")
    assert not PROFILE.exists() and not (HOME / "chromium").exists()
    log("PASS", profiles_removed=True)


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:  # noqa: BLE001 - never emit credential-bearing exception text
        import traceback

        stack = traceback.extract_tb(exc.__traceback__)
        log(
            "FAIL",
            stage=phase,
            error=type(exc).__name__,
            line=[
                f.lineno
                for f in stack
                if f.filename.endswith(("scenario.py", "native_ui.py"))
            ],
            detail=(
                str(exc)[:1200]
                if phase in ("Chrome startup", "private Xvfb startup")
                else None
            ),
        )
        sys.exit(1)
