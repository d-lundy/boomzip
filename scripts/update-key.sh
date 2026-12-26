#!/bin/sh
# Makes the key that signs updates. Once only: installed copies believe no other key, so if it gets
# lost, they can't update themselves any more. Needs minisign 2 (brew install minisign) and gh.
set -eu
cd "$(dirname "$0")/.."
secret="${1:-$HOME/boomzip-update.key}"
if ! grep -q "no key yet" packaging/update.pub; then
	echo "packaging/update.pub has a key already." >&2
	exit 1
fi
if [ -e "$secret" ]; then
	echo "$secret exists already." >&2
	exit 1
fi
umask 077
# The kind of key that every version of minisign can sign with.
minisign -G -E -W -f -p packaging/update.pub -s "$secret"
chmod 644 packaging/update.pub
gh secret set BOOMZIP_UPDATE_KEY <"$secret"
echo
echo "The release workflow can sign now. Keep a copy of this file in your password manager, then"
echo "delete it: $secret"
echo "Commit packaging/update.pub. It is not secret."
