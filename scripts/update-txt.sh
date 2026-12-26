#!/bin/sh
# Prints what gets signed in update.txt: update-txt.sh VERSION FOLDER. src/update.rs reads it.
set -eu
echo "app=boomzip"
echo "version=$1"
for ending in macos-arm64.dmg windows-x64-setup.exe windows-arm64-setup.exe; do
	name="boomzip-$1-$ending"
	size=$(wc -c <"$2/$name" | tr -d ' ')
	if command -v sha256sum >/dev/null; then sum=$(sha256sum "$2/$name"); else sum=$(shasum -a 256 "$2/$name"); fi
	echo "file=$name $size ${sum%% *}"
done
