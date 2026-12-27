# What boomzip is

This describes version 0.1: what it promises, the limits it keeps, and why it is built this way. The [README](README.md)
shows how to use it, [AGENTS.md](AGENTS.md) how to work on it, and [docs/design.md](docs/design.md) how it looks.

## Goal

One archive app for everyday use on macOS, Windows and Linux, that is small, fast and safe.

## Formats

| Format | Open | Make | Add, rename, move, delete |
| --- | --- | --- | --- |
| ZIP, also with AES-256 | Yes | Yes | Yes |
| ZIP with the old ZipCrypto encryption | Yes | No, it is broken | |
| 7z, also with a password or hidden names | Yes | Yes | Yes |
| TAR, TAR.GZ, TAR.XZ, TAR.ZST, TAR.BZ2 | Yes | Yes | Yes |
| RAR 4 and 5, also with a password | Yes | No, the license forbids it | No |
| ISO, with Rock Ridge, Joliet or UDF | Yes | No | No |
| CAB, DEB, RPM | Yes | No | No |
| GZ, XZ, ZST, BZ2 around one file | Yes | Yes | No |
| Split archives (`.001`, `.z01`, `.part1.rar`) | Yes | Yes, except RAR | Yes, except RAR |

What boomzip makes has to open in the standard tools: 7-Zip, `unzip`, `tar`, `gzip`, `xz`, `zstd` and `bzip2`. The tests check that.

## Behavior

- **Converting** makes a new archive from any that opens, and leaves the old one as it is. It goes through a hidden folder
  next to the new one, so it needs room for the contents. Who owned the files in a TAR is not kept.
- **Names in old ZIP files** that don't say how they are written are guessed from all of them together. If the guess is wrong,
  the window offers the other ways, with samples.
- **The window** shows what is inside before anything is extracted. It searches, sorts, previews and tests.
- **Items move** to another folder by dragging, or with cut and paste.
- **Leaving out by name** takes names and patterns with `*` and `?`, such as `*.log`, and is remembered.
- **Files leave and enter** by extracting, dragging, or copy and paste. A file changed in another app is noticed, and goes
  back into the archive only after a yes.
- **Several jobs** can run at once, each with its own progress and cancel.
- **Right-click menus** extract and compress with a small progress window, not the full one.
- **Updates**: boomzip asks once, not at the first start, whether it may check for updates; then once a day while it is open.
  One click downloads the update, puts it in place when no work is going on, and starts boomzip again. Linux and the
  portable Windows version open the download page instead.
- **A row of tools** below the title bar has what people do most with what is selected, or else with the whole archive. Without
  room for words, the tools are icons with tooltips. The menu has all of it too.
- **Settings** are kept at once. boomzip becomes the usual app for archives only if you ask. On Windows, the last step is
  in Windows' own settings.
- **An encrypted ZIP still shows its file names.** The window says so and offers 7z. It also says that the tools built into
  macOS and Windows may not open such a ZIP.
- **Previews in solid archives** are read ahead. When a preview was slow, the files around it are read together in the
  background, up to 256 MB of them, so that the next ones are there at once.

## For everyone

- Everything works with the keyboard alone. Dragging always has another way: a menu, a button, or cut and paste.
- Screen readers get a name for every control and the text of everything that is shown. They follow the arrow keys in lists
  and choices, and the cursor in text fields. Results and errors are read aloud when they appear. The tests check the names
  in every state of the window that they reach.
- Text has a contrast of at least 4.5, and signs and rings of at least 3, in both looks and in the contrast
  themes of Windows 11. The tests check it.
- Text is as large as Windows or GNOME say, up to 225%, and changes at once. "Text size" in the settings overrides that, and is
  the only way on macOS, which doesn't tell apps its text size. Rows, buttons and columns grow with their text; icons and
  spaces don't. Without room, the least important things go first: shares of file types, columns, the words of the tools.
- With a contrast theme of Windows, boomzip uses the colors of that theme, and follows at once when it changes. Buttons get an
  outline, and what is marked or open has the theme's highlight.
- Color never says something alone, and nothing moves if the system asks for less motion.

## Safety rules

- Results appear only when they are complete. Nothing is replaced without asking, and the old item goes to the trash only
  when the new one is complete.
- An archive is never changed in place. The new one is written next to it, checked, and then swapped in.
- Nothing is written outside the chosen folder, whatever names or links an archive contains.
- On Windows, reserved names such as `CON` and names that would write to a hidden stream are made safe.
- Decoders get 1 GB of memory at most. For an archive that asks for more, boomzip asks first.
- RAR files are read in a separate process that can't write files.
- Programs open from an archive only after a warning. Files keep the system's download mark.
- Attributes from an archive can't change what opens a file or whether the system trusts it.
- Passwords never go to logs, settings, temporary files or arguments. They are remembered only if asked, in Keychain, Windows
  Credential Manager or the Linux Secret Service.
- boomzip makes no network requests, unless the user agreed that it checks for updates, or asks for it. A check sends the
  address of a file on GitHub and the name "boomzip", and nothing else. The command line never makes any.
- An update is only used if `update.txt` is signed with boomzip's key, names a newer version, and lists the size and
  SHA-256 of the file that was downloaded. Nothing is installed without a click, or while boomzip works on something.
- Every reader is tested with hostile and randomly damaged archives.

## Systems

| System | Versions | Processors | Files |
| --- | --- | --- | --- |
| macOS | 15.2 and later | Apple silicon | Disk image |
| Windows | 10 (2004) and 11 | x64 and ARM64 | Installer and portable ZIP for each |
| Linux | Ubuntu 24.04, Debian 13 or newer, and others with glibc 2.39. Wayland or X11 | x64 | `.deb` and `.tar.gz` |

## Limits

A change that breaks a limit needs a decision, not just a note. The package scripts check the sizes, also for each release.

| | Now | Limit |
| --- | --- | --- |
| macOS app | 6.9 MB | 7 MB |
| macOS disk image | 3.3 MB | 3.5 MB |
| Windows app | 9.9 MB | 10 MB |
| Windows installer | 5.8 MB | 6 MB |
| Windows portable ZIP | 5.9 MB | 6 MB |
| Windows command | 2.8 MB | 3 MB |
| Linux app | 16.5 MB | 17.5 MB |
| Linux `.deb` | 5.9 MB | 9 MB |
| Linux `.tar.gz` | 7.6 MB | 9 MB |
| Command line only | 2.3 MB on macOS, 2.6 MB on Linux | 2.5 MB and 3 MB |
| Searching or sorting 100,000 items | 10 to 64 ms | 100 ms |
| Memory of an idle window | 35 MB on macOS, 43 MB on Windows | 60 MB |

## Choices

- **Rust and GPUI.** One window for three systems, drawn by the graphics card, without a web view.
- **The same libraries on every system**, not the ones built into macOS. Behavior and tests stay the same everywhere.
- **RAR through UnRAR**, the official code. It adds 0.2 MB, a sixth of what the Rust library does. It is C++ that reads
  files from strangers, so it runs in a process of its own.
- **Zstandard through the C library**, which reads faster than the Rust one and can also make files.
- **All cores for ZIP, 7z, TAR.XZ and TAR.ZST.**
- **An updater of our own**, with `curl` from the system for the download and minisign's own library for the signature. The
  ready-made ones are for macOS only, or don't work with our installer.
- **ISO files stay with the system.** Double-clicking one does what it did before, which is mounting it on macOS and Windows.
  boomzip is offered under "Open with" and in the right-click menu.
- **CAB, DEB and RPM files stay with the system too**, which opens or installs them. A DEB file shows what it installs, and
  its own information in a folder called `DEBIAN`, as `dpkg-deb -R` does. Signatures of packages are not checked.
- **No paid signing.** So macOS and Windows warn before the first start.
- **GPL 3.0 only**, so that changed copies stay open. UnRAR's license forbids using its code to
  make RAR files, which the GPL alone doesn't allow, so NOTICE has an extra permission for UnRAR. Code from others under
  the GPL can't come in without the same permission from its authors.

## Known gaps

- On Linux, boomzip was tried by hand with GNOME on Wayland only. KDE and Cinnamon were tried by scripts, and none of
  them with a real graphics card.
- Where boomzip is made to use X11 on a Wayland desktop, dragging files out failed every time in a test on Ubuntu 26.04
  with GNOME. Tests on other machines, with KDE and GNOME’s window manager, could not repeat it. boomzip uses Wayland by
  itself wherever it can.
- Windows 11 shows the right-click items under "Show more options". The main menu needs a signed package.
- Nautilus needs the `python3-nautilus` package for its menu. The `.deb` recommends it, so `apt` normally installs it; with
  the `.tar.gz` it has to be installed by hand. Thunar has no menu.
- A few rare kinds of ISO files don't open: discs with compressed or interleaved files inside, and unusual UDF layouts,
  such as discs that were written bit by bit.
- CAB files with Quantum compression, CAB files whose contents go on in another CAB file, and RPM files that only hold the
  changes to an older version don't open. boomzip says so.
- Checks for updates don't use a proxy that is only set in the system's settings.
- The first preview in a large solid archive can take a while. To reach one file, a solid RAR, a compressed TAR or an RPM must
  be read from the start, and a 7z or CAB from the start of the block that holds the file.
- What screen readers get is tested, but nobody has used boomzip with VoiceOver, Narrator or Orca for real work yet.
- Nobody has tried yet whether boomzip finds the text size of KDE. "Text size" in the settings works there too.

## Next

1. **1.0**: no new features. Fixes, and a full check by hand on each system, also with its screen reader.
2. **Later, maybe**: Linux on ARM64, comparing archives.

**Not planned**: making RAR, repairing archives, cloud storage, accounts, tracking, plug-ins, phone versions, and DMG files, which macOS opens itself.
