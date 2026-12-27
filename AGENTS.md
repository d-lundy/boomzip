# Working on boomzip

Small, fast and correct come before features. Say what a new library adds to the app's size.

## Commands

```sh
cargo fmt --check
cargo clippy --all-targets --features app-tests -- -D warnings
cargo test --features app-tests             # everything except the 4 GB test
cargo test --release -- --ignored           # the 4 GB test: needs 20 GB of disk
FUZZ_ROUNDS=100000 cargo test --release random_damage
scripts/package.sh                          # app, disk image, sizes (package-linux.sh, package-windows.ps1)
scripts/notice.sh                           # after changing a dependency
```

When `random_damage` of the disc tests fails, it says its seed. `FUZZ_SEED` runs the same damage again.

`--no-default-features` leaves out the window and builds much faster.

CI tests everything on Linux, macOS, Windows x64 and Windows ARM64 with every pull request. After a merge,
it only runs if `Cargo.lock` or `ci.yml` changed, to save the built libraries for the next runs.
`main` is protected: work on a branch and open a pull request. It can be squashed into `main` once "CI passed" is green.
Pull requests that only change texts skip the tests.
Titles of pull requests and commits follow [Conventional Commits](https://www.conventionalcommits.org), such as
`feat: open CAB files` or `fix(linux): …`. The pull request's title and text become the commit on `main`. Types: `feat`, `fix`,
`perf`, `refactor`, `docs`, `test`, `build`, `ci`, `chore`. A `!` before the colon marks a breaking change.
`oo7`, `wayland-client` and `x11rb` must have the versions that GPUI has. Otherwise the Linux app holds both and gets too
large. Dependabot leaves them alone, so change them together with GPUI.

To release, set the version in `Cargo.toml`, run CI on `main` if its newest commit has no run (`gh workflow run CI --ref main`), wait until it is
green, then `gh workflow run Release -f notes="$(cat FILE)"`.
That builds every file without tests, then makes the tag and the release. The notes live on GitHub, not in the repository.

The owner runs `scripts/update-key.sh` once, before the first release that can update itself. Its key signs `update.txt`, which installed copies
look for; if it gets lost, they can't update themselves any more. Nobody else needs to see it, and it never goes into the
repository. `BOOMZIP_UPDATE_PAGE` and `BOOMZIP_UPDATE_KEY` build in another place and key, to try an update.

On macOS, never run several `cargo test` side by side: each replaces the `boomzip` that the RAR tests start, and
macOS then sometimes refuses to run it. Build once with `--no-run` and start the test programs themselves.

`BOOMZIP_PICTURE=a.png BOOMZIP_OPEN=a.zip BOOMZIP_KEYS="down cmd-e" cargo test --features app-tests picture -- --ignored`
draws the window into a file, without a screen (macOS). `BOOMZIP_LOOK=dark`, `contrast` or `desert`, `BOOMZIP_SIZE=500x380`, `BOOMZIP_TEXT=150` (percent) and
`BOOMZIP_RECENT=a.zip:b.7z` choose the rest. Among the keys, `menu`, `hover:X,Y`, `click:X,Y`, `right:ROW`, `compress:PATHS`, `update:PATH`, `ask`, `new:0.3.0` (the messages about updates) and `fail:Some_text` show those.
`names`, `convert`, `checksum` and `folder` open those sheets.
`BOOMZIP_KEYS=settings1`, `settings2` or `settings3` (with TAR) draws a page of the settings instead, and `BOOMZIP_LIKE=windows` or `linux` the title bar of those systems.

In the window, text goes through `spoken::words`, so that screen readers get it, and messages also through `announced`. Each
test that calls `spoken` checks that everything in the window has a name.

What holds text gets its size from `text::sized` and `text::fit`, because text can be up to 225% of its usual size. Look at new
things with `BOOMZIP_TEXT=225` in the smallest window too.

Colors, sizes and controls follow [boomdesign](https://github.com/d-lundy/boomdesign), which boomrust shares, and [docs/design.md](docs/design.md) for what only boomzip has.
To change a shared value, change it there, tag it, and move the tag in Cargo.toml. Tests check the contrast and the sizes.

7-Zip isn't on every Mac, so the tests that need it are skipped there. CI on Linux and Windows runs them.

## Where things are

| File | Job |
| --- | --- |
| `src/archive.rs` | opens any archive: finds the format and picks the reader |
| `src/unzip.rs`, `src/tarball.rs`, `src/seven.rs`, `src/rar.rs`, `src/iso.rs`, `src/udf.rs`, `src/cab.rs`, `src/deb.rs`, `src/rpm.rs` | the readers |
| `src/lzx.rs` | the decoder for LZX, which CAB files use |
| `src/source.rs` | an archive's bytes; joins split archives |
| `src/extract.rs` | puts items on disk safely; every reader goes through it |
| `src/name.rs` | decoding names and making them safe |
| `src/create.rs` | lists what goes in; `make_zip.rs`, `make_tar.rs` and `make_seven.rs` write it |
| `src/zip_writer.rs` | the ZIP container |
| `src/convert.rs` | converts archives, and finds checksums |
| `src/edit.rs` | adds, deletes, renames, moves and updates in ZIP files by copying everything else byte for byte; `edit_tar.rs` and `edit_seven.rs` do the same for the others |
| `src/attributes.rs` | tags, comments and other attributes, and which of them may go in or out |
| `src/split.rs` | cuts a finished archive into parts |
| `src/packing.rs`, `src/deflate.rs`, `src/lock.rs` | compression, and encryption for ZIP |
| `src/sys/` | everything that differs between macOS, Linux and Windows |
| `src/cli.rs` | the command line |
| `src/update.rs` | checks for a newer version, and downloads and verifies it |
| `src/app/` | the window. `view.rs` is its main part, and `browser.rs` the list without any drawing |
| `src/app/jobs.rs` | everything that takes time: the queue, progress, results and errors |
| `src/app/updates.rs`, `src/app/install.rs` | what the windows show about updates, and putting one in place |
| `src/app/files.rs`, `src/app/copies.rs` | opening, previewing and dragging out, through private temporary copies |
| `src/app/ahead.rs` | reads the files next to a preview ahead of time, in solid archives |
| `src/app/spoken.rs` | what screen readers get, beyond what GPUI has methods for |
| `src/app/edits.rs` | notices that an opened file was changed in another app, and asks before the archive is left |
| `src/app/drag.rs`, `src/app/drag_x11.rs`, `src/app/drag_wayland.rs` | dragging out where GPUI can't, or not well enough; on X11 also which files are dragged in |
| `src/app/drag_picture.rs` | the label at the pointer outside the window, on Linux |
| `src/app/clipboard.rs`, `src/app/clipboard_wayland.rs` | copying and pasting files; for X11 it is in `drag_x11.rs` |
| `src/app/look.rs`, `src/app/contrast.rs` | colors, icons and buttons; the contrast themes of Windows |
| `src/app/text.rs` | how large text is, and what grows with it |
| `src/app/frame.rs` | the title bar, and on Windows and Linux the buttons and edges of a window |
| `src/app/settings_window.rs`, `src/app/default_app.rs` | the settings, and making boomzip the usual app for archives |
| `src/app/quick.rs` | the small window for right-click menus; `services.rs` receives them on macOS |
| `src/app/change.rs`, `src/app/passwords.rs` | changing and testing the shown archive; the system's password store |
| `packaging/` | what installers put on a system; `scripts/package*` build them, `scripts/ci-*` try them |

## Rules that keep it safe

- Names from an archive go through `name::clean` before anything else.
- Nothing is written outside the hidden work folder, and links are made last.
- An archive's sizes are claims. Never reserve memory or write data based on them alone.
- Names shown to people go through `name::printable`.
- Chunks must not depend on each other: a file can change while it is read.
- `rar.rs` runs UnRAR, which is C++, only in a child process: `boomzip --read-rar`. The child never writes files.
- Decoders get at most `Progress::most_memory`: 1 GB, or what the computer has after the user agreed.
- Passwords never go to logs, settings, temporary files or arguments. The system's password store gets one only if the
  user asks, and only after it worked.
- An archive is never changed in place. The new one is written next to it, checked, and then takes its place.
