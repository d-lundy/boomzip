#!/bin/sh
# Installs the package and uses it on a virtual screen: opens an archive and takes a picture, then
# extracts and compresses the way the file managers' menus do.
set -eu
cd "$(dirname "$0")/.."
sudo apt-get install -y --install-recommends ./dist/*.deb desktop-file-utils >/dev/null
desktop-file-validate /usr/share/applications/io.github.d-lundy.boomzip.desktop
# The menu in Nautilus, with what the package recommends: both entries for a ZIP, one for other files.
/usr/bin/python3 - <<'END'
import sys
import gi

gi.require_version("Nautilus", "4.0")
from gi.repository import Gio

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
END
if ldd /usr/bin/boomzip | grep "not found"; then exit 1; fi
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
