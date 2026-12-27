<div align="center">
  <img src="docs/images/icon.png" width="112" alt="">
  <h1>boomzip</h1>
  <p><b>A small, fast archive app for macOS, Windows and Linux.</b></p>
  <p>
    <a href="https://github.com/d-lundy/boomzip/actions/workflows/ci.yml"><img src="https://github.com/d-lundy/boomzip/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
    <a href="https://github.com/d-lundy/boomzip/actions/workflows/release.yml"><img src="https://github.com/d-lundy/boomzip/actions/workflows/release.yml/badge.svg?branch=main" alt="Release build"></a>
    <a href="https://github.com/d-lundy/boomzip/releases/latest"><img src="https://img.shields.io/github/v/release/d-lundy/boomzip?label=version&color=2563eb" alt="Latest version"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-2563eb" alt="GPL 3.0 license"></a>
    <img src="https://img.shields.io/badge/made_with-Rust-2563eb?logo=rust" alt="Made with Rust">
  </p>
  <p>
    <a href="https://github.com/d-lundy/boomzip/releases/latest"><b>Download</b></a> ·
    <a href="#what-it-does">What it does</a> ·
    <a href="#command-line">Command line</a> ·
    <a href="#build-it-yourself">Build it</a>
  </p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/list-dark.webp">
    <img src="docs/images/list-light.webp" width="860" alt="The contents of a ZIP file in boomzip, with folders, sizes and dates">
  </picture>
</div>

## Why boomzip

- 🪶 **Small.** The Mac download is 3 MB, the Windows installer 6 MB. No web view inside.
- ⚡ **Fast.** Compresses 16,445 files in half a second, where the tool built into macOS needs almost nine. [See the numbers](#speed).
- 🔒 **Private.** It makes no network requests, unless you let it check for updates. Passwords stay in your system's own password store, and only if you ask.
- 🛟 **Careful.** An archive is never changed in place, and nothing is replaced or run without asking you.

## What it does

| Format | With boomzip you can |
| --- | --- |
| **ZIP, 7z** | Open, make and change them, with a password, and split into parts |
| **TAR, TAR.GZ, TAR.XZ, TAR.ZST, TAR.BZ2** | Open, make and change them, and split into parts. TAR has no passwords of its own |
| **RAR** | Open them, also with a password or in parts. The license of its code forbids making them |
| **ISO** | Open them, also the ones that install Windows or Linux, without mounting the disc |
| **CAB, DEB, RPM** | Open them, to see or take out what a package for Windows or Linux would install |
| **GZ, XZ, ZST, BZ2** | Open and make them. Each holds a single file, so there is nothing to add or rename |

Changing means adding, renaming, moving and deleting files, and making folders, without unpacking the archive. Anything
that opens can be converted: a RAR becomes a ZIP, for example.

<table>
<tr>
<td width="50%">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/preview-dark.webp">
    <img src="docs/images/preview-light.webp" width="420" alt="A text file shown beside the list">
  </picture>
  <p><b>Look inside first.</b> Search the whole archive, sort it, and press space to preview a file without extracting it.</p>
</td>
<td width="50%">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/compress-dark.webp">
    <img src="docs/images/compress-light.webp" width="420" alt="The options for making an archive">
  </picture>
  <p><b>Compress your way.</b> Five formats, AES-256 passwords, hidden file names in 7z, and archives split into parts.</p>
</td>
</tr>
<tr>
<td width="50%">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/start-dark.webp">
    <img src="docs/images/start-light.webp" width="420" alt="The start screen with recent archives">
  </picture>
  <p><b>Just drop it.</b> Files get compressed, archives open. Drag files in and out, or copy and paste them.</p>
</td>
<td width="50%">
  <p><b>And also</b></p>
  <ul>
    <li>Change a file from an archive in your usual app and save it. boomzip asks whether to update the archive.</li>
    <li>Extract and compress from the right-click menu.</li>
    <li>Test an archive, and see every damaged file by name.</li>
    <li>Show the SHA-256 checksum of a file, and compare it with the one from a website.</li>
    <li>Leave out files by name when you compress, such as <code>*.log</code>.</li>
    <li>Read the names in old ZIP files that other apps garble.</li>
    <li>Keep tags, comments and attributes in ZIP and TAR files on macOS, and in TAR files on Linux.</li>
    <li>Start more work while other work is still going on.</li>
    <li>Use everything with the keyboard. Screen readers get every text as well.</li>
    <li>Follow your system's light or dark look, and the contrast themes of Windows.</li>
    <li>Make the text larger, up to twice its size. On Windows and GNOME, boomzip follows the system's text size.</li>
  </ul>
</td>
</tr>
</table>

## Install

Get the file for your system from the [latest release](https://github.com/d-lundy/boomzip/releases/latest).

| System | File | First start |
| --- | --- | --- |
| **macOS** 15.2 or later, Apple silicon | `macos-arm64.dmg` | Drag boomzip to Applications and open it. Then allow it in System Settings, under Privacy & Security, with **Open Anyway** |
| **Windows** 10 (2004) or 11 | `windows-x64-setup.exe`, or `windows-arm64-setup.exe` for ARM. The `.zip` files need no installer | If Windows warns, click **More info**, then **Run anyway** |
| **Linux** x64, Ubuntu 24.04, Debian 13 or newer | `linux-x86_64.deb` | `sudo apt install ./boomzip-*.deb` |
| **Linux** x64, others with glibc 2.39 | `linux-x86_64.tar.gz` | Unpack it and start `bin/boomzip` |

macOS and Windows warn because boomzip isn't signed with a paid certificate.

To make boomzip the app that archives open with, use Settings (⌘, or Ctrl+,).

**Updates.** boomzip asks once whether it may check for updates. If you agree, it looks on GitHub once a day while it is
open, and sends nothing about you or your files. On macOS, and on Windows with the installer, one click then updates it.
On Linux and with the Windows `.zip`, it opens the download page. It never updates by itself, and it refuses anything
that isn't signed with boomzip's key.

<details>
<summary><b>Where the right-click menus are</b></summary>

| System | Where |
| --- | --- |
| macOS | Right-click, then Services or Quick Actions. Put the app in the Applications folder first. If nothing shows, turn it on in System Settings, under Keyboard Shortcuts, Services |
| Windows | Right-click. On Windows 11, under "Show more options" |
| Linux | Dolphin, Nemo and Nautilus. Nautilus needs the `python3-nautilus` package, which `apt` installs along with the `.deb` |

</details>

## Command line

```sh
boomzip zip photos.zip Photos/
boomzip zip --best --password --hide-names private.7z Photos/
boomzip unzip photos.zip
boomzip list photos.zip
boomzip test photos.zip
boomzip zip --split=100MB photos.zip Photos/
boomzip add photos.zip more.jpg
boomzip rename photos.zip Photos/old.jpg new.jpg
boomzip delete photos.zip Photos/new.jpg
boomzip mkdir photos.zip Photos/2026
boomzip move photos.zip Photos/a.jpg Photos/b.jpg Photos/2026
boomzip convert photos.rar photos.zip
boomzip checksum photos.zip Photos/a.jpg
boomzip zip --leave-out='*.log, temp' work.zip Work/
```

The program inside the app works as a command too. `boomzip --help` lists the options.

## Speed

Measured on 2026-12-23 on an Apple M4 Max with macOS 27.3. Best of three runs for boomzip, one run for the others.

| Job | boomzip | `ditto` (built into macOS) | `zip` / `unzip` |
| --- | --- | --- | --- |
| Compress 16,445 small files, 238 MB | **0.50 s** | 8.66 s | 3.33 s |
| Compress 102 MB of text | **0.07 s** | 1.25 s | 1.35 s |
| Compress 1 GB that can't get smaller | **0.35 s** | 14.06 s | 15.18 s |
| Extract the small files | **0.84 s** | 4.11 s | 2.64 s |
| Extract the text | **0.12 s** | 0.14 s | 0.44 s |

The archives are the same size or smaller. For ZIP, boomzip uses up to about 110 MB of memory while compressing. 7z and TAR.XZ take more: up to about 1.2 GB, or 1.7 GB with `--best`, however many processor cores there are.

## Safe by design

- Results appear only when they are complete. After an error or a cancel, nothing is left behind.
- Every file is checked against its checksum, if the format has one. Plain TAR and ISO have none.
- Links that point outside the archive are left out, with a note.
- RAR files are read by a separate process that can't write files.
- A file opened from an archive is a temporary copy. Your changes only go into the archive if you agree. The copy is
  read-only if the archive can't be changed, and once you leave the archive. It is removed when boomzip starts again.
  What you dragged out or copied is removed when you close boomzip, if that was more than an hour ago.
- On Windows, uninstalling also deletes your settings and the list of recent archives. Updating keeps them.
- Files from a downloaded archive keep the system's download mark. Where a file was downloaded from is never put into an
  archive.

<details>
<summary><b>When boomzip asks you first</b></summary>

- **Something with the same name is there already:** replace it, keep both, or cancel. What is replaced goes to the trash.
- **An archive needs more than 1 GB of memory:** open it anyway, or not.
- **You changed a file that you opened from an archive:** update the archive, or not. Until you decide, the window
  doesn't close.
- **You open a program or script inside an archive:** run it, or not. macOS and Windows still check downloaded ones.

On the command line, these are `--replace` and `--more-memory`. There, `--replace` deletes the old item for good. Without
it, the new name gets a number.

</details>

<details>
<summary><b>What the formats don't allow</b></summary>

- Making RAR files. The license of the code that reads them forbids it.
- Hiding file names in a ZIP with a password. 7z can do that.
- Tags, comments and owners in 7z files made by boomzip.

</details>

## Build it yourself

You need Rust. The results go to `dist`. None of them is signed, so macOS and Windows warn about them on other
computers.

| System | Command | Makes | Also needs |
| --- | --- | --- | --- |
| macOS 15.2 or later, Apple silicon | `scripts/package.sh` | App and disk image | Apple's Command Line Tools |
| Windows 10 (2004) or 11 | `scripts/package-windows.ps1` | Installer and portable ZIP, for x64 and for ARM64 | Visual Studio Build Tools with C++ for both, Inno Setup 6 |
| Linux | `scripts/package-linux.sh` | `.deb` and `.tar.gz` | The packages listed in `.github/workflows/ci.yml` |

`cargo build --release --no-default-features` builds only the command line, under 3 MB. [AGENTS.md](AGENTS.md) explains the
tests and the code, and [SPEC.md](SPEC.md) the promises, limits and choices behind it.

## License

boomzip is free software under the [GNU General Public License, version 3 only](LICENSE). Whoever passes on a changed boomzip
has to share its source code under the same license.

RAR files are opened with UnRAR, whose license forbids using it to make a RAR archiver. [NOTICE](NOTICE) has the permission to
combine boomzip with it, and lists the libraries inside boomzip with their licenses.
