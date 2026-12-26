# Samples

## RAR

boomzip can't make RAR files, so its tests use these. They were made with real versions of RAR, from 1.54 to 7.23,
and come unchanged from the tests of the [`rars`](https://crates.io/crates/rars) library, version 0.13.6 (Apache-2.0).
The password is always `password`.

## ISO

The same few files on four kinds of disc. `hdiutil makehybrid` of macOS made three of them, and `bsdtar` made
`rockridge.iso`.

## CAB

Windows' own `makecab` made `lzx.cab`, with LZX and a window of 32 KB. The test makes the same files again to compare.

## Updates

What `update.txt` of a release looks like, signed with a key that was thrown away afterwards. `key.pub` is its public half.
The files they name contain `a new boomzip` and a line end.
