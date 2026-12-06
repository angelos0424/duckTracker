#!/usr/bin/python3
"""Opt-in: requires an empty disposable X11 display. Creates its own session bus."""

import json, os, re, signal, subprocess as sp, sys, tempfile, time
from pathlib import Path
import dbus


def wait(fn, seconds=6):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        v = fn()
        if v:
            return v
        time.sleep(0.04)
    raise AssertionError(f"timed out: {fn}")


def keypress(xid, key):
    # Xvfb has no WM; direct input is only permitted on this disposable display.
    from ctypes import CDLL, c_char_p, c_void_p, c_ulong, c_uint, c_int

    x, xt = CDLL("libX11.so.6"), CDLL("libXtst.so.6")
    x.XOpenDisplay.argtypes = [c_char_p]
    x.XOpenDisplay.restype = c_void_p
    x.XSetInputFocus.argtypes = [c_void_p, c_ulong, c_int, c_ulong]
    x.XKeysymToKeycode.argtypes = [c_void_p, c_ulong]
    x.XKeysymToKeycode.restype = c_uint
    xt.XTestFakeKeyEvent.argtypes = [c_void_p, c_uint, c_int, c_ulong]
    x.XSync.argtypes = [c_void_p, c_int]
    x.XCloseDisplay.argtypes = [c_void_p]
    d = x.XOpenDisplay(None)
    assert d
    try:
        x.XSetInputFocus(d, int(xid, 16), 2, 0)
        code = x.XKeysymToKeycode(d, ord(key))
        assert code
        for pressed in (1, 0):
            assert xt.XTestFakeKeyEvent(d, code, pressed, 0)
        x.XSync(d, 0)
    finally:
        x.XCloseDisplay(d)


def run(binary, root):
    assert os.environ.get("DUCKTRACKER_DISPOSABLE_X11") == "1", (
        "only run on a disposable test display"
    )
    env = dict(
        os.environ,
        HOME=str(root),
        XDG_CONFIG_HOME=str(root / "config"),
        XDG_DATA_HOME=str(root / "data"),
        XDG_RUNTIME_DIR=str(root),
        WINIT_UNIX_BACKEND="x11",
    )
    env.pop("WAYLAND_DISPLAY", None)
    name = "duckTracker native services"

    def tree():
        return sp.check_output(["xwininfo", "-root", "-tree"], env=env, text=True)

    assert name not in tree()

    def win():
        matches = re.findall(r'(0x[\da-f]+) "' + name, tree())
        assert len(matches) <= 1, "duplicate window"
        return matches[0] if matches else None

    def mapped(id):
        return "Map State: IsViewable" in sp.check_output(
            ["xwininfo", "-id", id], env=env, text=True
        )

    def calls(kind):
        return (
            [
                val
                for k, val in (
                    json.loads(l) for l in (root / "calls").read_text().splitlines()
                )
                if k == kind
            ]
            if (root / "calls").exists()
            else []
        )

    def cli(*args, ok=True):
        r = sp.run([binary, *args], env=env, timeout=10, text=True, capture_output=True)
        assert (r.returncode == 0) == ok, (args, r.stderr)
        return r.stdout.strip()

    host = sp.Popen(
        [sys.executable, str(Path(__file__).with_name("bus_host.py")), str(root)],
        env=env,
        start_new_session=True,
    )
    primary = None
    try:
        wait(lambda: (root / "ready").exists())
        bus = dbus.SessionBus()
        profile = root / "profile"
        primary = sp.Popen(
            [binary, "desktop", profile], env=env, start_new_session=True
        )
        wait(lambda: calls("registered"))
        id = wait(win)
        wait(lambda: mapped(id))

        def menu(action):
            item = calls("registered")[-1]
            p = dbus.Interface(
                bus.get_object(item, "/MenuBar"), "com.canonical.dbusmenu"
            )
            _, layout = p.GetLayout(0, -1, [])
            entries = {str(row[1]["label"]): int(row[0]) for row in layout[2]}
            assert set(entries) == {"Show", "Hide", "Restart", "Quit"}
            p.Event(
                entries[action],
                "clicked",
                dbus.Int32(0, variant_level=1),
                dbus.UInt32(0),
            )

        menu("Hide")
        wait(lambda: not mapped(id))
        menu("Show")
        wait(lambda: mapped(id))
        menu("Hide")
        wait(lambda: not mapped(id))
        # Observe the EWMH focus request for this exact window, not just an IPC receipt.
        with (root / "focus-events").open("w") as log:
            listener = sp.Popen(
                [
                    "stdbuf",
                    "-oL",
                    "xev",
                    "-root",
                    "-event",
                    "substructure",
                    "-event",
                    "property",
                ],
                env=env,
                stdout=log,
                stderr=sp.DEVNULL,
            )
            try:
                # Observe a property event after subscription before sending activation.
                def subscribed():
                    sp.run(
                        [
                            "xprop",
                            "-root",
                            "-f",
                            "_DUCK_TEST_READY",
                            "8s",
                            "-set",
                            "_DUCK_TEST_READY",
                            "ready",
                        ],
                        env=env,
                        check=True,
                    )
                    return "_DUCK_TEST_READY" in (root / "focus-events").read_text()

                wait(subscribed)
                before = (root / "focus-events").stat().st_size
                assert cli("desktop", profile) == "primary handled activation"
                wait(lambda: mapped(id))
                assert win() == id
                wait(
                    lambda: re.search(
                        r"window "
                        + re.escape(id)
                        + r",\s+message_type .*\(_NET_ACTIVE_WINDOW\)",
                        (root / "focus-events").read_text()[before:],
                    )
                )
            except Exception:
                print((root / "focus-events").read_text()[-5000:], flush=True)
                raise
            finally:
                listener.terminate()
                listener.wait(timeout=4)
        print(
            "PASS tray registration/menu, hide/show, second-process restore and focus request for same X11 window",
            flush=True,
        )
        assert cli("notify", "off", "failed") == "suppressed" and calls("notify") == []
        for kind in ["completed", "failed"]:
            assert cli("notify", "on", kind) == "submitted"
        assert calls("notify") == [
            ["duckTracker", "duckTracker", "Download completed."],
            [
                "duckTracker",
                "duckTracker",
                "Download failed. See Downloads for details.",
            ],
        ]
        assert (
            cli("notify", "off", "completed") == "suppressed"
            and len(calls("notify")) == 2
        )
        cli("open-source", "https://youtu.be/abcdefghijk?fixture=private")
        cli("open-source", "file:///etc/passwd", ok=False)
        assert calls("uri") == ["https://www.youtube.com/watch?v=abcdefghijk"]
        f = root / "sample file.mp4"
        f.write_bytes(b"synthetic media descriptor")
        cli("open-media", root, f)
        cli("open-media", profile, f, ok=False)
        assert calls("media") == ["synthetic media descriptor"]
        assert cli("pick-folder") == str(root)
        (root / "cancel").touch()
        assert cli("pick-folder") == "cancelled"
        assert len(calls("picker")) == 2
        print(
            "PASS terminal notification toggle and fixed payloads, canonical URL, media fd, folder selection/cancel",
            flush=True,
        )
        menu("Restart")
        assert primary.wait(timeout=6) == 0
        wait(lambda: len(calls("registered")) == 2)
        id = wait(win)
        wait(lambda: mapped(id))
        assert cli("desktop", profile) == "primary handled activation"
        menu("Quit")
        wait(lambda: not win())
        print("PASS restart acquires profile, quit removes window", flush=True)
        primary = sp.Popen(
            [binary, "desktop", profile], env=env, start_new_session=True
        )
        wait(lambda: len(calls("registered")) == 3)
        id = wait(win)
        menu("Hide")
        wait(lambda: not mapped(id))
        (root / "offline").touch()
        wait(lambda: mapped(id))
        print("PASS disappearing tray host restores hidden window", flush=True)
        primary.kill()
        primary.wait(timeout=4)
        primary = sp.Popen(
            [binary, "desktop", profile], env=env, start_new_session=True
        )
        wait(lambda: len(calls("registered")) == 4)
        id = wait(win)
        wait(lambda: mapped(id))
        assert cli("desktop", profile) == "primary handled activation"
        keypress(id, "h")
        keypress(id, "q")
        assert primary.wait(timeout=4) == 0
        wait(lambda: not win())
        print(
            "PASS crash recovery; no-tray H then Q keys keep window reachable and exit",
            flush=True,
        )
    finally:
        for p in [primary, host]:
            if p:
                try:
                    os.killpg(p.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                p.wait(timeout=5)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        sys.exit(
            sp.call(
                [
                    "dbus-run-session",
                    "--",
                    sys.executable,
                    __file__,
                    "--private",
                    sys.argv[1],
                ]
            )
        )
    assert sys.argv[1] == "--private"
    with tempfile.TemporaryDirectory(prefix="desktop-smoke-") as tempdir:
        run(str(Path(sys.argv[2]).resolve()), Path(tempdir))
