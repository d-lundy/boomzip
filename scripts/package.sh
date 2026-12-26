#!/bin/sh
# Builds dist/boomzip.app and a disk image of it, and prints their sizes.
# The signature is ad hoc, so the app runs on this Mac but not on others without extra steps.
set -eu
cd "$(dirname "$0")/.."

export MACOSX_DEPLOYMENT_TARGET=15.2
cargo build --release --locked

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/boomzip.app
dmg="dist/boomzip-$version-macos-arm64.dmg"
rm -rf dist
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
sed "s/VERSION/$version/" packaging/Info.plist >"$app/Contents/Info.plist"
cp "${CARGO_TARGET_DIR:-target}/release/boomzip" "$app/Contents/MacOS/boomzip"
cp packaging/boomzip.icns LICENSE NOTICE "$app/Contents/Resources/"
codesign --force --sign - "$app"
codesign --verify --strict "$app"

image=$(mktemp -d)
cp -R "$app" "$image/"
ln -s /Applications "$image/Applications"
hdiutil create -quiet -volname boomzip -srcfolder "$image" -format ULMO "$dmg"
rm -r "$image"

scripts/check-size.sh "app" "$app" 7000
scripts/check-size.sh "disk image" "$dmg" 3500
