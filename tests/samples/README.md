# Samples

## RAR

boomzip can't make RAR files, so its tests use these. They were made with real versions of RAR, from 1.54 to 7.23,
and come unchanged from the tests of the [`rars`](https://crates.io/crates/rars) library, version 0.13.6 (Apache-2.0).
The password is always `password`.

## ISO

The same few files on four kinds of disc. `hdiutil makehybrid` of macOS made three of them, and `bsdtar` made
`rockridge.iso`.
