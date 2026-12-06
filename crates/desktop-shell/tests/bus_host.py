"""Synthetic desktop services for linux_smoke.py, on a private test bus only."""

import json
import os
import sys
from pathlib import Path
import dbus
import dbus.service as svc
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

root = Path(sys.argv[1])
DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
watch = "org.kde.StatusNotifierWatcher"
notify = "org.freedesktop.Notifications"
portal = "org.freedesktop.portal.Desktop"
chooser = "org.freedesktop.portal.FileChooser"
opening = "org.freedesktop.portal.OpenURI"
props = "org.freedesktop.DBus.Properties"
names = [svc.BusName(n, bus) for n in [watch, notify, portal]]


def record(kind, value):
    with (root / "calls").open("a") as f:
        print(json.dumps([kind, value]), file=f, flush=True)


class Watcher(svc.Object):
    @svc.method(watch, in_signature="s", out_signature="")
    def RegisterStatusNotifierItem(self, name):
        record("registered", str(name))

    @svc.method(props, in_signature="ss", out_signature="v")
    def Get(self, iface, prop):
        assert (iface, prop) == (watch, "IsStatusNotifierHostRegistered")
        return dbus.Boolean(not (root / "offline").exists())


class Notifications(svc.Object):
    @svc.method(notify, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, replaces, icon, summary, body, actions, hints, expiry):
        record("notify", [str(x) for x in [app, summary, body]])
        return 1


class Portal(svc.Object):
    @svc.method(props, in_signature="ss", out_signature="v")
    def Get(self, iface, prop):
        return dbus.UInt32(5)

    def result(self, opts, sender, code=0, result=None):
        path = (
            "/org/freedesktop/portal/desktop/request/"
            + sender[1:].replace(".", "_")
            + "/"
            + opts["handle_token"]
        )

        def send():
            signal = dbus.lowlevel.SignalMessage(
                path, "org.freedesktop.portal.Request", "Response"
            )
            signal.set_destination(sender)
            signal.append(
                dbus.UInt32(code),
                dbus.Dictionary(result or {}, signature="sv"),
                signature="ua{sv}",
            )
            bus.send_message(signal)
            return False

        GLib.timeout_add(10, send)
        return dbus.ObjectPath(path)

    @svc.method(
        opening, in_signature="ssa{sv}", out_signature="o", sender_keyword="sender"
    )
    def OpenURI(self, parent, uri, opts, sender=None):
        record("uri", str(uri))
        return self.result(opts, sender)

    @svc.method(
        opening, in_signature="sha{sv}", out_signature="o", sender_keyword="sender"
    )
    def OpenFile(self, parent, file_or_title, opts, sender=None):
        with os.fdopen(file_or_title.take(), "rb") as f:
            record("media", f.read(64).decode())
        return self.result(opts, sender)


# The chooser and opener have different OpenFile signatures on the same object.
class Chooser(svc.Object):
    @svc.method(
        chooser, in_signature="ssa{sv}", out_signature="o", sender_keyword="sender"
    )
    def OpenFile(self, parent, file_or_title, opts, sender=None):
        assert opts["directory"] and not opts["multiple"]
        record("picker", str(file_or_title))
        return self.result(
            opts,
            sender,
            int((root / "cancel").exists()),
            {"uris": dbus.Array([root.as_uri()], signature="s")},
        )


class Combined(Portal, Chooser):
    pass


objs = [
    Watcher(bus, "/StatusNotifierWatcher"),
    Notifications(bus, "/org/freedesktop/Notifications"),
    Combined(bus, "/org/freedesktop/portal/desktop"),
]
(root / "ready").touch()
GLib.MainLoop().run()
