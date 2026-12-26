#!/bin/sh
# Installs the package and uses it on a virtual screen: opens an archive and takes a picture, then
# extracts and compresses the way the file managers' menus do.
set -eu
cd "$(dirname "$0")/.."
sudo apt-get install -y --install-recommends ./dist/*.deb desktop-file-utils >/dev/null
desktop-file-validate /usr/share/applications/io.github.d-lundy.boomzip.desktop
# The menu in Nautilus, with what the package recommends: both entries for a ZIP, one for other files.
# Then clicks on one, with a program that notes what it got in place of boomzip.
/usr/bin/python3 - <<'END'
import os
import sys
import tempfile
import time

import gi

gi.require_version("Nautilus", "4.0")
from gi.repository import Gio, GLib

sys.path.insert(0, "/usr/share/nautilus-python/extensions")
sys.dont_write_bytecode = True
import boomzip

menu = boomzip.BoomzipMenu()


class File:
    def __init__(self, kind):
        self.kind = kind

    def get_location(self):
        return Gio.File.new_for_path("/tmp/a b")

    def get_mime_type(self):
        return self.kind


def labels(kind):
    return [item.props.label for item in menu.get_file_items([File(kind)])]


assert labels("application/zip") == ["Extract with boomzip", "Compress with boomzip"]
assert labels("text/plain") == ["Compress with boomzip"]

folder = tempfile.mkdtemp()
with open(f"{folder}/boomzip", "w") as file:
    file.write(f'#!/bin/sh\nprintf "%s\\n" "$@" >{folder}/got\n')
os.chmod(f"{folder}/boomzip", 0o755)
os.environ["PATH"] = f"{folder}:{os.environ['PATH']}"
menu.get_file_items([File("application/zip")])[0].emit("activate")


def children():
    with open(f"/proc/self/task/{os.getpid()}/children") as file:
        return file.read().split()


end = time.monotonic() + 10
while (children() or not os.path.exists(f"{folder}/got")) and time.monotonic() < end:
    GLib.MainContext.default().iteration(False)
    time.sleep(0.01)
with open(f"{folder}/got") as file:
    assert file.read() == "--extract\n/tmp/a b\n"
assert not children(), "a dead process is left"
END
# Remembered passwords, with a real keyring of its own.
sudo apt-get install -y gnome-keyring dbus-x11 >/dev/null
XDG_DATA_HOME=$(mktemp -d) dbus-run-session -- sh -ec '
	echo test | gnome-keyring-daemon --unlock --components=secrets >/dev/null
	cargo test --locked --features app-tests --lib --bins the_keyring_keeps -- --ignored' | tee /tmp/keyring.txt
grep -q "the_keyring_keeps_a_password ... ok" /tmp/keyring.txt
if ldd /usr/bin/boomzip | grep "not found"; then exit 1; fi
# UnRAR throws when a file is damaged. The package is linked in its own way, so this could end it.
boomzip test tests/samples/solid.rar
head -c 200 tests/samples/filter_e8.rar >/tmp/cut.rar
if boomzip test /tmp/cut.rar 2>/tmp/cut.txt; then exit 1; fi
grep "is damaged" /tmp/cut.txt
mkdir -p shots
boomzip zip shots/sample.zip src README.md
ls -l /usr/bin/boomzip dist >shots/size.txt
export WAYLAND_DISPLAY= XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp}"
cat >/tmp/session.sh <<'END'
set -eu
boomzip shots/sample.zip 2>shots/log.txt &
app=$!
# One color only would mean that nothing was drawn. The time tells a slow start from none.
start=$(date +%s%N)
until import -window root shots/list.png && test "$(identify -format %k shots/list.png)" -gt 20; do
	waited=$((($(date +%s%N) - start) / 1000000))
	if test $waited -gt 30000; then echo "nothing was drawn"; exit 1; fi
	sleep 0.2
done
echo "drawn after $((($(date +%s%N) - start) / 1000000)) ms"
# For the picture and the memory, once everything is there.
sleep 3
kill -0 $app
import -window root shots/list.png
grep VmRSS /proc/$app/status | tee shots/memory.txt
kill $app
# These close by themselves.
work=$(mktemp -d)
cp shots/sample.zip "$work/a b.zip"
timeout 30 boomzip --extract "$work/a b.zip"
test -f "$work/a b/README.md"
timeout 30 boomzip --compress "$work/a b"
boomzip test "$work/a b 2.zip"
END
# Without -noreset, the screen starts again when a window closes, and the next one may find none.
xvfb-run -a -s "-screen 0 1000x700x24 -noreset" sh /tmp/session.sh

# The same on Wayland, where copying files works differently. Sway draws without a screen.
sudo apt-get install -y sway wtype wl-clipboard grim >/dev/null
export XDG_RUNTIME_DIR=/tmp/wayland-session
mkdir -p -m 700 $XDG_RUNTIME_DIR
cat >/tmp/wayland.sh <<'END'
set -u
exec 2>shots/wayland.txt
set -x
boomzip shots/sample.zip &
app=$!
sleep 8
# The app gets a keyboard only when wtype brings one, so it waits first. Two copies: the second
# has to replace the first.
wtype -s 2000 -k Down -s 500 -M ctrl -k c -m ctrl -s 4000 -k Down -s 500 -M ctrl -k c -m ctrl -s 6000 &
keys=$!
sleep 5
wl-paste --list-types
timeout 5 wl-paste --no-newline --type text/uri-list >shots/copied-first.txt
sleep 5
timeout 5 wl-paste --no-newline --type text/uri-list >shots/copied.txt
wait $keys
timeout 5 wl-paste --no-newline --type x-special/gnome-copied-files
grim shots/wayland.png
kill -0 $app && echo fine >shots/wayland-end.txt
swaymsg exit
END
printf 'output HEADLESS-1 resolution 1000x700\nfor_window [app_id=".*"] floating enable\nexec sh /tmp/wayland.sh\n' >/tmp/sway.conf
WAYLAND_DISPLAY= WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
	timeout 90 sway -c /tmp/sway.conf >shots/sway.txt 2>&1 || true
cat shots/wayland.txt
test -f shots/wayland-end.txt
copied=$(sed -n '1s/\r$//;1s|^file://||p' shots/copied.txt)
test -e "$copied"
test "$(basename "$copied")" = README.md
grep -q '/src' shots/copied-first.txt

# Dragging a file out on Wayland, with a real mouse: Sway runs in a window on the virtual screen.
# The program next to boomzip notes what is dropped on it.
sudo apt-get install -y xdotool gir1.2-gtk-4.0 >/dev/null
cat >/tmp/target.py <<'END'
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk


def dropped(_, files, _x, _y):
    with open("shots/dropped.txt", "w") as out:
        out.write("".join(f"{file.get_path()}\n" for file in files.get_files()))
    return True


def start(app):
    window = Gtk.ApplicationWindow(application=app, title="target")
    window.set_child(Gtk.Label(label="Drop here"))
    target = Gtk.DropTarget.new(Gdk.FileList, Gdk.DragAction.COPY)
    target.connect("drop", dropped)
    window.add_controller(target)
    window.present()


app = Gtk.Application(application_id="test.target")
app.connect("activate", start)
app.run()
END
cat >/tmp/drag.sh <<'END'
set -u
exec 2>shots/drag.txt
set -x
boomzip shots/sample.zip &
app=$!
sleep 6
/usr/bin/python3 /tmp/target.py &
sleep 4
swaymsg -t get_tree >shots/tree.json
# DISPLAY is Sway's own here, so this goes to the screen that Sway is on.
export DISPLAY=$OUTER
xdotool mousemove 200 160 sleep 0.3 mousemove 205 165 sleep 0.3 mousedown 1 sleep 0.2
for step in $(seq 1 30); do xdotool mousemove $((205 + step * 18)) $((165 + step * 6)) sleep 0.03; done
sleep 1
grim shots/drag.png
xdotool mouseup 1
sleep 2
grim shots/drag-end.png
kill -0 $app && echo fine >shots/drag-end.txt
swaymsg exit
END
cat >/tmp/drag-screen.sh <<'END'
export OUTER=$DISPLAY
WAYLAND_DISPLAY= WLR_BACKENDS=x11 WLR_RENDERER=pixman timeout 60 sway -c /tmp/drag.conf >shots/drag-sway.txt 2>&1 || true
END
printf 'output X11-1 resolution 1000x700\nexec sh /tmp/drag.sh\n' >/tmp/drag.conf
xvfb-run -a -s "-screen 0 1000x700x24 -noreset" sh /tmp/drag-screen.sh
cat shots/drag.txt
test -f shots/drag-end.txt
test "$(basename "$(cat shots/dropped.txt)")" = README.md
