//! Every format boomzip makes or opens, also together with other programs.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use boomzip::{
    Archive, Error, Existing, Format, IfExists, Kind, LeaveOut, Level, MakeFormat, Options,
    Packing, Password, Progress, Selection, create, looks_like_archive, use_rar_helper,
};
use common::*;
use tempfile::{TempDir, tempdir};

fn new_folder(dir: &TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::create_dir(&path).unwrap();
    path
}

fn make_folder(place: &Path, name: &str) -> PathBuf {
    let path = place.join(name);
    fs::create_dir(&path).unwrap();
    path
}

fn make(folder: &Path, name: &str, input: &Path, options: Options) -> PathBuf {
    let path = folder.join(name);
    let format = MakeFormat::from_name(name).unwrap();
    let options = Options { format, ..options };
    let created = create(&path, &[input], &options, &Progress::new()).unwrap();
    assert!(created.notes.is_empty(), "{:?}", created.notes);
    path
}

/// Compares two folders, and says which item differs.
fn assert_same(before: &Path, after: &Path) {
    // `bsdtar` spells accents as separate characters, which macOS treats as the same name.
    let after: BTreeMap<_, _> = snapshot(after)
        .into_iter()
        .map(|(name, node)| (name.replace("i\u{308}", "ï"), node))
        .collect();
    let before = snapshot(before);
    for (name, node) in &before {
        assert!(after.get(name) == Some(node), "{name} differs");
    }
    assert_eq!(before.len(), after.len());
}

fn crc_of(path: &Path) -> u32 {
    crc32fast::hash(&fs::read(path).unwrap())
}

#[test]
fn every_format_survives_a_round_trip() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    std::thread::scope(|scope| {
        for (number, format) in MakeFormat::ALL.into_iter().enumerate() {
            let (dir, tree) = (&dir, &tree);
            scope.spawn(move || {
                for level in [Level::Fast, Level::Normal, Level::Best] {
                    let name = format!("{number}-{level:?}{}", format.ending());
                    let options = Options {
                        level,
                        ..Options::default()
                    };
                    let archive = make(dir.path(), &name, tree, options);
                    assert!(looks_like_archive(&archive));
                    let to = new_folder(dir, &format!("to-{name}"));
                    let extracted = unzip(&archive, &to).unwrap();
                    assert!(extracted.notes.is_empty(), "{:?}", extracted.notes);
                    assert_same(tree, &extracted.path);
                    let progress = Progress::new();
                    let opened = Archive::open(&archive, None, &progress).unwrap();
                    opened.test(&progress).unwrap();
                    assert_eq!(progress.fraction(), Some(1.0), "{name}");
                }
            });
        }
    });
}

#[test]
fn passwords_protect_and_open() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let password = "pässwörd 🔑";
    for (number, (name, hide_names)) in [("a.zip", false), ("a.7z", false), ("b.7z", true)]
        .into_iter()
        .enumerate()
    {
        let options = Options {
            password: Some(Password::new(password)),
            hide_names,
            level: Level::Fast,
            ..Options::default()
        };
        let archive = make(dir.path(), name, &tree, options);
        let bytes = fs::read(&archive).unwrap();
        let shows = |text: &str| {
            let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let has = |part: &[u8]| bytes.windows(part.len()).any(|w| w == part);
            has(text.as_bytes()) || has(&wide)
        };
        assert!(!shows("hello world"), "{name} shows contents");
        assert_eq!(
            shows("dangling"),
            number == 0,
            "{name} compresses or hides names"
        );

        let to = new_folder(&dir, &format!("to {number}"));
        let progress = Progress::new();
        match Archive::open(&archive, None, &progress) {
            Ok(opened) => {
                assert!(!hide_names);
                let locked = |e: &&boomzip::Entry| e.kind == Kind::File && e.size > 0;
                assert!(opened.entries.iter().filter(locked).all(|e| e.locked));
                assert!(matches!(
                    opened.extract(&to, None, Existing::KeepBoth, &progress),
                    Err(Error::PasswordNeeded)
                ));
                assert!(matches!(opened.test(&progress), Err(Error::PasswordNeeded)));
                // One open archive can be tried again with another password.
                opened.unlock(Password::new("wrong"));
                assert!(matches!(
                    opened.extract(&to, None, Existing::KeepBoth, &progress),
                    Err(Error::WrongPassword)
                ));
                assert_eq!(names(&to), [""; 0]);
                opened.unlock(Password::new(password));
                opened.test(&progress).unwrap();
            }
            Err(error) => assert!(hide_names && matches!(error, Error::PasswordNeeded)),
        }
        assert!(matches!(
            unlock(&archive, &to, Some("wrong")),
            Err(Error::WrongPassword)
        ));
        let extracted = unlock(&archive, &to, Some(password)).unwrap();
        assert_same(&tree, &extracted.path);
    }
}

/// 7-Zip is the judge for 7z, AES and the old encryption. Its name differs between systems.
fn seven_zip(args: &[&str], folder: &Path) -> bool {
    let known = ["7zz", "7z", r"C:\Program Files\7-Zip\7z.exe"];
    let found = known
        .into_iter()
        .find(|name| std::process::Command::new(name).output().is_ok());
    match found {
        Some(name) => run(name, args, folder),
        None if cfg!(target_os = "linux") => panic!("CI needs 7-Zip"),
        None => false,
    }
}

#[test]
fn other_programs_open_what_we_make() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let password = Options {
        password: Some(Password::new("secret")),
        ..Options::default()
    };
    let hidden = Options {
        hide_names: true,
        ..password.clone()
    };
    for name in ["a.tar.gz", "a.tar.xz", "a.tar.zst", "a.7z"] {
        make(dir.path(), name, &tree, Options::default());
        let to = new_folder(&dir, &format!("by tar {name}"));
        // Some versions of `tar` know fewer formats than others, but macOS and CI have this one.
        if run("bsdtar", &["-xpf", &format!("../{name}")], &to) {
            assert_same(&tree, &to.join("sample"));
        }
    }
    for (program, name) in [
        ("gzip", "a.tar.gz"),
        ("xz", "a.tar.xz"),
        ("zstd", "a.tar.zst"),
    ] {
        run(program, &["-t", "-q", name], dir.path());
    }

    make(dir.path(), "locked.zip", &tree, password.clone());
    make(dir.path(), "locked.7z", &tree, password);
    make(dir.path(), "hidden.7z", &tree, hidden);
    for name in ["a.7z", "locked.zip", "locked.7z", "hidden.7z"] {
        let archive = dir.path().join(name);
        let archive = archive.to_str().unwrap();
        if !seven_zip(&["t", "-psecret", archive], dir.path()) {
            return;
        }
        let to = new_folder(&dir, &format!("by 7-Zip {name}"));
        // It refuses links that contain `..`, even harmless ones.
        let without = "-x!sample/deep/link";
        seven_zip(&["x", "-psecret", "-y", without, archive], &to);
        // 7-Zip doesn't restore all times of folders and links, so this compares contents.
        for (path, node) in snapshot(&tree) {
            if let Node::File { data, .. } = node {
                assert!(
                    fs::read(to.join("sample").join(&path)).unwrap() == data,
                    "{path}"
                );
            }
        }
    }
}

#[test]
fn we_open_what_other_programs_make() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let folder = dir.path();
    let mut made: Vec<(String, Option<&str>)> = Vec::new();
    for (name, options) in [
        ("a.tar.xz", "-J"),
        ("a.tar.bz2", "-j"),
        ("a.tgz", "-z"),
        ("a.tar.zst", "--zstd"),
    ] {
        if run("bsdtar", &["-c", options, "-f", name, "sample"], folder) {
            made.push((name.into(), None));
        }
    }
    for method in ["copy", "deflate", "bzip2", "lzma1", "lzma2", "ppmd"] {
        let name = format!("{method}.7z");
        let option = format!("7zip:compression={method}");
        let args = [
            "-c",
            "--format",
            "7zip",
            "--options",
            &option,
            "-f",
            &name,
            "sample",
        ];
        if run("bsdtar", &args, folder) {
            made.push((name, None));
        }
    }
    // Every combination 7-Zip offers that the spec promises.
    let mut switches: Vec<(String, Vec<String>, Option<&str>)> = Vec::new();
    for method in ["LZMA", "LZMA2", "PPMd", "BZip2", "Deflate", "Copy"] {
        let option = format!("-m0={method}");
        switches.push((format!("z-{method}.7z"), vec![option.clone()], None));
        let locked = vec![option, "-psecret".into()];
        switches.push((format!("p-{method}.7z"), locked, Some("secret")));
    }
    for (name, options) in [
        ("hidden.7z", vec!["-psecret", "-mhe=on"]),
        ("single.7z", vec!["-ms=off", "-psecret"]),
        ("x86.7z", vec!["-m0=BCJ", "-m1=LZMA2"]),
        ("bcj2.7z", vec!["-mf=BCJ2"]),
        ("delta.7z", vec!["-m0=Delta:4", "-m1=LZMA2"]),
        ("aes256.zip", vec!["-tzip", "-psecret", "-mem=AES256"]),
        ("aes128.zip", vec!["-tzip", "-psecret", "-mem=AES128"]),
        ("old.zip", vec!["-tzip", "-psecret", "-mem=ZipCrypto"]),
        ("d64.zip", vec!["-tzip", "-mm=Deflate64"]),
        ("bz.zip", vec!["-tzip", "-mm=BZip2"]),
        ("lzma.zip", vec!["-tzip", "-mm=LZMA"]),
        ("parts.7z", vec!["-v1m"]),
        ("parts.zip", vec!["-tzip", "-v1m"]),
    ] {
        let password = options.contains(&"-psecret").then_some("secret");
        let options = options.into_iter().map(String::from).collect();
        switches.push((name.into(), options, password));
    }
    for (name, options, password) in switches {
        let mut args = vec!["a", "-mx=3", "-snl", "-bd"];
        args.extend(options.iter().map(String::as_str));
        args.extend([name.as_str(), "sample"]);
        if !seven_zip(&args, folder) {
            break;
        }
        let parts = options.iter().any(|o| o.starts_with("-v"));
        let name = if parts { name + ".001" } else { name };
        made.push((name, password));
    }
    // The tools that make split ZIP files as `.z01`, and the old encryption.
    let old_tools = [
        (
            "info.zip",
            vec!["-q", "-r", "-y", "-P", "secret"],
            Some("secret"),
        ),
        ("split.zip", vec!["-q", "-r", "-y", "-s", "1m"], None),
    ];
    for (name, mut args, password) in old_tools {
        args.extend([name, "sample"]);
        if cfg!(unix) && run("zip", &args, folder) {
            made.push((name.into(), password));
        }
    }
    if cfg!(unix) {
        assert!(made.len() > 10, "{made:?}");
    }

    for (number, (name, password)) in made.into_iter().enumerate() {
        let to = new_folder(&dir, &format!("to {number}"));
        let extracted = unlock(&folder.join(&name), &to, password)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        for (path, node) in snapshot(&tree) {
            let same = match &node {
                Node::File { data, .. } => {
                    fs::read(extracted.path.join(&path)).is_ok_and(|d| d == *data)
                }
                // 7-Zip follows links in ZIP files on some systems.
                Node::Link(target) => {
                    fs::read_link(extracted.path.join(&path)).is_ok_and(|t| t == *target)
                        || !name.contains("tar")
                }
                Node::Folder { .. } => extracted.path.join(&path).is_dir(),
            };
            assert!(same, "{name}: {path} differs");
        }
    }
}

#[test]
fn single_compressed_files_open() {
    let dir = tempdir().unwrap();
    let text = "hello world\n".repeat(50_000);
    for (program, ending, packing) in [
        ("gzip", "gz", Packing::Gz),
        ("bzip2", "bz2", Packing::Bz2),
        ("xz", "xz", Packing::Xz),
        ("zstd", "zst", Packing::Zst),
    ] {
        let input = dir.path().join(format!("{ending}.txt"));
        fs::write(&input, &text).unwrap();
        if !run(program, &["-k", input.to_str().unwrap()], dir.path()) {
            continue;
        }
        let archive = dir.path().join(format!("{ending}.txt.{ending}"));
        let opened = Archive::open(&archive, None, &Progress::new()).unwrap();
        assert_eq!(opened.format, Format::Packed(packing));
        assert_eq!(opened.entries[0].size, text.len() as u64);
        let to = new_folder(&dir, ending);
        let extracted = unzip(&archive, &to).unwrap();
        assert_eq!(extracted.path, to.join(format!("{ending}.txt")));
        assert!(fs::read_to_string(&extracted.path).unwrap() == text);
    }
}

#[test]
fn rar_files_open() {
    let samples: [(&str, &[(&str, u32)]); 13] = [
        ("AUDIO.RAR", &[("", 0x713e_f34b)]),
        ("compressed_text_rar300.rar", &[("", 0x6a0d_746d)]),
        (
            "encrypted_members_multivol.part1.rar",
            &[
                ("m1.bin", 0x2d62_b28b),
                ("m2.bin", 0x9ac9_e626),
                ("m3.bin", 0xe804_5ecc),
                ("m4.bin", 0x64c8_dbc2),
            ],
        ),
        // Any part opens the whole.
        (
            "encrypted_members_multivol.part3.rar",
            &[("m4.bin", 0x64c8_dbc2)],
        ),
        ("encrypted_multivol_rar300.rar", &[("", 0xddc9_5682)]),
        ("encrypted_multivol_rar300.r00", &[("", 0xddc9_5682)]),
        ("filter_e8.rar", &[("", 0xe0f3_971f)]),
        ("header_encrypted.rar", &[("", 0x83b2_7227)]),
        ("m5_max.rar", &[("", 0xddc9_5682)]),
        ("password_aes.rar", &[("", 0x83b2_7227)]),
        ("ppmd_lorem_rar300.rar", &[("", 0xc119_b4e5)]),
        ("readme_154_password.rar", &[("", 0x509e5e3c)]),
        (
            "rar723_unix_defaults.rar",
            &[("first.txt", 0x6e89_3491), ("second.txt", 0x1fad_f9ce)],
        ),
    ];
    let dir = tempdir().unwrap();
    for (number, (name, files)) in samples.into_iter().enumerate() {
        let to = new_folder(&dir, &number.to_string());
        let extracted = unlock(&sample(name), &to, Some("password"))
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        for (file, crc) in files {
            let path = match *file {
                "" => extracted.path.clone(),
                file => extracted.path.join(file),
            };
            assert_eq!(crc_of(&path), *crc, "{name} {file}");
        }
        let progress = Progress::new();
        let password = Password::new("password");
        Archive::open(&sample(name), Some(&password), &progress)
            .unwrap()
            .test(&progress)
            .unwrap();
        assert_eq!(progress.fraction(), Some(1.0), "{name}");
    }
}

#[test]
fn rar_passwords_links_and_selections() {
    use_rar_helper(env!("CARGO_BIN_EXE_boomzip"));
    let dir = tempdir().unwrap();
    let to = new_folder(&dir, "to");
    for name in [
        "header_encrypted.rar",
        "password_aes.rar",
        "readme_154_password.rar",
        "encrypted_multivol_rar300.rar",
    ] {
        let error = unzip(&sample(name), &to).unwrap_err();
        assert!(matches!(error, Error::PasswordNeeded), "{name}: {error:?}");
        let error = unlock(&sample(name), &to, Some("wrong")).unwrap_err();
        assert!(matches!(error, Error::WrongPassword), "{name}: {error:?}");
        assert_eq!(names(&to), [""; 0]);
    }

    let extracted = unzip(&sample("flat_links.rar"), &to).unwrap();
    assert_eq!(extracted.notes.len(), 1, "{:?}", extracted.notes);
    assert!(extracted.notes[0].contains("a/abs.txt"));
    for same in ["c/target.txt", "b/hard.txt", "b/copy.txt", "a/sym.txt"] {
        assert_eq!(crc_of(&extracted.path.join(same)), 0x869a_d78b, "{same}");
    }

    let progress = Progress::new();
    let solid = Archive::open(&sample("solid.rar"), None, &progress).unwrap();
    let only = Selection {
        folder: String::new(),
        names: ["tiny.txt".to_owned()].into(),
    };
    let extracted = solid
        .extract(&to, Some(&only), Existing::KeepBoth, &progress)
        .unwrap();
    assert_eq!(extracted.path, to.join("tiny.txt"));
    assert_eq!(crc_of(&extracted.path), 0xd27b_5891);

    // A missing part is named.
    let part = "encrypted_members_multivol.part1.rar";
    fs::copy(sample(part), dir.path().join(part)).unwrap();
    let error = unlock(&dir.path().join(part), &to, Some("password")).unwrap_err();
    let Error::MissingPart(missing) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(missing, "encrypted_members_multivol.part2.rar");
}

/// Cuts a file into `name.001`, `name.002` and so on.
fn cut(archive: &Path, size: usize) -> Vec<PathBuf> {
    let bytes = fs::read(archive).unwrap();
    let parts = bytes.chunks(size).enumerate().map(|(i, part)| {
        let path = format!("{}.{:03}", archive.display(), i + 1);
        fs::write(&path, part).unwrap();
        path.into()
    });
    let parts = parts.collect();
    fs::remove_file(archive).unwrap();
    parts
}

#[test]
fn split_archives_open_from_any_part() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    for format in MakeFormat::ALL {
        let name = format!("whole{}", format.ending());
        let parts = cut(&make(dir.path(), &name, &tree, Options::default()), 777_777);
        assert!(parts.len() > 3);
        for (number, part) in [&parts[0], &parts[2]].into_iter().enumerate() {
            assert!(looks_like_archive(part));
            let to = new_folder(&dir, &format!("{name} {number}"));
            let extracted = unzip(part, &to).unwrap();
            assert_same(&tree, &extracted.path);
        }
        fs::remove_file(&parts[1]).unwrap();
        let to = new_folder(&dir, &format!("{name} missing"));
        let error = unzip(&parts[0], &to).unwrap_err();
        let Error::MissingPart(missing) = error else {
            panic!("{error:?}");
        };
        assert_eq!(missing, format!("{name}.002"));
    }
}

#[test]
fn a_selection_works_in_every_format() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let selection = Selection {
        folder: "sample/deep".into(),
        names: [
            "er".to_owned(),
            "link".to_owned(),
            "noise-1048575".to_owned(),
        ]
        .into(),
    };
    for format in MakeFormat::ALL {
        let name = format!("a{}", format.ending());
        let archive = make(dir.path(), &name, &tree, Options::default());
        let to = new_folder(&dir, &format!("to {name}"));
        let progress = Progress::new();
        let opened = Archive::open(&archive, None, &progress).unwrap();
        let extracted = opened
            .extract(&to, Some(&selection), Existing::KeepBoth, &progress)
            .unwrap();
        let path = extracted.path;
        let mut found: Vec<_> = fs::read_dir(&path)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        found.sort();
        // `link` leads to a file that was not chosen, so it would lead outside.
        assert_eq!(found, ["er", "noise-1048575"], "{name}");
        assert_eq!(extracted.notes.len(), 1);
        assert!(extracted.notes[0].contains("link"));
        assert_same(&tree.join("deep/er"), &path.join("er"));
    }
}

#[test]
fn junk_is_left_out_only_when_asked() {
    let dir = tempdir().unwrap();
    let tree = new_folder(&dir, "project");
    for folder in [".git/objects", "node_modules/x", "src"] {
        fs::create_dir_all(tree.join(folder)).unwrap();
        fs::write(tree.join(folder).join("file"), "x").unwrap();
    }
    let list = |junk, names: &str| {
        let archive = dir.path().join("a.zip");
        let options = Options {
            leave_out: LeaveOut {
                junk,
                names: LeaveOut::names_in(names),
            },
            if_exists: IfExists::Replace,
            ..Options::default()
        };
        let created = create(&archive, &[&tree], &options, &Progress::new()).unwrap();
        let opened = Archive::open(&archive, None, &Progress::new()).unwrap();
        (opened.entries.len(), created.notes)
    };
    assert_eq!(list(false, ""), (9, vec![]));
    // What was chosen itself stays, whatever its name.
    let (count, notes) = list(false, "SRC, proj*");
    assert_eq!((count, &*notes[0]), (7, "Left out “src”."));
    assert_eq!(list(false, "f*").0, 6);
    let (count, notes) = list(true, "");
    assert_eq!(count, 3);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].starts_with("Left out 2 items"), "{notes:?}");
}

/// Cancelling at any moment leaves nothing behind, whichever threads were busy.
#[test]
fn cancelling_leaves_nothing_in_any_format() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let to = new_folder(&dir, "to");
    for format in MakeFormat::ALL {
        for delay in [0, 1, 5, 20] {
            let options = Options {
                format,
                ..Options::default()
            };
            let archive = to.join(format!("a{}", format.ending()));
            let progress = Progress::new();
            let result = std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    progress.cancel();
                });
                create(&archive, &[&tree], &options, &progress)
            });
            match result {
                Ok(_) => fs::remove_file(&archive).unwrap(),
                Err(error) => assert!(matches!(error, Error::Cancelled), "{error:?}"),
            }
            assert_eq!(names(&to), [""; 0], "{format:?}");
        }
    }
}

/// 7z and XZ read a file long before they have compressed it. The progress has to show the slow
/// part, and cancelling must not wait for it.
#[test]
fn progress_and_cancelling_follow_the_compressor() {
    use std::time::{Duration, Instant};
    let dir = tempdir().unwrap();
    let input = dir.path().join("in.txt");
    let text: Vec<u8> = noise(5, 30_000_000).iter().map(|b| b % 16 + 65).collect();
    fs::write(&input, text).unwrap();
    let to = new_folder(&dir, "to");
    for format in [MakeFormat::SevenZip, MakeFormat::TarXz, MakeFormat::Xz] {
        let options = Options {
            format,
            level: Level::Fast,
            ..Options::default()
        };
        let archive = to.join(format!("a{}", format.ending()));
        // Does `then` when the progress gets to `at`. Returns the result, how long it took, and
        // how much of that was after that point.
        let make = |at: f32, then: &(dyn Fn(&Progress) + Sync)| {
            let progress = Progress::new();
            let start = Instant::now();
            std::thread::scope(|scope| {
                let reached = scope.spawn(|| {
                    while progress.fraction().is_none_or(|f| f < at) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    then(&progress);
                    Instant::now()
                });
                let result = create(&archive, &[&input], &options, &progress);
                let end = Instant::now();
                let after = end.saturating_duration_since(reached.join().unwrap());
                (result, end - start, after)
            })
        };
        let (result, whole, after) = make(0.95, &|_| {});
        result.unwrap();
        fs::remove_file(&archive).unwrap();
        assert!(
            after < whole / 2,
            "{format:?}: {after:?} of {whole:?} at 95%"
        );

        let (result, _, after) = make(0.01, &|progress| progress.cancel());
        assert!(matches!(result, Err(Error::Cancelled)), "{format:?}");
        assert!(
            after < whole / 2,
            "{format:?}: {after:?} of {whole:?} to stop"
        );
        assert_eq!(names(&to), [""; 0]);
    }
}

/// 7-Zip can make these.
#[test]
fn zip_files_with_ppmd() {
    let dir = tempdir().unwrap();
    let to = new_folder(&dir, "to");
    let text = "All happy families are alike. ".repeat(5000).into_bytes();
    for (order, memory, restore) in [(8, 16, 0), (16, 1, 1), (2, 256, 0)] {
        let method = ppmd_rust::RestoreMethod::from(restore);
        for has_mark in [false, true] {
            let mut encoder =
                ppmd_rust::Ppmd8Encoder::new(Vec::new(), order, memory << 20, method).unwrap();
            std::io::Write::write_all(&mut encoder, &text).unwrap();
            let head = ((order - 1) | ((memory - 1) << 4) | (restore << 12)) as u16;
            let packed = [&head.to_le_bytes()[..], &encoder.finish(has_mark).unwrap()].concat();
            let mut item = Raw::file("a", &packed);
            item.method = 98;
            item.size = Some(text.len() as u32);
            item.crc = Some(crc32fast::hash(&text));
            let archive = dir.path().join("p.zip");
            fs::write(&archive, raw_zip(&[item])).unwrap();
            let extracted = unzip(&archive, &to).unwrap();
            assert_eq!(fs::read(extracted.path).unwrap(), text);

            // Damage is noticed, whatever it does to the model.
            let random = noise(u64::from(order), 60);
            for bytes in random.chunks(3) {
                let mut packed = packed.clone();
                let at = usize::from(u16::from_le_bytes([bytes[0], bytes[1]])) % packed.len();
                packed[at] ^= bytes[2] | 1;
                let mut item = Raw::file("a", &packed);
                item.method = 98;
                item.size = Some(text.len() as u32);
                item.crc = Some(crc32fast::hash(&text));
                fs::write(&archive, raw_zip(&[item])).unwrap();
                if let Ok(extracted) = unzip(&archive, &to) {
                    assert_eq!(fs::read(extracted.path).unwrap(), text);
                }
            }
        }
    }
    let file = dir.path().join("text");
    fs::write(&file, &text).unwrap();
    if run("7z", &["a", "-mm=PPMd", "z.zip", "text"], dir.path()) {
        let extracted = unzip(&dir.path().join("z.zip"), &to).unwrap();
        assert_eq!(fs::read(extracted.path).unwrap(), text);
    }
}

/// Links in RAR 4 files, whose headers are written by hand here. Nothing in them is compressed.
#[cfg(unix)]
#[test]
fn links_in_old_rar_files() {
    use_rar_helper(env!("CARGO_BIN_EXE_boomzip"));
    let block = |kind: u8, flags: u16, rest: &[u8]| {
        let size = (rest.len() + 7) as u16;
        let head = [&[kind][..], &flags.to_le_bytes(), &size.to_le_bytes(), rest].concat();
        [&(crc32fast::hash(&head) as u16).to_le_bytes()[..], &head].concat()
    };
    let item = |name: &str, mode: u32, data: &[u8], crc: u32| {
        let mut rest = Vec::new();
        rest.extend((data.len() as u32).to_le_bytes());
        rest.extend((data.len() as u32).to_le_bytes());
        rest.push(3);
        rest.extend(crc.to_le_bytes());
        rest.extend([0, 0, 0x21, 0x50, 20, 0x30]);
        rest.extend((name.len() as u16).to_le_bytes());
        rest.extend(mode.to_le_bytes());
        rest.extend(name.as_bytes());
        [block(0x74, 0x8000, &rest), data.to_vec()].concat()
    };
    let good = |name, mode, data: &[u8]| item(name, mode, data, crc32fast::hash(data));
    let rar = [
        b"Rar!\x1a\x07\0".to_vec(),
        block(0x73, 0, &[0; 6]),
        good("file", 0o100_644, b"hello"),
        good("link", 0o120_777, b"file"),
        good("bad", 0o120_777, b"../../outside"),
        item("broken", 0o120_777, b"file", 1),
        block(0x7b, 0x4000, b""),
    ]
    .concat();
    let dir = tempdir().unwrap();
    let to = new_folder(&dir, "to");
    let archive = dir.path().join("a.rar");
    fs::write(&archive, &rar).unwrap();
    let extracted = unzip(&archive, &to).unwrap();
    let link = extracted.path.join("link");
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("file"));
    assert_eq!(fs::read(link).unwrap(), b"hello");
    assert_eq!(extracted.notes.len(), 2, "{:?}", extracted.notes);
    assert_eq!(names(&extracted.path), ["file", "link"]);

    // Damage in it is never worse than a missing link.
    for at in (7..rar.len()).step_by(3) {
        let mut bytes = rar.clone();
        bytes[at] ^= [1, 0x7f, 0xff][at % 3];
        fs::write(&archive, &bytes).unwrap();
        let _ = unzip(&archive, &to);
    }
    assert!(!dir.path().join("outside").exists());
}

/// Packs `input` as the only file in every such format, at every level.
fn each_single(input: &Path, folder: &Path, mut check: impl FnMut(MakeFormat, &Path)) {
    for format in MakeFormat::SINGLE {
        for level in [Level::Fast, Level::Normal, Level::Best] {
            let name = format!("{level:?} {}", file_name(input));
            let options = Options {
                level,
                ..Options::default()
            };
            let name = format!("{name}{}", format.ending());
            check(format, &make(folder, &name, input, options));
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

#[test]
fn a_single_file_survives_every_format() {
    let dir = tempdir().unwrap();
    let packed = new_folder(&dir, "packed");
    let to = new_folder(&dir, "to");
    let text: Vec<u8> = noise(3, 3_000_000).iter().map(|b| b % 16 + 65).collect();
    let date = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
    for (name, bytes) in [
        ("empty", vec![]),
        ("one", vec![7]),
        ("a chunk", noise(1, 1 << 20)),
        ("noise", noise(2, 2_500_001)),
        ("ü text.txt", text),
    ] {
        let input = dir.path().join(name);
        fs::write(&input, &bytes).unwrap();
        let file = fs::File::options().write(true).open(&input).unwrap();
        file.set_modified(date).unwrap();
        each_single(&input, &packed, |format, archive| {
            assert!(looks_like_archive(archive));
            let progress = Progress::new();
            let opened = Archive::open(archive, None, &progress).unwrap();
            assert!(matches!(opened.format, Format::Packed(_)), "{format:?}");
            assert_eq!(opened.entries.len(), 1);
            assert_eq!(opened.entries[0].size, bytes.len() as u64);
            opened.test(&progress).unwrap();
            let extracted = unzip(archive, &to).unwrap();
            assert_eq!(fs::read(&extracted.path).unwrap(), bytes, "{archive:?}");
            let made = fs::metadata(archive).unwrap().modified().unwrap();
            assert_eq!(made, date);
            let after = fs::metadata(&extracted.path).unwrap().modified().unwrap();
            assert_eq!(after, date);
        });
    }
}

#[test]
fn single_formats_refuse_everything_else() {
    let dir = tempdir().unwrap();
    let to = new_folder(&dir, "to");
    let folder = new_folder(&dir, "folder");
    let [a, b] = ["a", "b"].map(|name| dir.path().join(name));
    fs::write(&a, "a").unwrap();
    fs::write(&b, "b").unwrap();
    for format in MakeFormat::SINGLE {
        for inputs in [vec![&folder], vec![&a, &b]] {
            let options = Options {
                format,
                ..Options::default()
            };
            let error = create(&to.join("x"), &inputs, &options, &Progress::new()).unwrap_err();
            assert!(matches!(error, Error::OnlyOneFile), "{error:?}");
            assert_eq!(names(&to), [""; 0]);
        }
    }
}

#[test]
fn names_choose_the_format() {
    for (name, format) in [
        ("a.tar.gz", Some(MakeFormat::TarGz)),
        ("a.TGZ", Some(MakeFormat::TarGz)),
        ("a.gz", Some(MakeFormat::Gz)),
        ("a.tar", Some(MakeFormat::Tar)),
        ("a.tbz2", Some(MakeFormat::TarBz2)),
        ("a.tar.bz2", Some(MakeFormat::TarBz2)),
        ("a.txt.bz2", Some(MakeFormat::Bz2)),
        ("a.tar.zst", Some(MakeFormat::TarZst)),
        ("a.zst", Some(MakeFormat::Zst)),
        ("a.xz", Some(MakeFormat::Xz)),
        ("a.rar", None),
    ] {
        assert_eq!(MakeFormat::from_name(name), format, "{name}");
    }
}

/// The tools that come with the system have to open them too, if they are there.
#[test]
fn other_tools_open_single_files_and_tars() {
    let dir = tempdir().unwrap();
    let packed = new_folder(&dir, "packed");
    let input = dir.path().join("data.txt");
    let bytes: Vec<u8> = noise(4, 2_200_000).iter().map(|b| b % 64 + 32).collect();
    fs::write(&input, &bytes).unwrap();
    let mut ran = 0;
    each_single(&input, &packed, |format, archive| {
        let tool = match format {
            MakeFormat::Gz => "gzip",
            MakeFormat::Xz => "xz",
            MakeFormat::Zst => "zstd",
            _ => "bzip2",
        };
        let command = std::process::Command::new(tool)
            .arg("-dc")
            .arg(archive)
            .output();
        if let Ok(output) = command {
            assert!(output.status.success(), "{tool}: {output:?}");
            assert_eq!(output.stdout, bytes, "{tool}");
            ran += 1;
        }
    });
    for ending in [".tar", ".tar.bz2"] {
        let name = format!("t{ending}");
        let archive = make(&packed, &name, &input, Options::default());
        let command = std::process::Command::new("tar")
            .arg("-xOf")
            .arg(&archive)
            .output();
        if let Ok(output) = command {
            assert!(output.status.success(), "{name}: {output:?}");
            assert_eq!(output.stdout, bytes, "{name}");
            ran += 1;
        }
    }
    assert!(ran > 0 || cfg!(windows));
}

/// Every kind that can be opened, into every kind that can be made.
#[test]
fn archives_can_be_converted() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    for from in [MakeFormat::Zip, MakeFormat::SevenZip, MakeFormat::TarXz] {
        let place = new_folder(&dir, &format!("from{}", from.ending()));
        let options = |format| Options {
            format,
            ..Options::default()
        };
        let old = place.join(format!("old{}", from.ending()));
        create(&old, &[&tree], &options(from), &Progress::new()).unwrap();
        let before = fs::read(&old).unwrap();
        for to in MakeFormat::ALL.into_iter().filter(|f| !f.is_single()) {
            let new = place.join(format!("new{}", to.ending()));
            let archive = Archive::open(&old, None, &Progress::new()).unwrap();
            let progress = Progress::new();
            let created = archive.convert(&new, &options(to), &progress).unwrap();
            assert_eq!(created.path, new);
            assert_eq!(progress.fraction(), Some(1.0));
            let out = make_folder(&place, &format!("out{}", to.ending()));
            let made = Archive::open(&new, None, &Progress::new()).unwrap();
            let extracted = made.extract(&out, None, Existing::Fail, &Progress::new());
            assert_same(&tree, &extracted.unwrap().path);
            let again = archive.convert(&new, &options(to), &Progress::new());
            assert!(
                matches!(again, Err(Error::Io { .. })),
                "it is there already"
            );
        }
        assert_eq!(fs::read(&old).unwrap(), before);
        let names = fs::read_dir(&place).unwrap();
        let names = names.map(|n| n.unwrap().file_name().into_string().unwrap());
        assert!(names.into_iter().all(|name| !name.starts_with('.')));
    }
}

#[test]
fn a_converted_archive_has_its_own_password() {
    let dir = tempdir().unwrap();
    let (one, two) = (dir.path().join("one.txt"), dir.path().join("two.txt"));
    fs::write(&one, "1").unwrap();
    fs::write(&two, "2").unwrap();
    let options = Options {
        password: Some(Password::new("old")),
        ..Options::default()
    };
    let old = dir.path().join("old.zip");
    create(&old, &[&one, &two], &options, &Progress::new()).unwrap();
    let new = dir.path().join("new.7z");
    let options = Options {
        format: MakeFormat::SevenZip,
        password: Some(Password::new("new")),
        hide_names: true,
        ..Options::default()
    };
    let locked = Archive::open(&old, None, &Progress::new()).unwrap();
    let result = locked.convert(&new, &options, &Progress::new());
    assert!(matches!(result, Err(Error::PasswordNeeded)));
    assert!(!new.exists());
    locked.unlock(Password::new("old"));
    locked.convert(&new, &options, &Progress::new()).unwrap();
    let wrong = Archive::open(&new, Some(&Password::new("old")), &Progress::new());
    assert!(wrong.is_err());
    let made = Archive::open(&new, Some(&Password::new("new")), &Progress::new()).unwrap();
    // Several items at the top get no folder around them.
    let mut paths: Vec<_> = made.entries.iter().map(|e| &*e.path).collect();
    paths.sort_unstable();
    assert_eq!(paths, ["one.txt", "two.txt"]);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);

    // One file can be packed alone, but not two.
    let packed = Options {
        format: MakeFormat::Gz,
        ..Options::default()
    };
    let result = made.convert(&dir.path().join("a.gz"), &packed, &Progress::new());
    assert!(matches!(result, Err(Error::OnlyOneFile)));
}

#[test]
fn checksums_of_files_in_archives() {
    let dir = tempdir().unwrap();
    let tree = new_folder(&dir, "t");
    fs::write(tree.join("abc"), "abc").unwrap();
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let zip = dir.path().join("a.zip");
    create(&zip, &[&tree], &Options::default(), &Progress::new()).unwrap();
    let archive = Archive::open(&zip, None, &Progress::new()).unwrap();
    assert_eq!(archive.checksum("t/abc", &Progress::new()).unwrap(), ABC);
    let direct = boomzip::checksum(&tree.join("abc"), &Progress::new());
    assert_eq!(direct.unwrap(), ABC);
    assert!(archive.checksum("t", &Progress::new()).is_err());
    assert!(archive.checksum("t/gone", &Progress::new()).is_err());
}

#[test]
fn checksums_of_several_files_in_a_solid_archive() {
    let dir = tempdir().unwrap();
    let tar = dir.path().join("a.tar.gz");
    let file = fs::File::create(&tar).unwrap();
    let packed = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    let mut maker = tar::Builder::new(packed);
    // On most disks of macOS and Windows, two of them have the same name.
    let all = [("one", "1"), ("same", "2"), ("SAME", "3"), ("in/four", "4")];
    for (name, contents) in all {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        maker
            .append_data(&mut header, name, contents.as_bytes())
            .unwrap();
    }
    maker.into_inner().unwrap().finish().unwrap();

    let archive = Archive::open(&tar, None, &Progress::new()).unwrap();
    assert!(archive.is_solid());
    let paths = all.map(|(name, _)| name.to_owned());
    let sums = archive.checksums(&paths, &Progress::new()).unwrap();
    for ((name, contents), sum) in all.iter().zip(sums) {
        let file = dir.path().join("plain");
        fs::write(&file, contents).unwrap();
        assert_eq!(
            sum,
            boomzip::checksum(&file, &Progress::new()).unwrap(),
            "{name}"
        );
    }
    let gone = ["one".to_owned(), "gone".to_owned()];
    assert!(archive.checksums(&gone, &Progress::new()).is_err());
}
