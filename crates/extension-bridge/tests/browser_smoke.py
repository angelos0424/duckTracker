"""Real MV3 extension, temporary profile, intercepted synthetic page, stdin-only fake backend."""

import argparse
import re
from pathlib import Path
import subprocess
import tempfile
from playwright.sync_api import sync_playwright, expect

HTML = """<!doctype html><ytd-app><div id="content"><ytd-page-manager id="page-manager">
<ytd-rich-item-renderer><ytd-thumbnail><a id="thumbnail" href="/watch?v=sample">Synthetic video</a>
</ytd-thumbnail></ytd-rich-item-renderer></ytd-page-manager></div></ytd-app>"""


def run(chrome, extension, fixture):
    with tempfile.TemporaryDirectory() as profile, sync_playwright() as p:
        ctx = p.chromium.launch_persistent_context(
            profile,
            executable_path=chrome,
            headless=True,
            args=[
                f"--disable-extensions-except={extension}",
                f"--load-extension={extension}",
                "--disable-background-networking",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            ],
        )
        try:
            ctx.set_default_timeout(8000)
            worker = next(iter(ctx.service_workers), None) or ctx.wait_for_event(
                "serviceworker"
            )
            origin = worker.url.split("/js/")[0]
            with subprocess.Popen(
                [fixture, origin.split("://")[1]],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            ) as desktop:
                try:
                    assert desktop.stdout and desktop.stdin
                    base = desktop.stdout.readline().strip()
                    assert base.startswith("http://127.0.0.1:")

                    def cmd(s):
                        desktop.stdin.write(s + "\n")
                        desktop.stdin.flush()
                        return desktop.stdout.readline().strip()

                    assert cmd("check desktop") == "Some(())"
                    opts = ctx.new_page()
                    opts.goto(origin + "/options.html")
                    opts.evaluate(
                        "chrome.storage.local.set({history:{data:Array.from({length:135},(_,i)=>'browser'+i)}})"
                    )
                    opts.get_by_label("Desktop endpoint").fill(base)
                    opts.get_by_label("One-time pairing code").fill(cmd("approve"))
                    opts.get_by_role("button", name="Pair", exact=True).click()
                    expect(opts.get_by_role("status")).to_have_text(
                        "Paired with " + base
                    )
                    opts.wait_for_function(
                        "async()=> (await chrome.storage.local.get('history')).history.data.includes('desktop')"
                    )
                    # Read the final page back through the UI-owned storage. No secrets leave Chrome.
                    assert (
                        opts.evaluate(
                            "(async()=> (await chrome.storage.local.get('history')).history.data.length)()"
                        )
                        == 136
                    )
                    assert cmd("count-checks") == "136"
                    page = ctx.new_page()
                    page.route(
                        "https://www.youtube.com/**",
                        lambda r: r.fulfill(content_type="text/html", body=HTML),
                    )
                    page.goto("https://www.youtube.com/")
                    bar = page.locator(".video-toolbar")
                    expect(bar).to_be_visible()
                    status = bar.get_by_role("status")
                    button = bar.locator(".download-btn")
                    page.on("dialog", lambda d: d.accept())
                    button.click()
                    expect(status).to_have_text("pending")
                    expect(bar.locator(".save-history-btn")).not_to_have_class(
                        re.compile("saved")
                    )
                    # Terminate just this disposable profile's service-worker target. Advance
                    # the adapter while disconnected, then wake via a real extension event.
                    cdp = ctx.new_cdp_session(opts)
                    versions = {}

                    def seen(ev):
                        for v in ev["versions"]:
                            if v["scriptURL"] == worker.url:
                                versions.update(v)

                    cdp.on("ServiceWorker.workerVersionUpdated", seen)
                    cdp.send("ServiceWorker.enable")
                    for _ in range(100):
                        if versions.get("runningStatus") == "running":
                            break
                        opts.wait_for_timeout(30)
                    assert versions.get("runningStatus") == "running"
                    cdp.send(
                        "ServiceWorker.stopWorker", {"versionId": versions["versionId"]}
                    )
                    for _ in range(100):
                        if versions.get("runningStatus") == "stopped":
                            break
                        opts.wait_for_timeout(30)
                    assert versions.get("runningStatus") == "stopped"
                    assert cmd("progress sample 1") == "ok"
                    opts.evaluate(
                        "chrome.runtime.sendMessage({action:'wake'}).catch(()=>{})"
                    )
                    expect(status).to_have_text("downloading")
                    expect(bar.locator(".save-history-btn")).not_to_have_class(
                        re.compile("saved")
                    )
                    button.click()
                    expect(status).to_have_text("cancelled")
                    button.click()
                    expect(status).to_have_text("pending")
                    assert cmd("complete sample 1") == "rejected"
                    assert cmd("fail sample 2") == "ok"
                    expect(status).to_have_text("Synthetic output missing")
                    button.click()
                    expect(status).to_have_text("pending")
                    assert cmd("complete sample 3") == "ok"
                    expect(status).to_have_text("completed")
                    expect(bar.locator(".save-history-btn")).to_have_class(
                        re.compile("saved")
                    )
                    assert (
                        opts.evaluate(
                            "(async()=> (await chrome.storage.local.get('history')).history.data.filter(x=>x==='sample').length)()"
                        )
                        == 1
                    )
                    opts.get_by_role("button", name="Disconnect").click()
                    expect(opts.get_by_role("status")).to_have_text("Disconnected")
                    button.click()
                    expect(status).to_contain_text("Desktop unavailable")
                    print(
                        "PASS: MV3 options pairing, paged sync, toolbar start, worker stop/wake and state recovery, WS progress, stop/retry, stale attempt, failure and actual terminal event, disconnect"
                    )
                finally:
                    desktop.stdin.close()
                    desktop.wait(timeout=5)
        finally:
            ctx.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--chrome", required=True)
    parser.add_argument("--extension", type=Path, required=True)
    parser.add_argument("--fixture", required=True)
    args = parser.parse_args()
    run(args.chrome, args.extension.resolve(), args.fixture)
