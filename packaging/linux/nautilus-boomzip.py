"""boomzip's entries in the right-click menu of GNOME Files."""

from gi.repository import Gio, GObject, Nautilus

ARCHIVES = {
    "application/zip",
    "application/x-7z-compressed",
    "application/vnd.rar",
    "application/x-rar",
    "application/x-tar",
    "application/gzip",
    "application/x-compressed-tar",
    "application/x-bzip",
    "application/x-bzip2",
    "application/x-bzip-compressed-tar",
    "application/x-bzip2-compressed-tar",
    "application/x-xz",
    "application/x-xz-compressed-tar",
    "application/zstd",
    "application/x-zstd-compressed-tar",
    "application/vnd.efi.iso",
    "application/x-cd-image",
    "application/x-iso9660-image",
    "application/vnd.ms-cab-compressed",
    "application/vnd.debian.binary-package",
    "application/x-deb",
    "application/x-rpm",
    "application/x-redhat-package-manager",
}


class BoomzipMenu(GObject.GObject, Nautilus.MenuProvider):
    # Older versions also pass a window first.
    def get_file_items(self, *args):
        files = args[-1]
        paths = [file.get_location().get_path() for file in files]
        if not paths or None in paths:
            return []
        items = [self.item("compress", "Compress with boomzip", paths)]
        if all(file.get_mime_type() in ARCHIVES for file in files):
            items.insert(0, self.item("extract", "Extract with boomzip", paths))
        return items

    def item(self, action, label, paths):
        item = Nautilus.MenuItem(name=f"Boomzip::{action}", label=label)
        # Unlike Python's Popen, this also notices when boomzip ends, so no dead process is left.
        command = ["boomzip", f"--{action}", *paths]
        item.connect("activate", lambda _: Gio.Subprocess.new(command, Gio.SubprocessFlags.NONE))
        return item
