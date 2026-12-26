//! Tags, comments and other attributes, on macOS and Linux.
#![cfg(unix)]

mod common;

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use boomzip::{Archive, Change, MakeFormat, Options, Password, Progress, create};
use common::*;
use tempfile::{TempDir, tempdir};

fn new_folder(dir: &TempDir, name: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    fs::create_dir(&path).unwrap();
    path
}

fn c(text: &[u8]) -> CString {
    CString::new(text).unwrap()
}

fn set(path: &Path, name: &str, value: &[u8]) -> bool {
    let (path, name) = (c(path.as_os_str().as_bytes()), c(name.as_bytes()));
    // SAFETY: both strings end with NUL, and the value has the length that is given.
    unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            #[cfg(target_os = "macos")]
            0,
            0,
        ) == 0
    }
}

fn get(path: &Path, name: &str) -> Option<Vec<u8>> {
    let (path, name) = (c(path.as_os_str().as_bytes()), c(name.as_bytes()));
    let mut value = vec![0; 1 << 20];
    // SAFETY: both strings end with NUL, and the buffer has the length that is given.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            #[cfg(target_os = "macos")]
            0,
            #[cfg(target_os = "macos")]
            0,
        )
    };
    value.truncate(usize::try_from(size).ok()?);
    Some(value)
}

const TAGS: &str = "com.apple.metadata:_kMDItemUserTags";
const MAC: bool = cfg!(target_os = "macos");
/// Line breaks and zeros must survive, and the text must not be taken for another record.
const VALUE: &[u8] = b"line\n15 path=evil\n\0\xff";

fn names() -> Vec<&'static str> {
    if MAC {
        vec![
            "user.note",
            TAGS,
            "com.apple.FinderInfo",
            "com.apple.ResourceFork",
        ]
    } else {
        vec!["user.note", "user.other"]
    }
}

fn value(name: &str) -> Vec<u8> {
    if name == "com.apple.FinderInfo" {
        let mut finder = vec![0; 32];
        finder[9] = 4;
        return finder;
    }
    VALUE.to_vec()
}

/// A folder with a file, a read-only file and one without attributes. `false` if the disk has none.
fn fill(folder: &Path) -> bool {
    fs::create_dir_all(folder.join("in")).unwrap();
    for name in ["file", "in/locked", "plain"] {
        fs::write(folder.join(name), name).unwrap();
    }
    for item in ["file", "in/locked", "in"] {
        for name in names() {
            let is_folder = item == "in";
            if is_folder && name == "com.apple.ResourceFork" {
                continue;
            }
            if !set(&folder.join(item), name, &value(name)) {
                return false;
            }
        }
    }
    let read_only = fs::Permissions::from_mode(0o444);
    fs::set_permissions(folder.join("in/locked"), read_only).unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let file = fs::File::open(folder.join("file")).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(old))
        .unwrap();
    true
}

fn assert_filled(folder: &Path) {
    for item in ["file", "in/locked", "in"] {
        for name in names() {
            if item == "in" && name == "com.apple.ResourceFork" {
                continue;
            }
            assert_eq!(
                get(&folder.join(item), name),
                Some(value(name)),
                "{item} {name}"
            );
        }
    }
    assert_eq!(get(&folder.join("plain"), "user.note"), None);
    assert_eq!(fs::read(folder.join("file")).unwrap(), b"file");
    let meta = |name: &str| fs::metadata(folder.join(name)).unwrap();
    assert_eq!(meta("file").mtime(), 1_000_000_000);
    assert_eq!(meta("in/locked").mode() & 0o777, 0o444);
}

#[test]
fn attributes_survive() {
    let dir = tempdir().unwrap();
    let from = new_folder(&dir, "t");
    if !fill(&from) {
        return;
    }
    let password = Password::new("secret".to_owned());
    for (format, password) in [
        (MakeFormat::Zip, None),
        (MakeFormat::Zip, Some(password)),
        (MakeFormat::TarGz, None),
        (MakeFormat::TarXz, None),
        (MakeFormat::TarZst, None),
        (MakeFormat::TarBz2, None),
        (MakeFormat::Tar, None),
    ] {
        if format == MakeFormat::Zip && !MAC {
            continue;
        }
        let made = dir.path().join(format!("a{}", format.ending()));
        let options = Options {
            format,
            password: password.clone(),
            if_exists: boomzip::IfExists::Replace,
            ..Options::default()
        };
        let progress = Progress::new();
        create(&made, &[&from], &options, &progress).unwrap();
        let archive = Archive::open(&made, password.as_ref(), &progress).unwrap();
        let shown: Vec<_> = archive.entries.iter().map(|e| &*e.path).collect();
        assert_eq!(shown.len(), 5, "hidden files are not shown: {shown:?}");
        archive.test(&progress).unwrap();
        let to = tempdir().unwrap();
        let extracted = archive
            .extract(to.path(), None, boomzip::Existing::Fail, &progress)
            .unwrap();
        assert_eq!(extracted.notes, [""; 0]);
        assert_filled(&extracted.path);

        // Also after the archive was changed, and for what is added to it.
        let new = dir.path().join("new");
        fs::write(&new, "new").unwrap();
        assert!(set(&new, "user.note", VALUE));
        let changes = [
            Change::Rename {
                path: "t".into(),
                name: "u".into(),
            },
            Change::Add {
                inputs: vec![new],
                folder: "u".into(),
                level: boomzip::Level::Normal,
                leave_out: Default::default(),
            },
        ];
        for change in changes {
            let archive = Archive::open(&made, password.as_ref(), &progress).unwrap();
            archive.change(&change, &progress).unwrap();
        }
        let archive = Archive::open(&made, password.as_ref(), &progress).unwrap();
        let to = tempdir().unwrap();
        let extracted = archive
            .extract(to.path(), None, boomzip::Existing::Fail, &progress)
            .unwrap();
        assert_eq!(extracted.path.file_name().unwrap(), "u");
        assert_filled(&extracted.path);
        assert_eq!(
            get(&extracted.path.join("new"), "user.note").unwrap(),
            VALUE
        );
    }
}

/// What macOS makes, boomzip understands, and the other way around.
#[cfg(target_os = "macos")]
#[test]
fn macos_agrees() {
    let dir = tempdir().unwrap();
    let from = new_folder(&dir, "t");
    assert!(fill(&from));
    let path = |name: &str| dir.path().join(name);
    for args in [
        &["ditto", "-c", "-k", "--keepParent", "t", "a.zip"][..],
        &[
            "ditto",
            "-c",
            "-k",
            "--sequesterRsrc",
            "--keepParent",
            "t",
            "b.zip",
        ],
        &["tar", "-czf", "c.tar.gz", "t"],
        &["tar", "--no-xattrs", "-cf", "d.tar", "t"],
    ] {
        assert!(run(args[0], &args[1..], dir.path()));
    }
    for name in ["a.zip", "b.zip", "c.tar.gz", "d.tar"] {
        let to = tempdir().unwrap();
        let extracted = unzip(&path(name), to.path()).unwrap();
        assert_eq!(extracted.notes, [""; 0]);
        if name != "d.tar" {
            assert_filled(&extracted.path);
        }
    }

    // An archive whose first item has attributes.
    let options = Options {
        format: MakeFormat::TarZst,
        ..Options::default()
    };
    create(
        &path("g.tar.zst"),
        &[from.join("file")],
        &options,
        &Progress::new(),
    )
    .unwrap();
    let to = tempdir().unwrap();
    let extracted = unzip(&path("g.tar.zst"), to.path()).unwrap();
    assert_eq!(get(&extracted.path, TAGS).unwrap(), VALUE);

    let zip = path("e.zip");
    create(&zip, &[&from], &Options::default(), &Progress::new()).unwrap();
    let to = new_folder(&dir, "to");
    assert!(run("ditto", &["-x", "-k", "../e.zip", "."], &to));
    assert_filled(&to.join("t"));
    let options = Options {
        format: MakeFormat::TarGz,
        ..Options::default()
    };
    create(&path("f.tar.gz"), &[&from], &options, &Progress::new()).unwrap();
    let to = new_folder(&dir, "to2");
    assert!(run("tar", &["-xzpf", "../f.tar.gz"], &to));
    assert_filled(&to.join("t"));
}

/// An archive must not decide what opens a file, or whether macOS trusts it. Nor may the values
/// reach a file outside.
#[test]
fn archives_cant_set_everything() {
    let dir = tempdir().unwrap();
    let outside = dir.path().join("outside");
    fs::write(&outside, "").unwrap();
    if !set(&outside, "user.test", b"") {
        return;
    }
    let mut tar = tar::Builder::new(Vec::new());
    let mut item = |name: &str, target: Option<&Path>, attributes: &[&str]| {
        let keys: Vec<_> = attributes
            .iter()
            .map(|a| format!("SCHILY.xattr.{a}"))
            .collect();
        tar.append_pax_extensions(keys.iter().map(|k| (&**k, VALUE)))
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(0);
        match target {
            None => tar
                .append_data(&mut header, name, std::io::empty())
                .unwrap(),
            Some(target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                tar.append_link(&mut header, name, target).unwrap();
            }
        }
    };
    let bad = [
        "com.apple.quarantine",
        "com.apple.LaunchServices.OpenWith",
        "com.apple.macl",
        "security.capability",
        "system.posix_acl_access",
    ];
    item("t/file", None, &bad);
    item("t/good", None, &["user.note"]);
    item("t/inside", Some(Path::new("good")), &["user.link"]);
    item("t/link", Some(&outside), &["user.note"]);
    let archive = dir.path().join("a.tar");
    fs::write(&archive, tar.into_inner().unwrap()).unwrap();
    let to = tempdir().unwrap();
    let extracted = unzip(&archive, to.path()).unwrap();
    for name in bad {
        assert_eq!(get(&extracted.path.join("file"), name), None, "{name}");
    }
    let good = extracted.path.join("good");
    assert_eq!(get(&good, "user.note").unwrap(), VALUE);
    assert_eq!(get(&good, "user.link"), None);
    assert_eq!(get(&outside, "user.note"), None);
}

/// Files from a browser say where they come from. That is nobody else's business.
#[cfg(target_os = "macos")]
#[test]
fn private_and_useless_attributes_stay_here() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, "x").unwrap();
    for name in [
        "com.apple.metadata:kMDItemWhereFroms",
        "com.apple.quarantine",
        "com.apple.lastuseddate#PS",
        "com.dropbox.attrs",
    ] {
        assert!(set(&file, name, b"0083;1;https://example.com;"), "{name}");
    }
    let mut ending_is_hidden = vec![0; 32];
    ending_is_hidden[9] = 0x10;
    assert!(set(&file, "com.apple.FinderInfo", &ending_is_hidden));
    let zip = dir.path().join("a.zip");
    create(&zip, &[&file], &Options::default(), &Progress::new()).unwrap();
    let bytes = fs::read(&zip).unwrap();
    assert!(
        !bytes
            .windows(8)
            .any(|w| w == b"__MACOSX" || w == b"example.")
    );
}

/// Needs `sudo`, so it usually does nothing. CI runs it as the administrator.
#[test]
fn owners_survive_for_the_administrator() {
    // SAFETY: this only returns a number.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let dir = tempdir().unwrap();
    let from = new_folder(&dir, "t");
    fs::write(from.join("file"), "x").unwrap();
    std::os::unix::fs::symlink("file", from.join("link")).unwrap();
    for (name, id) in [("file", 12345), ("link", 23456), ("", 1)] {
        std::os::unix::fs::lchown(from.join(name), Some(id), Some(id)).unwrap();
    }
    let archive = dir.path().join("a.tar.gz");
    let options = Options {
        format: MakeFormat::TarGz,
        ..Options::default()
    };
    create(&archive, &[&from], &options, &Progress::new()).unwrap();
    let to = tempdir().unwrap();
    let extracted = unzip(&archive, to.path()).unwrap();
    for (name, id) in [("file", 12345), ("link", 23456), ("", 1)] {
        let meta = fs::symlink_metadata(extracted.path.join(name)).unwrap();
        assert_eq!((meta.uid(), meta.gid()), (id, id), "{name}");
    }
}
