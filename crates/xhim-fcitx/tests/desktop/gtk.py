#!/usr/bin/env python3
"""Real GTK 3 widgets; preedit-changed is observed, never synthesized."""
import json
import os
import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk  # noqa: E402


def log(kind, **values):
    print(json.dumps({"event": kind, **values}, ensure_ascii=False), flush=True)


window = Gtk.Window(title="XHIM GTK 3 desktop probe")
window.set_default_size(720, 400)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
window.add(box)
box.pack_start(Gtk.Label(label="Entry / TextView / password — use synthetic test text only"), False, False, 0)
entry = Gtk.Entry()
box.pack_start(entry, False, False, 0)
view = Gtk.TextView()
box.pack_start(view, True, True, 0)
password = Gtk.Entry()
password.set_visibility(False)
password.set_placeholder_text("Password: verify IM bypass visually; content is not logged")
box.pack_start(password, False, False, 0)


def seed(_):
    prefix = "前文🙂𠮷e\u0301生成式"
    entry.set_text(prefix + "后文")
    entry.grab_focus()
    entry.set_position(len(prefix))  # GTK counts Unicode characters here.


button = Gtk.Button(label="Seed Unicode surrounding text in Entry")
button.connect("clicked", seed)
box.pack_start(button, False, False, 0)
entry.connect("preedit-changed", lambda _, text: log("preedit", widget="Entry", text=text))
view.connect("preedit-changed", lambda _, text: log("preedit", widget="TextView", text=text))
entry.connect("changed", lambda w: log("text", widget="Entry", text=w.get_text(),
                                      cursor_chars=w.get_position(), selection=w.get_selection_bounds()))
buffer = view.get_buffer()
buffer.connect("changed", lambda b: log("text", widget="TextView",
    text=b.get_text(b.get_start_iter(), b.get_end_iter(), True)))
log("environment", gtk=f"{Gtk.get_major_version()}.{Gtk.get_minor_version()}.{Gtk.get_micro_version()}",
    display_type=type(Gdk.Display.get_default()).__name__,
    GTK_IM_MODULE=os.getenv("GTK_IM_MODULE"), XDG_SESSION_TYPE=os.getenv("XDG_SESSION_TYPE"))
window.connect("destroy", Gtk.main_quit)
window.show_all()
Gtk.main()
