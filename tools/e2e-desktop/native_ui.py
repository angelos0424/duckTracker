"""Only layout-dependent part of this test. Pixels relative to the English 1024x720 window."""

import io
import os
import re
import subprocess as sp
import time

from PIL import ImageGrab
from Xlib import X, display, protocol


def command(*cmd):
    return sp.check_output(cmd, timeout=3, stderr=sp.DEVNULL, text=True).strip()


class Window:
    def __init__(self, wid):
        self.wid = wid
        command("xdotool", "windowfocus", "--sync", wid)

    def click(self, x, y):
        command(
            "xdotool",
            "mousemove",
            "--window",
            self.wid,
            str(x),
            str(y),
            "sleep",
            "0.09",
            "click",
            "1",
        )
        time.sleep(0.12)

    def field(self, point, value):
        self.click(*point)
        command("xdotool", "key", "--clearmodifiers", "ctrl+a")
        command("xdotool", "type", "--delay", "10", "--clearmodifiers", value)

    def configure(self, ext_id, port):
        self.click(955, 32)
        # Detect the settings generation from ordinary pre-pair text. A changed
        # layout fails downstream (persisted config, real receipt), never skips a gate.
        self.shell = "language" in self.text((12, 109, 108, 148)).lower()
        self.field((300, 412 if self.shell else 377), ext_id)
        self.field((174, 452 if self.shell else 414), str(port))
        self.click(82, 685 if self.shell else 453)
        if self.shell:
            self.click(125, 204)  # Apply settings confirmation

    def approve(self):
        self.click(315 if self.shell else 354, 482)
        self.click(64, 523)
        code = command("xclip", "-selection", "clipboard", "-o")
        if not re.fullmatch("[a-f0-9]{64}", code):
            raise ValueError("Desktop Copy code did not yield a pairing code")
        self.click(860, 32)  # Leave Settings before reading any screen region.
        return code

    def duplicate(self, short_url):
        if self.shell:
            self.click(88, 115)  # Add download
        self.field((300, 115), short_url)
        self.click(960, 115)

    def receipt_line(self):
        # Only this notice band on Downloads, never the pairing form/clipboard.
        return self.text((12, 64, 1016, 94))

    @staticmethod
    def text(box):
        im = ImageGrab.grab(bbox=box, xdisplay=os.environ["DISPLAY"]).convert("L")
        buf = io.BytesIO()
        im.resize((im.width * 2, im.height * 2)).save(buf, format="PNG")
        return (
            sp.check_output(
                ["tesseract", "stdin", "stdout", "--psm", "7"],
                input=buf.getvalue(),
                stderr=sp.DEVNULL,
                timeout=3,
            )
            .decode()
            .strip()
        )

    def revoke(self):
        self.click(955, 32)
        self.click(429 if self.shell else 479, 482)
        self.click(860, 32)

    def quit(self, app):
        # No window manager in Xvfb: send its standard close request, not XKillClient.
        d = display.Display()
        try:
            w = d.create_resource_object("window", int(self.wid))
            w.send_event(
                protocol.event.ClientMessage(
                    window=w,
                    client_type=d.intern_atom("WM_PROTOCOLS"),
                    data=(
                        32,
                        [d.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0],
                    ),
                )
            )
            d.sync()
        finally:
            d.close()
        if self.shell:
            until = time.monotonic() + 8
            while "quit ducktracker" not in self.text((12, 64, 465, 107)).lower():
                if time.monotonic() >= until:
                    raise TimeoutError("Quit confirmation not shown")
            self.click(183, 165)
        assert app.wait(timeout=8) == 0
