//! What goes in comes out, also through other programs.

mod common;

use std::fs;
use std::path::Path;

use boomzip::{
    Archive, Error, Existing, Kind, Options, Progress, Selection, create, looks_like_archive,
};
use common::*;
use tempfile::tempdir;

#[test]
fn everything_survives_a_round_trip() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let before = snapshot(&tree);
    let archive = dir.path().join("out.zip");
    let created = zip(&archive, std::slice::from_ref(&tree)).unwrap();
    assert!(created.notes.is_empty(), "{:?}", created.notes);

    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    let extracted = unzip(&archive, &to).unwrap();
    assert!(extracted.notes.is_empty(), "{:?}", extracted.notes);
    assert_eq!(extracted.path, to.join("sample"));
    assert_eq!(
        names(&to).len(),
        before.len() + 1,
        "nothing extra is left behind"
    );
    let after = snapshot(&extracted.path);
    for (name, node) in &before {
        assert!(after[name] == *node, "{name} differs");
    }
    let progress = Progress::new();
    Archive::open(&archive, None, &progress)
        .unwrap()
        .test(&progress)
        .unwrap();
    assert_eq!(progress.fraction(), Some(1.0));
}

#[test]
fn other_programs_read_our_archives() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let before = snapshot(&tree);
    let archive = dir.path().join("out.zip");
    zip(&archive, std::slice::from_ref(&tree)).unwrap();
    let archive = archive.to_str().unwrap();

    run("unzip", &["-tqq", archive], dir.path());
    let python = "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None; \
                  assert not any(i.flag_bits & 8 for i in z.infolist())";
    run("python3", &["-I", "-c", python, archive], dir.path());

    for (program, args) in [
        ("unzip", vec!["-qq", archive]),
        ("ditto", vec!["-x", "-k", archive, "."]),
        ("bsdtar", vec!["-xpf", archive]),
    ] {
        let to = dir.path().join(program);
        fs::create_dir(&to).unwrap();
        if !run(program, &args, &to) {
            continue;
        }
        // `bsdtar` spells accents as separate characters, which macOS treats as the same name.
        let after: std::collections::BTreeMap<_, _> = snapshot(&to.join("sample"))
            .into_iter()
            .map(|(name, node)| (name.replace("i\u{308}", "ï"), node))
            .collect();
        assert_eq!(after.len(), before.len(), "{program}");
        for (name, node) in &before {
            let same = match (node, &after[name]) {
                // `unzip` and `ditto` each treat folder times in their own way.
                (Node::Folder { .. }, Node::Folder { .. }) => true,
                (a, b) => a == b,
            };
            assert!(same, "{program}: {name} differs");
        }
    }
}

#[test]
fn we_read_archives_from_other_programs() {
    let dir = tempdir().unwrap();
    let tree = sample_tree_for_tar(dir.path());
    let before = snapshot(&tree);
    let made = [
        ("zip", vec!["-qry", "by-zip.zip", "sample"], "by-zip.zip"),
        ("tar", vec!["-cf", "by-tar.tar", "sample"], "by-tar.tar"),
        (
            "tar",
            vec!["-czf", "by-tar.tar.gz", "sample"],
            "by-tar.tar.gz",
        ),
        (
            "bsdtar",
            vec!["--format", "zip", "-cf", "by-bsdtar.zip", "sample"],
            "by-bsdtar.zip",
        ),
        (
            "ditto",
            vec!["-c", "-k", "--keepParent", "sample", "by-ditto.zip"],
            "by-ditto.zip",
        ),
        (
            "ditto",
            vec![
                "-c",
                "-k",
                "--sequesterRsrc",
                "--keepParent",
                "sample",
                "by-finder.zip",
            ],
            "by-finder.zip",
        ),
    ];
    for (program, args, archive) in made {
        if !run(program, &args, dir.path()) {
            continue;
        }
        let to = dir.path().join(format!("{archive}-out"));
        fs::create_dir(&to).unwrap();
        let path = dir.path().join(archive);
        assert!(looks_like_archive(&path), "{archive}");
        let extracted = unzip(&path, &to).unwrap();
        assert_eq!(extracted.path, to.join("sample"), "{archive}");
        assert!(
            extracted.notes.is_empty(),
            "{archive}: {:?}",
            extracted.notes
        );
        let after = snapshot(&extracted.path);
        assert_eq!(after.len(), before.len(), "{archive}");
        for (name, node) in &before {
            assert!(after[name] == *node, "{archive}: {name} differs");
        }
        let progress = Progress::new();
        Archive::open(&path, None, &progress)
            .unwrap()
            .test(&progress)
            .unwrap();
    }
}

#[test]
fn many_files_need_zip64() {
    let dir = tempdir().unwrap();
    let tree = dir.path().join("many");
    for folder in 0..66 {
        let folder = tree.join(folder.to_string());
        fs::create_dir_all(&folder).unwrap();
        for file in 0..1000 {
            fs::write(folder.join(file.to_string()), file.to_string()).unwrap();
        }
    }
    let archive = dir.path().join("many.zip");
    zip(&archive, std::slice::from_ref(&tree)).unwrap();
    run("unzip", &["-tqq", archive.to_str().unwrap()], dir.path());
    let progress = Progress::new();
    let opened = Archive::open(&archive, None, &progress).unwrap();
    assert_eq!(opened.entries.len(), 66_067);
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    opened
        .extract(&to, None, Existing::KeepBoth, &progress)
        .unwrap();
    assert!(snapshot(&tree) == snapshot(&to.join("many")));
}

/// Slow without optimization: `cargo test --release -- --ignored`
#[test]
#[ignore]
fn files_over_4_gb_need_zip64() {
    let dir = tempdir().unwrap();
    let big = dir.path().join("big");
    let file = fs::File::create(&big).unwrap();
    file.set_len(5 << 30).unwrap();
    let mut file = file;
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start((5 << 30) - 50)).unwrap();
    std::io::Write::write_all(&mut file, b"near the end").unwrap();
    // Does not compress, so what follows it starts after 4 GB.
    let noise_path = dir.path().join("noise");
    let mut out = fs::File::create(&noise_path).unwrap();
    let block = noise(1, 64 << 20);
    for _ in 0..66 {
        std::io::Write::write_all(&mut out, &block).unwrap();
    }
    let last = dir.path().join("small");
    fs::write(&last, "after the big ones").unwrap();
    let archive = dir.path().join("big.zip");
    zip(&archive, &[big.clone(), noise_path.clone(), last]).unwrap();
    assert!(fs::metadata(&archive).unwrap().len() > 4 << 30);

    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let python = "import sys,zipfile; \
                          assert zipfile.ZipFile(sys.argv[1]).testzip() is None";
            let args = ["-I", "-c", python, archive.to_str().unwrap()];
            run("python3", &args, dir.path());
        });
        let extracted = unzip(&archive, &to).unwrap().path;
        assert_eq!(extracted, to.join("big"));
        for name in ["big", "noise", "small"] {
            let (a, b) = (dir.path().join(name), extracted.join(name));
            scope.spawn(move || {
                run(
                    "cmp",
                    &[a.to_str().unwrap(), b.to_str().unwrap()],
                    Path::new("/"),
                );
            });
        }
    });

    // Every offset after the first item changes, and one of them doesn't fit in 32 bits.
    let change = |change| {
        let archive = Archive::open(&archive, None, &Progress::new()).unwrap();
        archive.change(&change, &Progress::new()).unwrap();
    };
    change(boomzip::Change::Rename {
        path: "small".into(),
        name: "last".into(),
    });
    change(boomzip::Change::Delete(vec!["big".into()]));
    assert!(fs::metadata(&archive).unwrap().len() > 4 << 30);
    let changed = Archive::open(&archive, None, &Progress::new()).unwrap();
    let paths: Vec<_> = changed.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["noise", "last"]);
    changed.test(&Progress::new()).unwrap();
    let python = "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); \
                  assert z.read('last') == b'after the big ones'";
    let args = ["-I", "-c", python, archive.to_str().unwrap()];
    run("python3", &args, dir.path());
}

#[test]
fn a_selection_extracts_only_that() {
    let dir = tempdir().unwrap();
    let tree = sample_tree_for_tar(dir.path());
    let formats = [("s.zip", ""), ("s.tar", "-cf"), ("s.tar.gz", "-czf")];
    for (name, flag) in formats {
        let archive = dir.path().join(name);
        if flag.is_empty() {
            zip(&archive, std::slice::from_ref(&tree)).unwrap();
        } else {
            run("tar", &[flag, name, "sample"], dir.path());
        }
        let progress = Progress::new();
        let opened = Archive::open(&archive, None, &progress).unwrap();
        let select = |folder: &str, names: &[&str]| Selection {
            folder: folder.into(),
            names: names.iter().map(|n| n.to_string()).collect(),
        };
        let to = dir.path().join(format!("{name}-out"));
        fs::create_dir(&to).unwrap();

        let one = select("sample", &["one"]);
        let path = opened
            .extract(&to, Some(&one), Existing::KeepBoth, &progress)
            .unwrap()
            .path;
        assert_eq!(path, to.join("one"));
        assert_eq!(fs::read(path).unwrap(), b"1");

        let folder = select("sample/deep", &["er"]);
        let path = opened
            .extract(&to, Some(&folder), Existing::KeepBoth, &progress)
            .unwrap()
            .path;
        assert_eq!(path, to.join("er"));
        assert!(snapshot(&path) == snapshot(&tree.join("deep/er")));

        let two = select("sample", &["one", "empty"]);
        let path = opened
            .extract(&to, Some(&two), Existing::KeepBoth, &progress)
            .unwrap()
            .path;
        assert_eq!(path, to.join("s"));
        assert_eq!(names(&path), ["empty", "one"]);
    }
}

#[test]
fn existing_files_are_never_replaced() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("a.txt");
    fs::write(&file, "original").unwrap();
    let archive = dir.path().join("a.zip");
    zip(&archive, std::slice::from_ref(&file)).unwrap();
    for name in ["a 2.txt", "a 3.txt"] {
        let path = unzip(&archive, dir.path()).unwrap().path;
        assert_eq!(path, dir.path().join(name));
    }
    assert_eq!(fs::read(&file).unwrap(), b"original");

    let before = fs::read(&archive).unwrap();
    let error = zip(&archive, std::slice::from_ref(&file)).unwrap_err();
    assert!(
        matches!(error, Error::Io { source, .. } if source.kind() == std::io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(&archive).unwrap(), before);

    fs::write(&file, "changed").unwrap();
    create(&archive, &[&file], &replacing(), &Progress::new()).unwrap();
    let path = unzip(&archive, dir.path()).unwrap().path;
    assert_eq!(fs::read(path).unwrap(), b"changed");
}

#[test]
fn an_archive_does_not_contain_itself() {
    let dir = tempdir().unwrap();
    let tree = dir.path().join("t");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("a"), "a").unwrap();
    fs::write(tree.join(".DS_Store"), "x").unwrap();
    let archive = tree.join("t.zip");
    for _ in 0..2 {
        create(&archive, &[&tree], &replacing(), &Progress::new()).unwrap();
        let opened = Archive::open(&archive, None, &Progress::new()).unwrap();
        let paths: Vec<_> = opened.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["t", "t/a"]);
        assert_eq!(opened.entries[0].kind, Kind::Folder);
    }
    assert_eq!(names(&tree), [".DS_Store", "a", "t.zip"]);
}

#[test]
fn inputs_with_the_same_name_are_numbered_and_repeats_are_dropped() {
    let dir = tempdir().unwrap();
    let mut inputs = Vec::new();
    for (folder, name) in [("x", "a.txt"), ("y", "A.TXT"), ("z", "a.txt")] {
        let path = dir.path().join(folder);
        fs::create_dir(&path).unwrap();
        fs::write(path.join(name), folder).unwrap();
        inputs.push(path.join(name));
    }
    inputs.push(inputs[0].clone());
    inputs.push(dir.path().join("x/../x/a.txt"));
    let archive = dir.path().join("o.zip");
    zip(&archive, &inputs).unwrap();
    let path = unzip(&archive, dir.path()).unwrap().path;
    assert_eq!(names(&path), ["A 2.TXT", "a 3.txt", "a.txt"]);
}

#[test]
fn problems_while_compressing_leave_nothing_behind() {
    let dir = tempdir().unwrap();
    let tree = dir.path().join("t");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("a"), noise(1, 5_000_000)).unwrap();
    fs::write(tree.join("secret"), "s").unwrap();
    chmod(tree.join("secret"), 0o000);
    let archive = dir.path().join("t.zip");
    if cfg!(unix) {
        let error = zip(&archive, std::slice::from_ref(&tree)).unwrap_err();
        assert!(error.to_string().contains("secret"), "{error}");
    }

    let missing = zip(&archive, &[dir.path().join("missing")]).unwrap_err();
    assert!(missing.to_string().contains("was not found"), "{missing}");
    assert!(matches!(zip(&archive, &[]), Err(Error::NothingToAdd)));

    chmod(tree.join("secret"), 0o600);
    let cancelled = Progress::new();
    cancelled.cancel();
    let error = create(&archive, &[&tree], &Options::default(), &cancelled).unwrap_err();
    assert!(matches!(error, Error::Cancelled));
    assert_eq!(names(dir.path()), ["t", "t/a", "t/secret"]);
}

#[test]
fn cancelling_halfway_leaves_nothing_behind() {
    let dir = tempdir().unwrap();
    let tree = dir.path().join("t");
    fs::create_dir(&tree).unwrap();
    let text: Vec<u8> = noise(3, 60_000_000).iter().map(|b| b % 16).collect();
    fs::write(tree.join("a"), text).unwrap();
    let archive = dir.path().join("t.zip");
    let cancel_midway = |work: &dyn Fn(&Progress) -> boomzip::Result<()>| {
        let progress = Progress::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while progress.fraction().is_none_or(|f| f == 0.0) {
                    std::thread::yield_now();
                }
                progress.cancel();
            });
            work(&progress)
        })
    };
    let make = |p: &Progress| create(&archive, &[&tree], &Options::default(), p).map(|_| ());
    assert!(matches!(cancel_midway(&make), Err(Error::Cancelled)));
    assert_eq!(names(dir.path()), ["t", "t/a"]);

    zip(&archive, std::slice::from_ref(&tree)).unwrap();
    run("tar", &["-czf", "t.tar.gz", "t"], dir.path());
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    for name in ["t.zip", "t.tar.gz"] {
        let opened = Archive::open(&dir.path().join(name), None, &Progress::new()).unwrap();
        let extract = |p: &Progress| opened.extract(&to, None, Existing::KeepBoth, p).map(|_| ());
        assert!(
            matches!(cancel_midway(&extract), Err(Error::Cancelled)),
            "{name}"
        );
        assert_eq!(names(&to), [""; 0], "{name}");
    }
}

#[test]
fn a_file_that_changes_meanwhile_still_gives_a_valid_archive() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("log");
    fs::write(&file, noise(1, 20_000_000)).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut size = 20_000_000;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                size = if size > 5_000_000 {
                    size - 1_234_567
                } else {
                    25_000_000
                };
                fs::OpenOptions::new()
                    .write(true)
                    .open(&file)
                    .unwrap()
                    .set_len(size)
                    .unwrap();
            }
        });
        for i in 0..20 {
            let archive = dir.path().join(format!("{i}.zip"));
            zip(&archive, std::slice::from_ref(&file)).unwrap();
            let progress = Progress::new();
            Archive::open(&archive, None, &progress)
                .unwrap()
                .test(&progress)
                .unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

#[cfg(unix)]
#[test]
fn special_files_are_left_out_with_a_note() {
    let dir = tempdir().unwrap();
    let tree = dir.path().join("t");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("a"), "a").unwrap();
    run("mkfifo", &["pipe"], &tree);
    let created = zip(&dir.path().join("t.zip"), std::slice::from_ref(&tree)).unwrap();
    assert_eq!(created.notes.len(), 1);
    assert!(created.notes[0].contains("pipe"));
    assert!(!looks_like_archive(&tree.join("pipe")));
}

#[cfg(target_os = "macos")]
#[test]
fn the_download_mark_is_passed_on() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let mark = "0083;658a0000;Safari;";
    zip(&dir.path().join("q.zip"), &[tree]).unwrap();
    run("tar", &["-czf", "q.tar.gz", "sample"], dir.path());
    for name in ["q.zip", "q.tar.gz"] {
        run(
            "xattr",
            &["-w", "com.apple.quarantine", mark, name],
            dir.path(),
        );
        let to = dir.path().join(format!("{name}-out"));
        fs::create_dir(&to).unwrap();
        let path = unzip(&dir.path().join(name), &to).unwrap().path;
        for (item, node) in snapshot(&path) {
            if matches!(node, Node::Link(_)) {
                continue;
            }
            let output = std::process::Command::new("xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(path.join(&item))
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                mark,
                "{name}: {item}"
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn the_download_mark_is_passed_on() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let mark = "[ZoneTransfer]\r\nZoneId=3\r\n";
    zip(&dir.path().join("q.zip"), &[tree]).unwrap();
    fs::write(dir.path().join("q.zip:Zone.Identifier"), mark).unwrap();
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    let path = unzip(&dir.path().join("q.zip"), &to).unwrap().path;
    for name in ["one", "deep/er/and/deeper/-dash"] {
        let stream = path.join(format!("{name}:Zone.Identifier"));
        assert_eq!(fs::read_to_string(stream).unwrap(), mark, "{name}");
    }
}

#[cfg(windows)]
#[test]
fn long_paths_work() {
    let dir = tempdir().unwrap();
    let mut tree = dir.path().join("t");
    for _ in 0..8 {
        tree.push("n".repeat(50));
    }
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("file"), "far down").unwrap();
    let top = dir.path().join("t");
    zip(&dir.path().join("t.zip"), std::slice::from_ref(&top)).unwrap();
    let path = unzip(&dir.path().join("t.zip"), dir.path()).unwrap().path;
    assert_eq!(names(&path), names(&top));
}

#[test]
fn existing_items_are_kept_replaced_or_reported() {
    let dir = tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    fs::create_dir(at("in")).unwrap();
    fs::write(at("in/new"), "new").unwrap();
    let archive = at("a.zip");
    create(&archive, &[at("in")], &Options::default(), &Progress::new()).unwrap();
    let opened = Archive::open(&archive, None, &Progress::new()).unwrap();
    let extract = |existing| opened.extract(dir.path(), None, existing, &Progress::new());

    fs::write(at("in/old"), "old").unwrap();
    match extract(Existing::Fail) {
        Err(Error::Exists(path)) => assert_eq!(path, at("in")),
        other => panic!("{other:?}"),
    }
    assert_eq!(extract(Existing::KeepBoth).unwrap().path, at("in 2"));
    assert_eq!(fs::read(at("in/old")).unwrap(), b"old");
    // If the old one can't go, it stays, and nothing is left of the new one.
    let refuse = |_: &std::path::Path| Err(std::io::ErrorKind::PermissionDenied.into());
    assert!(extract(Existing::Replace(refuse)).is_err());
    assert!(at("in/old").exists());
    assert_eq!(
        extract(Existing::Replace(boomzip::remove)).unwrap().path,
        at("in")
    );
    assert!(!at("in/old").exists());
    assert_eq!(fs::read(at("in/new")).unwrap(), b"new");
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        3,
        "in, in 2 and a.zip"
    );

    // An archive never makes way for what is in it.
    fs::create_dir(at("in/deep")).unwrap();
    fs::copy(&archive, at("in/deep/b.zip")).unwrap();
    let inner = Archive::open(&at("in/deep/b.zip"), None, &Progress::new()).unwrap();
    let replace = Existing::Replace(boomzip::remove);
    let made = inner.extract(dir.path(), None, replace, &Progress::new());
    assert_eq!(made.unwrap().path, at("in 3"));
    assert!(at("in/deep/b.zip").exists());
}
