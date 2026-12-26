//! Damaged and malicious archives fail cleanly: a clear error, nothing written.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use boomzip::{
    Archive, Error, Existing, Format, Level, MakeFormat, Options, Packing, Password, Progress,
    create, use_rar_helper,
};
use common::*;
use tempfile::{TempDir, tempdir};

struct Case {
    dir: TempDir,
    to: PathBuf,
}

impl Case {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let to = dir.path().join("to");
        fs::create_dir(&to).unwrap();
        Self { dir, to }
    }

    fn save(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn fails(&self, name: &str, bytes: &[u8]) -> Error {
        let error = unzip(&self.save(name, bytes), &self.to).unwrap_err();
        assert_eq!(names(&self.to), [""; 0], "nothing may be left");
        error
    }
}

/// `Builder` refuses unsafe names, so this writes the bytes itself.
fn tar_named(name: &str, data: &[u8]) -> Vec<u8> {
    let mut header = header(tar::EntryType::Regular, data.len() as u64);
    header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
    header.set_cksum();
    let mut out = header.as_bytes().to_vec();
    out.extend(data);
    out.resize(out.len().next_multiple_of(512) + 1024, 0);
    out
}

#[test]
fn paths_that_leave_the_folder_are_refused() {
    for name in ["../evil", "a/../../evil", "ok/..", "/../evil"] {
        let case = Case::new();
        let bytes = raw_zip(&[Raw::file("fine", b"1"), Raw::file(name, b"2")]);
        assert!(
            matches!(case.fails("a.zip", &bytes), Error::UnsafePath(_)),
            "{name}"
        );
        let tar = tar_named(name, b"2");
        assert!(
            matches!(case.fails("a.tar", &tar), Error::UnsafePath(_)),
            "{name}"
        );
        assert!(
            matches!(case.fails("a.tar.gz", &gzip(&tar)), Error::UnsafePath(_)),
            "{name}"
        );
        assert!(!case.dir.path().join("evil").exists());
    }
    // Windows separators can hide the same trick.
    let case = Case::new();
    let mut entry = Raw::file("..\\evil", b"2");
    entry.system = 0;
    assert!(matches!(
        case.fails("a.zip", &raw_zip(&[entry])),
        Error::UnsafePath(_)
    ));
}

#[test]
fn absolute_paths_land_inside() {
    let case = Case::new();
    let bytes = raw_zip(&[Raw::file("/tmp/x", b"1")]);
    let path = unzip(&case.save("a.zip", &bytes), &case.to).unwrap().path;
    assert_eq!(path, case.to.join("tmp"));
    assert_eq!(fs::read(path.join("x")).unwrap(), b"1");
}

#[test]
fn files_are_never_written_through_links() {
    let case = Case::new();
    let outside = case.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let target = outside.to_str().unwrap();
    let zip = raw_zip(&[Raw::link("l", target), Raw::file("l/evil", b"1")]);
    assert!(
        unzip(&case.save("a.zip", &zip), &case.to).is_ok(),
        "the link is left out"
    );
    let zip = raw_zip(&[Raw::link("l", "."), Raw::file("l/evil", b"1")]);
    fs::remove_dir_all(&case.to).unwrap();
    fs::create_dir(&case.to).unwrap();
    assert!(matches!(case.fails("b.zip", &zip), Error::Conflict(_)));

    let tar = tar_with(|b| {
        b.append_link(&mut header(tar::EntryType::Symlink, 0), "l", target)
            .unwrap();
        b.append_data(&mut header(tar::EntryType::Regular, 1), "l/evil", &b"1"[..])
            .unwrap();
    });
    let _ = unzip(&case.save("a.tar", &tar), &case.to);
    assert_eq!(names(&outside), [""; 0]);
}

#[test]
fn links_that_point_outside_are_left_out() {
    let case = Case::new();
    let bytes = raw_zip(&[
        Raw::file("d/file", b"1"),
        Raw::link("d/good", "file"),
        Raw::link("d/up", "../d/file"),
        Raw::link("absolute", "/etc/passwd"),
        Raw::link("d/above", "../../x"),
        // Each step looks harmless, but together they leave the folder.
        Raw::link("d/root", ".."),
        Raw::link("d/sneaky", "root/.."),
        // Nothing is there yet, but something could be later.
        Raw::link("d/later", "root/../not-there"),
        Raw::link("empty", ""),
    ]);
    let extracted = unzip(&case.save("a.zip", &bytes), &case.to).unwrap();
    assert_eq!(names(&extracted.path), ["file", "good", "root", "up"]);
    assert_eq!(extracted.notes.len(), 5, "{:?}", extracted.notes);
}

#[test]
fn hard_links_stay_inside() {
    let case = Case::new();
    let secret = case.save("secret", b"s");
    let tar = tar_with(|b| {
        b.append_data(&mut header(tar::EntryType::Regular, 3), "t/a", &b"abc"[..])
            .unwrap();
        b.append_link(&mut header(tar::EntryType::Link, 0), "t/b", "t/a")
            .unwrap();
        b.append_link(&mut header(tar::EntryType::Link, 0), "t/c", &secret)
            .unwrap();
    });
    let extracted = unzip(&case.save("a.tar", &tar), &case.to).unwrap();
    assert_eq!(names(&extracted.path), ["a", "b"]);
    assert_eq!(fs::read(extracted.path.join("b")).unwrap(), b"abc");
    assert_eq!(extracted.notes.len(), 1);
}

#[test]
fn a_false_size_or_checksum_is_an_error() {
    let case = Case::new();
    let good = Raw::file("a", b"hello");
    for bad in [
        Raw {
            crc: Some(1),
            ..good.clone()
        },
        Raw {
            size: Some(4),
            ..good.clone()
        },
        Raw {
            size: Some(6),
            ..good.clone()
        },
        Raw {
            size: Some(0),
            ..good.clone()
        },
        Raw {
            method: 8,
            ..good.clone()
        },
    ] {
        assert!(matches!(
            case.fails("a.zip", &raw_zip(&[bad])),
            Error::Damaged(_)
        ));
    }
}

#[test]
fn more_data_than_promised_is_not_written() {
    let case = Case::new();
    let zeros = vec![0u8; 50_000_000];
    let mut packed = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    std::io::Write::write_all(&mut packed, &zeros).unwrap();
    let mut bomb = Raw::file("bomb", &packed.finish().unwrap());
    bomb.method = 8;
    bomb.size = Some(10);
    assert!(matches!(
        case.fails("a.zip", &raw_zip(&[bomb])),
        Error::Damaged(_)
    ));
}

#[test]
fn entries_that_share_data_are_refused() {
    let case = Case::new();
    let first = Raw::file("a", b"hello");
    let second = Raw {
        offset: Some(0),
        ..Raw::file("b", b"hello")
    };
    assert!(matches!(
        case.fails("a.zip", &raw_zip(&[first, second])),
        Error::Damaged(_)
    ));
}

#[test]
fn what_we_cannot_open_is_named_before_anything_is_written() {
    let case = Case::new();
    let fine = Raw::file("fine", b"1");
    let locked = Raw {
        flags: 1,
        ..Raw::file("locked", b"2")
    };
    let error = case.fails("a.zip", &raw_zip(&[fine.clone(), locked]));
    assert!(matches!(error, Error::PasswordNeeded), "{error:?}");
    let wavpack = Raw {
        method: 97,
        ..Raw::file("p", b"2")
    };
    let error = case.fails("a.zip", &raw_zip(&[fine, wavpack]));
    assert!(error.to_string().contains("type 97"), "{error}");
}

#[test]
fn not_enough_space_is_noticed_first() {
    let case = Case::new();
    // Claims 4 GB each, many times over.
    let entries: Vec<_> = (0..60_000)
        .map(|i| Raw {
            size: Some(u32::MAX - 1),
            ..Raw::file(format!("f{i}"), b"")
        })
        .collect();
    let error = case.fails("a.zip", &raw_zip(&entries));
    assert!(matches!(error, Error::NoSpace { .. }), "{error}");
}

#[test]
fn names_that_collide_are_both_kept() {
    let case = Case::new();
    let bytes = raw_zip(&[Raw::file("a.txt", b"1"), Raw::file("a.txt", b"2")]);
    let extracted = unzip(&case.save("a.zip", &bytes), &case.to).unwrap();
    assert_eq!(names(&extracted.path), ["a 2.txt", "a.txt"]);
    assert_eq!(extracted.notes.len(), 1);

    let bytes = raw_zip(&[Raw::file("x", b"1"), Raw::file("x/y", b"2")]);
    fs::remove_dir_all(&extracted.path).unwrap();
    assert!(matches!(case.fails("b.zip", &bytes), Error::Conflict(_)));
}

#[test]
fn the_last_item_wins_in_a_tar() {
    let case = Case::new();
    let tar = tar_with(|b| {
        for data in ["old", "new"] {
            b.append_data(
                &mut header(tar::EntryType::Regular, 3),
                "t/a",
                data.as_bytes(),
            )
            .unwrap();
            b.append_link(&mut header(tar::EntryType::Symlink, 0), "t/l", data)
                .unwrap();
        }
    });
    let path = case.save("a.tar", &tar);
    let archive = Archive::open(&path, None, &Progress::new()).unwrap();
    assert_eq!(archive.entries.len(), 2);
    let extracted = unzip(&path, &case.to).unwrap();
    assert_eq!(fs::read(extracted.path.join("a")).unwrap(), b"new");
    assert_eq!(
        fs::read_link(extracted.path.join("l")).unwrap(),
        Path::new("new")
    );
}

#[test]
fn special_bits_and_devices_are_not_recreated() {
    let case = Case::new();
    let mut tool = Raw::file("t/tool", b"1");
    tool.attributes = 0o104_755 << 16;
    let extracted = unzip(&case.save("a.zip", &raw_zip(&[tool])), &case.to).unwrap();
    let Node::File { mode, .. } = &snapshot(&extracted.path)["tool"] else {
        panic!()
    };
    assert!(cfg!(windows) || *mode == 0o755);

    let tar = tar_with(|b| {
        b.append_data(&mut header(tar::EntryType::Regular, 1), "u/a", &b"1"[..])
            .unwrap();
        for (kind, name) in [
            (tar::EntryType::Char, "u/dev"),
            (tar::EntryType::Fifo, "u/pipe"),
        ] {
            b.append_data(&mut header(kind, 0), name, &b""[..]).unwrap();
        }
    });
    let extracted = unzip(&case.save("a.tar", &tar), &case.to).unwrap();
    assert_eq!(names(&extracted.path), ["a"]);
    assert_eq!(extracted.notes.len(), 2);
}

#[cfg(unix)]
#[test]
fn read_only_folders_work_at_every_level() {
    let case = Case::new();
    let entries = [
        Raw::folder("top/", 0o555),
        Raw::folder("top/in/", 0o555),
        Raw::file("top/in/file", b"1"),
    ];
    let extracted = unzip(&case.save("a.zip", &raw_zip(&entries)), &case.to).unwrap();
    let all = snapshot(&case.to);
    for name in ["top", "top/in"] {
        assert!(
            matches!(all[name], Node::Folder { mode: 0o555, .. }),
            "{name}"
        );
    }
    let two = [entries.as_slice(), &[Raw::file("other", b"2")]].concat();
    let both = unzip(&case.save("b.zip", &raw_zip(&two)), &case.to).unwrap();
    assert_eq!(names(&both.path), ["other", "top", "top/in", "top/in/file"]);
    // So the test folder can be deleted.
    for root in [extracted.path, both.path.join("top")] {
        chmod(&root, 0o755);
        chmod(root.join("in"), 0o755);
    }
}

#[test]
fn a_read_only_file_keeps_the_download_mark() {
    #[cfg(target_os = "macos")]
    {
        let case = Case::new();
        let mut file = Raw::file("f", b"1");
        file.attributes = 0o100_444 << 16;
        let path = case.save("a.zip", &raw_zip(&[file]));
        let xattr = |args: &[&str], path: &Path| {
            let output = std::process::Command::new("xattr")
                .args(args)
                .arg(path)
                .output();
            String::from_utf8(output.unwrap().stdout).unwrap()
        };
        xattr(&["-w", "com.apple.quarantine", "0083;1;x;"], &path);
        let extracted = unzip(&path, &case.to).unwrap().path;
        assert!(xattr(&["-p", "com.apple.quarantine"], &extracted).starts_with("0083"));
    }
}

#[test]
fn finder_extras_are_ignored() {
    let case = Case::new();
    let double = b"\0\x05\x16\x07rest";
    let bytes = raw_zip(&[
        Raw::file("t/a", b"1"),
        Raw::file("t/._a", double),
        Raw::file("t/._mine", b"not from Finder"),
        Raw::file("t/._b", b"1"),
        Raw::file("__MACOSX/t/._a", b"2"),
    ]);
    let path = unzip(&case.save("x.zip", &bytes), &case.to).unwrap().path;
    assert_eq!(names(&path), ["._b", "._mine", "a"]);
    assert_eq!(fs::read(path.join("._mine")).unwrap(), b"not from Finder");

    let tar = tar_with(|b| {
        for (name, data) in [("u/._a", &double[..]), ("u/._b", b"mine"), ("u/._c", b"")] {
            let mut header = header(tar::EntryType::Regular, data.len() as u64);
            b.append_data(&mut header, name, data).unwrap();
        }
    });
    let path = unzip(&case.save("x.tar", &tar), &case.to).unwrap().path;
    assert_eq!(names(&path), ["._b", "._c"]);
    assert_eq!(fs::read(path.join("._b")).unwrap(), b"mine");
}

#[test]
fn old_names_are_readable() {
    let case = Case::new();
    let mut windows = Raw::file(b"dir\\caf\x82.txt", b"1");
    windows.system = 0;
    windows.attributes = 0x20;
    let path = unzip(&case.save("x.zip", &raw_zip(&[windows])), &case.to)
        .unwrap()
        .path;
    assert_eq!(path, case.to.join("dir"));
    assert_eq!(names(&path), ["café.txt"]);
}

#[test]
fn empty_archives_are_fine() {
    let case = Case::new();
    for (name, bytes) in [
        ("e.zip", raw_zip(&[])),
        ("e.tar", vec![0; 1024]),
        ("e.tar.gz", gzip(&[0; 1024])),
    ] {
        let extracted = unzip(&case.save(name, &bytes), &case.to).unwrap();
        assert_eq!(names(&extracted.path), [""; 0], "{name}");
    }
}

#[test]
fn a_single_gz_file_is_named_after_the_archive() {
    let case = Case::new();
    let path = case.save("notes.txt.gz", &[gzip(b"hello "), gzip(b"again")].concat());
    let archive = Archive::open(&path, None, &Progress::new()).unwrap();
    assert_eq!(
        (archive.format, archive.entries[0].size),
        (Format::Packed(Packing::Gz), 11)
    );
    archive.test(&Progress::new()).unwrap();
    let extracted = unzip(&path, &case.to).unwrap().path;
    assert_eq!(extracted, case.to.join("notes.txt"));
    assert_eq!(fs::read(extracted).unwrap(), b"hello again");
}

#[test]
fn other_files_are_recognised_as_such() {
    let case = Case::new();
    for bytes in [
        &b""[..],
        b"x",
        b"hello world",
        &[0; 5000],
        &noise(1, 100_000),
    ] {
        assert!(matches!(case.fails("a.zip", bytes), Error::NotAnArchive));
    }
    let error = Archive::open(&case.to, None, &Progress::new())
        .err()
        .unwrap();
    assert!(matches!(error, Error::NotAnArchive));
}

/// Every archive format, cut off at every kind of place, must give an error and leave nothing.
#[test]
fn cut_off_archives_are_errors() {
    let case = Case::new();
    let tar = tar_with(|b| {
        for i in 0..5 {
            let data = noise(i, 3000);
            b.append_data(
                &mut header(tar::EntryType::Regular, 3000),
                format!("t/{i}"),
                &data[..],
            )
            .unwrap();
        }
    });
    let zip = raw_zip(
        &(0..5)
            .map(|i| Raw::file(format!("t/{i}"), &noise(i, 3000)))
            .collect::<Vec<_>>(),
    );
    let targz = gzip(&tar);
    for cut in (1..zip.len()).step_by(97) {
        case.fails("a.zip", &zip[..cut]);
    }
    for cut in (1..targz.len()).step_by(97) {
        case.fails("a.tar.gz", &targz[..cut]);
    }
    // A TAR cut exactly between two items can't be told from a complete one.
    for cut in (100..5 * 3584).step_by(97).filter(|c| c % 3584 != 0) {
        case.fails("a.tar", &tar[..cut]);
    }
}

#[test]
fn a_huge_name_in_a_tar_does_not_use_huge_memory() {
    let case = Case::new();
    let mut long = header(tar::EntryType::GNULongName, 1 << 30);
    long.as_old_mut().name[..13].copy_from_slice(b"././@LongLink");
    long.set_cksum();
    let mut tar = long.as_bytes().to_vec();
    tar.resize(20 << 20, b'a');
    assert!(matches!(
        case.fails("a.tar.gz", &gzip(&tar)),
        Error::Damaged(_)
    ));
}

/// Every new format, cut off at every kind of place.
#[test]
fn cut_off_archives_of_all_kinds_are_errors() {
    let case = Case::new();
    let input = case.save("data", &noise(5, 9000));
    let archive = case.dir.path().join("whole");
    for format in MakeFormat::ALL.into_iter().chain(MakeFormat::SINGLE) {
        let options = Options {
            format,
            ..replacing()
        };
        create(&archive, &[&input], &options, &Progress::new()).unwrap();
        let whole = fs::read(&archive).unwrap();
        // A plain TAR ends with zeros. Without them, everything is still there.
        let end = match format {
            MakeFormat::Tar => 512 + 9000,
            _ => whole.len(),
        };
        for cut in (1..end).step_by(487) {
            case.fails("cut", &whole[..cut]);
        }
    }
    use_rar_helper(env!("CARGO_BIN_EXE_boomzip"));
    let rar = fs::read(sample("m5_max.rar")).unwrap();
    for cut in (1..rar.len() - 40).step_by(1487) {
        case.fails("cut", &rar[..cut]);
    }
}

/// An archive can claim to need any amount of memory. It must not get it.
#[test]
fn requests_for_huge_memory_are_refused() {
    let case = Case::new();
    let with_crc = |data: &[u8]| [data, &crc32fast::hash(data).to_le_bytes()].concat();
    let xz = [
        &b"\xfd7zXZ\0"[..],
        &with_crc(&[0, 1]),
        // One LZMA2 filter with the largest dictionary there is: 4 GB.
        &with_crc(&[2, 0, 0x21, 1, 40, 0, 0, 0]),
        &[0; 600],
    ]
    .concat();
    let zst = [&[0x28, 0xb5, 0x2f, 0xfd, 0, 0xf8][..], &[0; 600]].concat();
    for (name, bytes) in [("a.xz", &xz), ("a.zst", &zst)] {
        let error = case.fails(name, bytes);
        assert!(matches!(error, Error::TooMuchMemory), "{name}: {error:?}");
    }
    let mut lzma = Raw::file(
        "a",
        &[9, 20, 5, 0, 0x5d, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0],
    );
    lzma.method = 14;
    lzma.size = Some(100);
    let error = case.fails("a.zip", &raw_zip(&[lzma]));
    assert!(matches!(error, Error::TooMuchMemory), "{error:?}");
}

#[test]
fn more_memory_can_be_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("a.zst");
    // One block as it is, in a frame that wants 2 GB for looking back.
    let block = |n: u32| (n << 3 | 1).to_le_bytes();
    let bytes = [
        &[0x28, 0xb5, 0x2f, 0xfd, 0, 21 << 3],
        &block(5)[..3],
        b"hello",
    ]
    .concat();
    fs::write(&archive, bytes).unwrap();
    let error = Archive::open(&archive, None, &Progress::new()).err();
    assert!(matches!(error, Some(Error::TooMuchMemory)), "{error:?}");
    let progress = Progress::new();
    progress.allow_memory();
    let opened = Archive::open(&archive, None, &progress).unwrap();
    // The archive remembers it.
    let extracted = opened.extract(dir.path(), None, Existing::Fail, &Progress::new());
    assert_eq!(fs::read(extracted.unwrap().path).unwrap(), b"hello");
}

/// Changes random bytes. Whatever happens, it must be an error or a complete result, never a
/// crash, a hang or a file outside the folder. `FUZZ_ROUNDS` sets how long to try, and `FUZZ_RAR`
/// damages only RAR files.
#[test]
fn random_damage_is_handled() {
    let rounds: u64 = std::env::var("FUZZ_ROUNDS").map_or(3000, |r| r.parse().unwrap());
    let only_rar = std::env::var_os("FUZZ_RAR").is_some();
    let case = Case::new();
    let tree = case.dir.path().join("src");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::write(tree.join("text"), "hello world ".repeat(300)).unwrap();
    fs::write(tree.join("sub/noise"), noise(1, 700)).unwrap();
    symlink("text", tree.join("link"));
    let archive = case.dir.path().join("seed.zip");
    zip(&archive, std::slice::from_ref(&tree)).unwrap();
    let ours = fs::read(&archive).unwrap();
    let tar = tar_with(|b| {
        b.append_data(
            &mut header(tar::EntryType::Regular, 3000),
            "t/a",
            &noise(2, 3000)[..],
        )
        .unwrap();
        b.append_data(
            &mut header(tar::EntryType::Regular, 1),
            "t/".to_owned() + &"n".repeat(150),
            &b"1"[..],
        )
        .unwrap();
        b.append_link(&mut header(tar::EntryType::Symlink, 0), "t/l", "a")
            .unwrap();
        b.append_link(&mut header(tar::EntryType::Link, 0), "t/h", "t/a")
            .unwrap();
    });
    let hand_made = raw_zip(&[
        Raw::folder("d/", 0o755),
        Raw::file("d/a", b"abc"),
        Raw::link("l", "d/a"),
    ]);
    let mut seeds = vec![ours, gzip(&tar), tar, hand_made];
    for (format, password) in [
        (MakeFormat::SevenZip, None),
        (MakeFormat::Zip, Some(Password::new("pw"))),
        (MakeFormat::TarXz, None),
        (MakeFormat::TarZst, None),
    ] {
        let options = Options {
            format,
            password,
            level: Level::Fast,
            ..replacing()
        };
        create(&archive, &[&tree], &options, &Progress::new()).unwrap();
        seeds.push(fs::read(&archive).unwrap());
    }
    // These take longer, because each needs a process of its own.
    let rar: Vec<_> = ["flat_links.rar", "solid.rar", "compressed_text_rar300.rar"]
        .map(|name| fs::read(sample(name)).unwrap())
        .into();
    use_rar_helper(env!("CARGO_BIN_EXE_boomzip"));

    let random = noise(std::process::id().into(), rounds as usize * 44);
    let mut random = random
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize);
    let mut opened = 0;
    for round in 0..rounds {
        let seeds = if only_rar || round % 20 == 0 {
            &rar
        } else {
            &seeds
        };
        let mut bytes = seeds[random.next().unwrap() % seeds.len()].clone();
        for _ in 0..1 + random.next().unwrap() % 4 {
            let at = random.next().unwrap() % bytes.len();
            bytes[at] = random.next().unwrap() as u8;
        }
        let path = case.save("damaged", &bytes);
        let progress = Progress::new();
        if let Ok(archive) = Archive::open(&path, None, &progress) {
            opened += 1;
            archive.unlock(Password::new("pw"));
            let _ = archive.test(&progress);
            match archive.extract(&case.to, None, Existing::KeepBoth, &progress) {
                Ok(_) => {
                    fs::remove_dir_all(&case.to)
                        .or_else(|_| {
                            std::process::Command::new("chmod")
                                .args(["-R", "u+rwx"])
                                .arg(&case.to)
                                .status()?;
                            fs::remove_dir_all(&case.to)
                        })
                        .unwrap();
                    fs::create_dir(&case.to).unwrap();
                }
                Err(_) => assert_eq!(names(&case.to), [""; 0]),
            }
        }
        let mut around = fs::read_dir(case.dir.path()).unwrap();
        assert!(
            around.by_ref().count() == 4,
            "something was written outside"
        );
    }
    assert!(
        opened > rounds / 20,
        "the test should get past the first check"
    );
}
