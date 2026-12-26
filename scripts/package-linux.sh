#!/bin/sh
# Builds dist/boomzip-VERSION-linux-ARCH.tar.gz and .deb from a release build, and prints sizes.
set -eu
cd "$(dirname "$0")/.."

# The flag packs the list of addresses, which needs glibc 2.36 and saves about 1 MB. The linker
# script leaves out tables that nobody reads, which saves 2 MB more.
export RUSTFLAGS="-C link-arg=-Wl,-z,pack-relative-relocs"
cpu=$(uname -m | tr '[:lower:]' '[:upper:]')
export "CARGO_TARGET_${cpu}_UNKNOWN_LINUX_GNU_LINKER=$PWD/scripts/link-linux.sh"
cargo build --release --locked
# A program needs the glibc it was built with, or a newer one. 2.39 is Ubuntu 24.04, and Debian 13 has 2.41.
glibc=$(objdump -T "${CARGO_TARGET_DIR:-target}/release/boomzip" | grep -oE 'GLIBC_2\.[0-9]+' | sort -uV | tail -1)
echo "Needs $glibc"
if [ -n "${CI:-}" ] && [ "$(printf '%s\n' "$glibc" GLIBC_2.39 | sort -V | tail -1)" != GLIBC_2.39 ]; then
	echo "too new for Ubuntu 24.04" >&2
	exit 1
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
id=io.github.d-lundy.boomzip
name=boomzip-$version-linux-$arch
rm -rf dist
mkdir -p "dist/$name"

put() { install -D -m "$1" "$2" "dist/$name/$3"; }
put 755 "${CARGO_TARGET_DIR:-target}/release/boomzip" bin/boomzip
put 644 "packaging/linux/$id.desktop" "share/applications/$id.desktop"
for size in 48 128 256; do
	put 644 "packaging/linux/boomzip-$size.png" "share/icons/hicolor/${size}x$size/apps/$id.png"
done
# KDE only trusts menu entries that may be run.
put 755 packaging/linux/dolphin-extract.desktop share/kio/servicemenus/boomzip-extract.desktop
put 755 packaging/linux/dolphin-compress.desktop share/kio/servicemenus/boomzip-compress.desktop
put 644 packaging/linux/nautilus-boomzip.py share/nautilus-python/extensions/boomzip.py
put 644 packaging/linux/extract.nemo_action share/nemo/actions/boomzip-extract.nemo_action
put 644 packaging/linux/compress.nemo_action share/nemo/actions/boomzip-compress.nemo_action
put 644 NOTICE share/doc/boomzip/copyright
put 644 LICENSE share/doc/boomzip/LICENSE

tar -C dist --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"

if command -v dpkg-deb >/dev/null; then
	deb=$(mktemp -d)
	mkdir -p "$deb/usr" "$deb/DEBIAN" "$deb/debian"
	cp -R "dist/$name/." "$deb/usr/"
	: >"$deb/debian/control"
	# The libraries that the program names, and those it only looks for when it runs.
	needs=$(cd "$deb" && dpkg-shlibdeps -O usr/bin/boomzip 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
	rm -r "$deb/debian"
	cat >"$deb/DEBIAN/control" <<END
Package: boomzip
Version: $version
Architecture: $(dpkg --print-architecture)
Maintainer: boomzip <noreply@users.noreply.github.com>
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: $needs, libvulkan1, libwayland-client0, libxkbcommon0
Recommends: mesa-vulkan-drivers, xdg-desktop-portal, libglib2.0-bin, python3-nautilus, curl
Section: utils
Priority: optional
Description: Small, fast archive app
 Makes ZIP, 7z and TAR files, and opens those, RAR and more.
END
	chmod -R u=rwX,go=rX "$deb"
	dpkg-deb --root-owner-group --build "$deb" "dist/$name.deb" >/dev/null
	rm -r "$deb"
	scripts/check-size.sh "deb" "dist/$name.deb" 9000
fi
scripts/check-size.sh "Linux app" "dist/$name/bin/boomzip" 17500
scripts/check-size.sh "tar.gz" "dist/$name.tar.gz" 9000
