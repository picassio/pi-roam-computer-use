#!/usr/bin/env python3
"""The app the conformance scenarios operate on Linux (scripts/conformance.mjs): GTK 3, one window "Conformance".

    python3 driver-linux/test/fixture.py [title]

Its Windows twin is test/fixture-windows.ps1: the same labels, roles and behaviour, so one list of scenarios runs on both.
It prints "ready" once its window is shown.
"""

import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

title = sys.argv[1] if len(sys.argv) > 1 else "Conformance"
# The app's name to the accessibility and its window class: "conformance", "front".
GLib.set_prgname(title.lower())
GLib.set_application_name(title.lower())


def named(widget, name):
    widget.get_accessible().set_name(name)
    return widget


window = Gtk.Window(title=title)
window.set_default_size(420, 520)
if title == "Front":
    # Red all over: a picture of a window it covers shows none of it.
    css = Gtk.CssProvider()
    css.load_from_data(b"window, window * { background: #ff0000; }")
    Gtk.StyleContext.add_provider_for_screen(window.get_screen(), css, Gtk.STYLE_PROVIDER_PRIORITY_USER)
window.connect("destroy", Gtk.main_quit)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
box.set_border_width(8)
window.add(box)

name = named(Gtk.Entry(), "Name")
secret = named(Gtk.Entry(visibility=False), "Secret")
shout = Gtk.CheckButton(label="Shout")
greet = Gtk.Button(label="Greet")
greeting = Gtk.Label(label="Nobody greeted yet")
colour = named(Gtk.ComboBoxText(), "Colour")
for each in ["Red", "Green", "Blue"]:
    colour.append_text(each)
colour.set_active(0)
again_one = Gtk.Button(label="Again")
again_two = Gtk.Button(label="Again")
off = Gtk.Button(label="Off")
off.set_sensitive(False)
pressed = Gtk.Label(label="Pressed 0")
count = [0]


def on_greet(_):
    words = f"Hello, {name.get_text()}!"
    greeting.set_text(words.upper() if shout.get_active() else words)


def on_again(_):
    count[0] += 1
    pressed.set_text(f"Pressed {count[0]}")


greet.connect("clicked", on_greet)
again_one.connect("clicked", on_again)
again_two.connect("clicked", on_again)

menubar = Gtk.MenuBar()
file_item = Gtk.MenuItem(label="File")
file_menu = Gtk.Menu()
clear_item = Gtk.MenuItem(label="Clear")
clear_item.connect("activate", lambda _: (name.set_text(""), greeting.set_text("Cleared")))
file_menu.append(clear_item)
file_item.set_submenu(file_menu)
menubar.append(file_item)

notes = named(Gtk.TextView(), "Notes")
notes.set_size_request(-1, 60)
rows = Gtk.ListBox()
for at in range(1, 61):
    rows.add(Gtk.Label(label=f"Row {at}"))
scrolled = named(Gtk.ScrolledWindow(), "Rows")
scrolled.set_size_request(-1, 120)
scrolled.add(rows)

for widget in [menubar, name, secret, shout, greet, greeting, colour, again_one, again_two, off, pressed, notes, scrolled]:
    box.pack_start(widget, False, False, 0)

window.show_all()


def ready():
    print("ready", flush=True)
    return False


GLib.idle_add(ready)
Gtk.main()
