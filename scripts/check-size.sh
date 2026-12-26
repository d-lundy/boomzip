#!/bin/sh
# usage: check-size.sh NAME PATH LIMIT
# Prints a size in KB (1000 bytes). Fails if it is over the limit from SPEC.md.
set -eu
size=$(find "$2" -type f -exec cat {} + | wc -c | awk '{ printf "%d", $1 / 1000 }')
echo "$1: $size KB, limit $3 KB"
test "$size" -le "$3"
