#!/usr/bin/env python3
"""A stand-in screen saver on the session bus (org.freedesktop.ScreenSaver), for the Linux driver's locked screen: it says
it is active after a line "lock" on its input, and not after "unlock". Prints "ready" once it has its name.
"""

import sys

from gi.repository import Gio, GLib

XML = """<node><interface name="org.freedesktop.ScreenSaver">
<method name="GetActive"><arg type="b" direction="out"/></method>
</interface></node>"""
active = [False]


def called(connection, sender, path, interface, method, parameters, invocation):
    if method == "GetActive":
        invocation.return_value(GLib.Variant("(b)", (active[0],)))


def on_bus(connection, name):
    info = Gio.DBusNodeInfo.new_for_xml(XML)
    connection.register_object("/org/freedesktop/ScreenSaver", info.interfaces[0], called, None, None)


def on_name(connection, name):
    print("ready", flush=True)


def heard(channel, condition):
    line = sys.stdin.readline()
    if not line:
        loop.quit()
        return False
    active[0] = line.strip() == "lock"
    print("locked" if active[0] else "unlocked", flush=True)
    return True


Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.ScreenSaver", Gio.BusNameOwnerFlags.NONE, on_bus, on_name, None)
GLib.io_add_watch(GLib.IOChannel.unix_new(sys.stdin.fileno()), GLib.IO_IN | GLib.IO_HUP, heard)
loop = GLib.MainLoop()
loop.run()
