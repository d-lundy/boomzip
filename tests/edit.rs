//! Adding, deleting and renaming inside ZIP files, and archives in parts.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use boomzip::{
    Archive, Change, Error, Existing, IfExists, Level, MakeFormat, Names, Options, Password,
    Progress, all_parts, create,
};
use common::*;
use tempfile::{TempDir, tempdir};

struct Case {
    dir: TempDir,
    zip: PathBuf,
}

impl Case {
    /// `t.zip` with `t/a.txt`, `t/in/b.txt`, `t/in/deep/c.txt` and `t/empty/`.
    fn new(options: &Options) -> Self {
        let dir = tempdir().unwrap();
        let tree = dir.path().join("t");
        fs::create_dir_all(tree.join("in/deep")).unwrap();
        fs::create_dir_all(tree.join("empty")).unwrap();
        for name in ["a.txt", "in/b.txt", "in/deep/c.txt"] {
            fs::write(tree.join(name), name.repeat(100)).unwrap();
        }
        let zip = dir.path().join("t.zip");
        create(&zip, &[tree], options, &Progress::new()).unwrap();
        Self { dir, zip }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn change(&self, change: Change) -> boomzip::Result<Vec<String>> {
        open(&self.zip).change(&change, &Progress::new())
    }

    /// Everything in the archive, after checking it: path to contents.
    fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        contents(&self.zip, None)
    }

    /// Nothing but the archive and the files it was made from.
    fn assert_clean(&self) {
        for item in fs::read_dir(self.dir.path()).unwrap() {
            let name = item.unwrap().file_name().into_string().unwrap();
            assert!(!name.starts_with(".boomzip"), "{name} was left behind");
        }
    }
}

fn open(path: &Path) -> Archive {
    Archive::open(path, None, &Progress::new()).unwrap()
}

fn contents(path: &Path, password: Option<&str>) -> BTreeMap<String, Vec<u8>> {
    let archive = open(path);
    if let Some(password) = password {
        archive.unlock(Password::new(password));
    }
    archive.test(&Progress::new()).unwrap();
    let to = tempdir().unwrap();
    let extracted = archive
        .extract(to.path(), None, Existing::KeepBoth, &Progress::new())
        .unwrap();
    assert_eq!(extracted.notes, [""; 0]);
    let mut all = BTreeMap::new();
    let mut waiting = vec![to.path().to_path_buf()];
    while let Some(folder) = waiting.pop() {
        for item in fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            let name = path.strip_prefix(to.path()).unwrap().to_str().unwrap();
            let name = name.replace('\\', "/");
            if path.is_dir() {
                all.insert(name + "/", Vec::new());
                waiting.push(path);
            } else {
                all.insert(name, fs::read(path).unwrap());
            }
        }
    }
    all
}

fn names(contents: &BTreeMap<String, Vec<u8>>) -> Vec<&str> {
    contents.keys().map(String::as_str).collect()
}

fn delete(paths: &[&str]) -> Change {
    Change::Delete(paths.iter().map(|p| p.to_string()).collect())
}

fn rename(path: &str, name: &str) -> Change {
    Change::Rename {
        path: path.into(),
        name: name.into(),
    }
}

fn add(inputs: &[PathBuf], folder: &str) -> Change {
    Change::Add {
        inputs: inputs.to_vec(),
        folder: folder.into(),
        level: Level::Normal,
        leave_out: Default::default(),
    }
}

#[test]
fn deleting() {
    let case = Case::new(&Options::default());
    let before = case.contents();
    case.change(delete(&["t/in"])).unwrap();
    let after = case.contents();
    assert_eq!(names(&after), ["t/", "t/a.txt", "t/empty/"]);
    assert_eq!(after["t/a.txt"], before["t/a.txt"]);
    // A name that only starts the same is something else.
    case.change(delete(&["t/a", "t/a.tx"])).unwrap();
    assert_eq!(case.contents(), after);
    case.change(delete(&["t"])).unwrap();
    assert_eq!(open(&case.zip).entries.len(), 0, "empty, but still a ZIP");
    case.change(add(&[case.path("t/a.txt")], "")).unwrap();
    assert_eq!(names(&case.contents()), ["a.txt"]);
    case.assert_clean();
}

#[test]
fn renaming() {
    let case = Case::new(&Options::default());
    let before = case.contents();
    case.change(rename("t/in", "ünï 日本")).unwrap();
    case.change(rename("t/a.txt", "x")).unwrap();
    let after = case.contents();
    assert_eq!(
        names(&after),
        [
            "t/",
            "t/empty/",
            "t/x",
            "t/ünï 日本/",
            "t/ünï 日本/b.txt",
            "t/ünï 日本/deep/",
            "t/ünï 日本/deep/c.txt"
        ]
    );
    assert_eq!(after["t/x"], before["t/a.txt"]);
    assert_eq!(after["t/ünï 日本/deep/c.txt"], before["t/in/deep/c.txt"]);

    // Only the case changes.
    case.change(rename("t/x", "X")).unwrap();
    assert!(case.contents().contains_key("t/X"));
    let bytes = fs::read(&case.zip).unwrap();
    for (path, name) in [
        ("t/X", ""),
        ("t/X", ".."),
        ("t/X", "a/b"),
        ("t/X", "a\\b"),
        ("t/X", "empty"),
        ("t/X", "EMPTY"),
        ("t/nothing", "y"),
    ] {
        assert!(case.change(rename(path, name)).is_err(), "{path} {name}");
    }
    assert_eq!(fs::read(&case.zip).unwrap(), bytes, "errors change nothing");
    case.assert_clean();
}

#[test]
fn adding() {
    let case = Case::new(&Options::default());
    let before = case.contents();
    fs::write(case.path("a.txt"), "another one").unwrap();
    fs::write(case.path("big"), noise(7, 20_000_000)).unwrap();
    let inputs = [case.path("a.txt"), case.path("big"), case.path("t")];
    case.change(add(&inputs, "t")).unwrap();
    let after = case.contents();
    assert_eq!(after["t/a.txt"], before["t/a.txt"], "never replaced");
    assert_eq!(after["t/a 2.txt"], b"another one");
    assert_eq!(after["t/big"], noise(7, 20_000_000));
    assert_eq!(after["t/t/in/b.txt"], before["t/in/b.txt"]);
    assert_eq!(after.len(), before.len() * 2 + 2);

    // The archive itself is not added.
    case.change(add(&[case.dir.path().to_path_buf()], ""))
        .unwrap();
    assert!(!case.contents().keys().any(|name| name.ends_with(".zip")));
    case.assert_clean();
}

#[test]
fn locked_archives_stay_locked() {
    let options = Options {
        password: Some(Password::new("pw")),
        ..Options::default()
    };
    let case = Case::new(&options);
    fs::write(case.path("new"), "new").unwrap();
    // Deleting and renaming need no password.
    case.change(delete(&["t/in/deep"])).unwrap();
    case.change(rename("t/a.txt", "b")).unwrap();
    let new = add(&[case.path("new")], "");
    assert!(matches!(case.change(new), Err(Error::PasswordNeeded)));
    let archive = open(&case.zip);
    archive.unlock(Password::new("wrong"));
    let new = add(&[case.path("new")], "");
    let result = archive.change(&new, &Progress::new());
    assert!(matches!(result, Err(Error::WrongPassword)), "{result:?}");
    archive.unlock(Password::new("pw"));
    archive.change(&new, &Progress::new()).unwrap();
    let all = contents(&case.zip, Some("pw"));
    assert_eq!(
        names(&all),
        [
            "t/",
            "t/new",
            "t/t/",
            "t/t/b",
            "t/t/empty/",
            "t/t/in/",
            "t/t/in/b.txt"
        ]
    );
    let files = open(&case.zip).entries;
    assert!(files.iter().filter(|e| e.size > 0).all(|e| e.locked));
}

/// Archives from elsewhere have comments, fields and things in front that must survive.
#[test]
fn whatever_else_is_in_the_file_survives() {
    let case = Case::new(&Options::default());
    let raw = raw_zip(&[
        Raw::file("a", b"first"),
        Raw::file("b", b"second"),
        Raw::file("__MACOSX/._b", b"\x00\x05\x16\x07attributes"),
        Raw::file("c", b"third"),
    ]);
    let mut raw = raw;
    let end = raw.len() - 2;
    raw[end..].copy_from_slice(&7u16.to_le_bytes());
    raw.extend_from_slice(b"comment");
    fs::write(&case.zip, &raw).unwrap();
    case.change(rename("b", "bb")).unwrap();
    let bytes = fs::read(&case.zip).unwrap();
    assert!(bytes.ends_with(b"comment"));
    let has = |bytes: &[u8], text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(has(&bytes, "__MACOSX/._bb"));
    case.change(delete(&["bb"])).unwrap();
    let bytes = fs::read(&case.zip).unwrap();
    assert!(
        !has(&bytes, "second") && !has(&bytes, "attributes"),
        "really gone"
    );
    assert!(bytes.ends_with(b"comment"));
    let all = open(&case.zip).entries;
    let all: Vec<_> = all.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(all, ["a", "c"]);
}

#[test]
fn what_cannot_be_changed() {
    let case = Case::new(&Options::default());
    let packed = case.path("a.gz");
    fs::write(
        &packed,
        [&b"\x1f\x8b\x08\0\0\0\0\0\0\x03"[..], &[3, 0], &[0; 8]].concat(),
    )
    .unwrap();
    assert!(!open(&packed).can_change());
    let result = open(&packed).change(&delete(&["a"]), &Progress::new());
    assert!(matches!(result, Err(Error::Unsupported(_))));

    let case = Case::new(&Options::default());
    let archive = open(&case.zip);
    // Another app changes the file while it is open here.
    fs::write(&case.zip, fs::read(case.path("t/a.txt")).unwrap()).unwrap();
    let result = archive.change(&delete(&["t"]), &Progress::new());
    assert!(matches!(result, Err(Error::Changed)), "{result:?}");

    let case = Case::new(&Options::default());
    let bytes = fs::read(&case.zip).unwrap();
    let progress = Progress::new();
    progress.cancel();
    let result = open(&case.zip).change(&delete(&["t/in"]), &progress);
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(fs::read(&case.zip).unwrap(), bytes);
    case.assert_clean();
}

#[cfg(unix)]
#[test]
fn permissions_and_links_to_the_archive_survive() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new(&Options::default());
    fs::set_permissions(&case.zip, fs::Permissions::from_mode(0o640)).unwrap();
    let link = case.path("link.zip");
    std::os::unix::fs::symlink("t.zip", &link).unwrap();
    open(&link)
        .change(&delete(&["t/in"]), &Progress::new())
        .unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    let mode = fs::metadata(&case.zip).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(names(&case.contents()), ["t/", "t/a.txt", "t/empty/"]);
}

#[test]
fn other_programs_accept_a_changed_archive() {
    let case = Case::new(&Options::default());
    fs::write(case.path("new"), noise(3, 100_000)).unwrap();
    case.change(rename("t/in", "né")).unwrap();
    case.change(add(&[case.path("new")], "t/né")).unwrap();
    case.change(delete(&["t/empty"])).unwrap();
    for (program, args) in [
        ("unzip", &["-tqq"][..]),
        ("bsdtar", &["-tf"]),
        ("7z", &["t"]),
    ] {
        match Command::new(program).args(args).arg(&case.zip).output() {
            Ok(output) => assert!(output.status.success(), "{program}: {output:?}"),
            Err(_) => eprintln!("{program} is not here"),
        }
    }
}

#[test]
fn archives_in_parts() {
    let dir = tempdir().unwrap();
    let data = noise(5, 3_500_000);
    let file = dir.path().join("data");
    fs::write(&file, &data).unwrap();
    for format in MakeFormat::ALL {
        let options = Options {
            format,
            split: Some(1_000_000),
            ..Options::default()
        };
        let output = dir.path().join(format!("x{}", format.ending()));
        let made = create(&output, &[&file], &options, &Progress::new()).unwrap();
        assert_eq!(
            made.path,
            dir.path().join(format!("x{}.001", format.ending()))
        );
        assert!(!output.exists());
        let parts = all_parts(&made.path);
        assert_eq!(parts.len(), 4, "{format:?}");
        for part in &parts[..3] {
            assert_eq!(fs::metadata(part).unwrap().len(), 1_000_000);
        }
        let all = contents(&made.path, None);
        assert_eq!(all.values().next().unwrap(), &data);
        // It grows by a part, and shrinks to a single one.
        let more = dir.path().join("more");
        fs::write(&more, noise(6, 1_200_000)).unwrap();
        let change = |change| open(&made.path).change(&change, &Progress::new()).unwrap();
        change(add(std::slice::from_ref(&more), ""));
        assert_eq!(all_parts(&made.path).len(), 5, "{format:?}");
        let all = contents(&made.path, None);
        let has = |data: &Vec<u8>| all.values().any(|found| found == data);
        assert!(has(&data) && has(&noise(6, 1_200_000)));
        fs::remove_file(&more).unwrap();
        change(delete(&["data"]));
        assert_eq!(all_parts(&made.path).len(), 2);
        change(delete(&["more"]));
        assert_eq!(all_parts(&made.path).len(), 1);
        fs::remove_file(&made.path).unwrap();
        create(&output, &[&file], &options, &Progress::new()).unwrap();

        // A second one gets other names, and so does one that would touch a stranger's part.
        let again = create(&output, &[&file], &options, &Progress::new()).unwrap();
        assert_ne!(again.path, made.path);
        assert_eq!(all_parts(&again.path).len(), 4);
        for part in parts.iter().chain(&all_parts(&again.path)) {
            fs::remove_file(part).unwrap();
        }
        let mut stranger = output.clone().into_os_string();
        stranger.push(".005");
        fs::write(&stranger, "x").unwrap();
        let third = create(&output, &[&file], &options, &Progress::new()).unwrap();
        assert_ne!(third.path, made.path);
        for part in all_parts(&third.path) {
            fs::remove_file(part).unwrap();
        }
        fs::remove_file(stranger).unwrap();
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    // Small enough for one file.
    let options = Options {
        split: Some(5_000_000),
        if_exists: IfExists::Number,
        ..Options::default()
    };
    let output = dir.path().join("x.zip");
    let made = create(&output, &[&file], &options, &Progress::new()).unwrap();
    assert_eq!(made.path, output);
}

#[test]
fn every_damaged_item_is_named() {
    let dir = tempdir().unwrap();
    let tree = dir.path().join("t");
    fs::create_dir(&tree).unwrap();
    for i in 0..10 {
        fs::write(tree.join(format!("{i}")), noise(i + 100, 50_000)).unwrap();
    }
    let archive = dir.path().join("a");
    // A plain TAR has no checksums. The next test is about it.
    let formats = MakeFormat::ALL.into_iter();
    for format in formats.filter(|format| *format != MakeFormat::Tar) {
        let options = Options {
            format,
            ..replacing()
        };
        create(&archive, &[&tree], &options, &Progress::new()).unwrap();
        let damage = open(&archive).find_damage(&Progress::new()).unwrap();
        assert_eq!(damage, boomzip::Damage::default(), "{format:?}");

        // Noise can't be compressed, so its bytes are in the archive as they are.
        let mut bytes = fs::read(&archive).unwrap();
        for i in [3, 7] {
            let start = &noise(i + 100, 50_000)[20_000..20_032];
            let at = bytes.windows(32).position(|w| w == start);
            // BZ2 changes even noise, so any place will do.
            let at = at.unwrap_or(bytes.len() * i as usize / 10);
            bytes[at] ^= 1;
        }
        fs::write(&archive, bytes).unwrap();
        let archive = Archive::open(&archive, None, &Progress::new());
        // A packed TAR shows its damage as soon as it is listed.
        let Ok(archive) = archive else {
            assert!(!matches!(format, MakeFormat::Zip | MakeFormat::SevenZip));
            continue;
        };
        let damage = archive.find_damage(&Progress::new()).unwrap();
        assert_eq!(damage.items, ["t/3", "t/7"]);
        assert_eq!(damage.unknown, 0);
    }
}

/// TAR has no checksums for contents, and nothing after a problem can be found.
#[test]
fn damage_in_tar_and_rar() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a");
    let tar = tar_with(|b| {
        for name in ["a", "b", "c"] {
            b.append_data(
                &mut header(tar::EntryType::Regular, 600),
                name,
                &noise(1, 600)[..],
            )
            .unwrap();
        }
    });
    fs::write(&path, &tar).unwrap();
    let archive = open(&path);
    // The end is lost after the archive was opened.
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(2200)
        .unwrap();
    let damage = archive.find_damage(&Progress::new()).unwrap();
    assert_eq!(
        (&damage.items[..], damage.unknown),
        (&["b".to_owned()][..], 1)
    );

    boomzip::use_rar_helper(env!("CARGO_BIN_EXE_boomzip"));
    for name in ["solid.rar", "compressed_text_rar300.rar"] {
        let bytes = fs::read(sample(name)).unwrap();
        fs::write(&path, &bytes).unwrap();
        let archive = open(&path);
        let good = archive.find_damage(&Progress::new()).unwrap();
        assert_eq!(good, boomzip::Damage::default(), "{name}");
        let mut bytes = bytes;
        let at = bytes.len() / 2;
        bytes[at] ^= 0x55;
        fs::write(&path, &bytes).unwrap();
        let damage = open(&path).find_damage(&Progress::new()).unwrap();
        assert!(!damage.items.is_empty(), "{name}");
    }
}

/// Whatever is wrong with an archive: a change either fails and leaves the file as it was, or it
/// works, and everything that was fine before still is.
#[test]
fn random_damage_never_makes_a_change_harmful() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").map_or(3000, |r| r.parse().unwrap());
    let case = Case::new(&Options::default());
    let ours = fs::read(&case.zip).unwrap();
    let hand_made = raw_zip(&[
        Raw::folder("t/", 0o755),
        Raw::file("t/a.txt", b"abc"),
        Raw::folder("t/in/", 0o755),
        Raw::file("t/in/b.txt", &noise(4, 300)),
        Raw::file("__MACOSX/t/._a.txt", b"attributes"),
        Raw::file("z", b"last"),
    ]);
    let seeds = [ours, hand_made];
    let random = noise(std::process::id().into(), rounds * 40);
    let mut random = random
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize);
    let mut changed = 0;
    // Each change waits for the disk, so there are fewer rounds.
    for round in 0..rounds / 10 {
        let mut bytes = seeds[round % 2].clone();
        // Most of the interesting bytes are in the directory at the end.
        for _ in 0..random.next().unwrap() % 3 {
            let from = bytes.len() / 2 * (random.next().unwrap() % 2);
            let at = from + random.next().unwrap() % (bytes.len() - from);
            bytes[at] = random.next().unwrap() as u8;
        }
        fs::write(&case.zip, &bytes).unwrap();
        let Ok(archive) = Archive::open(&case.zip, None, &Progress::new()) else {
            continue;
        };
        let good = |archive: &Archive| -> Vec<String> {
            let Ok(damage) = archive.find_damage(&Progress::new()) else {
                return Vec::new();
            };
            let paths = archive.entries.iter().map(|e| e.path.clone());
            paths.filter(|p| !damage.items.contains(p)).collect()
        };
        let before = good(&archive);
        let is_delete = round % 4 < 2;
        let change = match is_delete {
            true => delete(&["t/in"]),
            false => rename("t/in", "out"),
        };
        match archive.change(&change, &Progress::new()) {
            Err(_) => assert_eq!(fs::read(&case.zip).unwrap(), bytes, "round {round}"),
            Ok(_) => {
                changed += 1;
                let after = good(&open(&case.zip));
                for path in before {
                    let inside = path == "t/in" || path.starts_with("t/in/");
                    let expected = match (inside, is_delete) {
                        (true, true) => {
                            assert!(!after.contains(&path), "{path} is still there");
                            continue;
                        }
                        (true, false) => path.replacen("t/in", "t/out", 1),
                        (false, _) => path,
                    };
                    assert!(after.contains(&expected), "round {round} lost {expected}");
                }
            }
        }
    }
    case.assert_clean();
    println!("{changed} changes worked");
    assert!(changed > rounds / 40, "only {changed} worked");
}

/// These write sizes after the data, or have fields that boomzip doesn't make.
#[test]
fn archives_from_other_programs_can_be_changed() {
    let python = "import sys,zipfile,io\n\
        class Pipe(io.RawIOBase):\n\
        \x20def __init__(s,f): s.f=f\n\
        \x20def writable(s): return True\n\
        \x20def write(s,b): return s.f.write(b)\n\
        z=zipfile.ZipFile(Pipe(open(sys.argv[1],'wb')),'w',zipfile.ZIP_DEFLATED)\n\
        [z.write(p) for p in ['t/a.txt','t/in/b.txt','t/in/deep/c.txt']]\n\
        z.comment=b'hello'\n\
        z.close()";
    let case = Case::new(&Options::default());
    let before = case.contents();
    for (program, args) in [
        ("ditto", &["-c", "-k", "--keepParent", "t", "o.zip"][..]),
        ("zip", &["-qr", "o.zip", "t"]),
        ("python3", &["-I", "-c", python, "o.zip"]),
    ] {
        let zip = case.path("o.zip");
        let _ = fs::remove_file(&zip);
        if !run(program, args, case.dir.path()) {
            continue;
        }
        open(&zip)
            .change(&rename("t/in", "né"), &Progress::new())
            .unwrap();
        open(&zip)
            .change(&delete(&["t/a.txt"]), &Progress::new())
            .unwrap();
        open(&zip)
            .change(&add(&[case.path("t/a.txt")], "t/né"), &Progress::new())
            .unwrap();
        let after = contents(&zip, None);
        for (path, old) in [
            ("t/né/b.txt", "t/in/b.txt"),
            ("t/né/deep/c.txt", "t/in/deep/c.txt"),
            ("t/né/a.txt", "t/a.txt"),
        ] {
            assert_eq!(after[path], before[old], "{program}");
        }
        assert!(!after.contains_key("t/a.txt"), "{program}");
        run("unzip", &["-tqq", "o.zip"], case.dir.path());
        let check = "import sys,zipfile; assert zipfile.ZipFile(sys.argv[1]).testzip() is None";
        run("python3", &["-I", "-c", check, "o.zip"], case.dir.path());
    }
}

/// The same changes to every kind of archive, with the same results.
#[test]
fn every_kind_can_be_changed() {
    let zip = Case::new(&Options::default());
    let steps = |archive: &Path, new: &Path| {
        let change = |change| open(archive).change(&change, &Progress::new()).unwrap();
        change(delete(&["t/in/b.txt"]));
        change(rename("t/in", "né"));
        change(add(&[new.to_path_buf()], "t/né"));
        change(rename("t/a.txt", &"long".repeat(40)));
        change(delete(&["t/empty"]));
        contents(archive, None)
    };
    let new = zip.path("new.txt");
    fs::write(&new, noise(3, 700_000)).unwrap();
    let expected = steps(&zip.zip, &new);
    assert_eq!(expected.len(), 6);
    for format in MakeFormat::ALL {
        let options = Options {
            format,
            ..Options::default()
        };
        let case = Case::new(&options);
        assert_eq!(steps(&case.zip, &new), expected, "{format:?}");
        // Nothing is left, and something can still be added.
        case.change(delete(&["t"])).unwrap();
        if format == MakeFormat::SevenZip {
            assert_eq!(open(&case.zip).entries.len(), 0);
            case.change(add(std::slice::from_ref(&new), "")).unwrap();
            assert_eq!(case.contents().len(), 1);
        }
        case.assert_clean();
    }
    for (flags, name) in [("-cf", "o.tar"), ("-cjf", "o.tar.bz2")] {
        let archive = zip.path(name);
        if run("tar", &[flags, name, "t"], zip.dir.path()) {
            assert_eq!(steps(&archive, &new), expected, "{name}");
        }
    }
}

fn update(files: &[(&str, &Path)]) -> Change {
    let files = files
        .iter()
        .map(|(at, new)| (at.to_string(), new.to_path_buf()));
    Change::Update {
        files: files.collect(),
        level: Level::Normal,
    }
}

/// New contents get the place and name of the old ones, and nothing else changes.
#[test]
fn files_can_be_updated_in_every_kind() {
    for format in MakeFormat::ALL {
        for (locked, hide_names, split) in [
            (false, false, None),
            (true, false, None),
            (true, true, None),
            (false, false, Some(700_000)),
        ] {
            let can_lock = format.can_have_password();
            if locked && !can_lock || hide_names && !format.can_hide_names() {
                continue;
            }
            let what = format!("{format:?} {locked} {hide_names} {split:?}");
            let options = Options {
                format,
                hide_names,
                split,
                password: locked.then(|| Password::new("pw")),
                ..Options::default()
            };
            let case = Case::new(&Options::default());
            fs::write(case.path("t/large"), noise(4, 900_000)).unwrap();
            let to = case.path(&format!("u{}", format.ending()));
            let made = create(&to, &[case.path("t")], &options, &Progress::new()).unwrap();
            let password = locked.then_some("pw");
            let read = || {
                let password = password.map(Password::new);
                Archive::open(&made.path, password.as_ref(), &Progress::new()).unwrap()
            };
            let all = |archive: &Archive| {
                let to = tempdir().unwrap();
                let quiet = Progress::new();
                archive
                    .extract(to.path(), None, Existing::KeepBoth, &quiet)
                    .unwrap();
                snapshot(to.path())
            };
            let mut before = all(&read());
            // The name of the new file doesn't matter.
            fs::write(case.path("x 2"), "new").unwrap();
            fs::write(case.path("y"), noise(5, 800_000)).unwrap();
            let (x, y) = (case.path("x 2"), case.path("y"));
            let change = update(&[("t/in/b.txt", &x), ("t/a.txt", &y)]);
            read().change(&change, &Progress::new()).unwrap();
            let mut after = all(&read());
            for (name, new) in [("t/in/b.txt", &x), ("t/a.txt", &y)] {
                before.remove(name).unwrap();
                match after.remove(name) {
                    Some(Node::File { data, .. }) => assert_eq!(data, fs::read(new).unwrap()),
                    other => panic!("{what}: {name} is {}", other.is_some()),
                }
            }
            assert!(before == after, "{what}: the rest is the same");
            let files = read().entries;
            assert!(
                files
                    .iter()
                    .filter(|e| e.size > 0)
                    .all(|e| e.locked == locked)
            );
            case.assert_clean();
        }
    }
}

#[test]
fn updating_something_else_changes_nothing() {
    let case = Case::new(&Options::default());
    let before = fs::read(&case.zip).unwrap();
    let new = case.path("new");
    fs::write(&new, "new").unwrap();
    // A folder would go with everything in it.
    let result = case.change(update(&[("t/in", &new)]));
    assert!(matches!(result, Err(Error::Changed)), "{result:?}");
    let result = case.change(update(&[("t/a.txt", &case.path("t"))]));
    assert!(matches!(result, Err(Error::Changed)), "{result:?}");
    let result = case.change(update(&[("t/a.txt", &case.path("gone"))]));
    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert_eq!(fs::read(&case.zip).unwrap(), before);
    // One that was deleted in the archive meanwhile comes back.
    case.change(delete(&["t/a.txt"])).unwrap();
    case.change(update(&[("t/a.txt", &new)])).unwrap();
    assert_eq!(case.contents()["t/a.txt"], b"new");
    case.assert_clean();
}

/// Appends an item with everything set that boomzip itself doesn't use.
fn append(tar: &mut tar::Builder<Vec<u8>>, kind: tar::EntryType, name: &str, rest: &str) {
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(kind);
    header.set_mode(0o4751);
    header.set_mtime(1_234_567);
    header.set_uid(4321);
    header.set_gid(1234);
    header.set_username("somebody").unwrap();
    header.set_size(0);
    if kind.is_hard_link() || kind.is_symlink() {
        tar.append_link(&mut header, name, rest).unwrap();
    } else {
        header.set_size(rest.len() as u64);
        tar.append_data(&mut header, name, rest.as_bytes()).unwrap();
    }
}

/// All raw items: path, link target, header and contents.
fn raw_items(bytes: &[u8]) -> Vec<(String, String, tar::Header, Vec<u8>)> {
    let mut archive = tar::Archive::new(bytes);
    let entries = archive.entries().unwrap().map(|entry| {
        let mut entry = entry.unwrap();
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        let (path, header) = (text(&entry.path_bytes()), entry.header().clone());
        let link = entry.link_name_bytes().map(|link| text(&link));
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut data).unwrap();
        (path, link.unwrap_or_default(), header, data)
    });
    entries.collect()
}

#[test]
fn whatever_else_is_in_a_tar_file_survives() {
    use tar::EntryType as T;
    let case = Case::new(&Options::default());
    let archive = case.path("x.tar");
    let long = format!("d/{}/file", "folder/".repeat(30));
    let long = long.replace("//", "/");
    let mut tar = tar::Builder::new(Vec::new());
    // The library has no name for writing these, so this one is made by hand.
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(T::XGlobalHeader);
    let record = "17 comment=hello\n";
    header.set_size(record.len() as u64);
    tar.append_data(&mut header, "pax", record.as_bytes())
        .unwrap();
    append(&mut tar, T::Regular, "d/first", "contents of the first");
    append(
        &mut tar,
        T::Regular,
        "d/._first",
        "\0\u{5}\u{16}\u{7}attributes",
    );
    append(&mut tar, T::Link, "d/second", "d/first");
    append(&mut tar, T::Link, "d/third", "d/first");
    append(&mut tar, T::Fifo, "d/pipe", "");
    append(&mut tar, T::Symlink, "d/link", "../../outside");
    tar.append_pax_extensions([("path", long.as_bytes()), ("mtime", b"5.25")])
        .unwrap();
    append(&mut tar, T::Regular, "short", "a long name");
    let original = tar.into_inner().unwrap();
    let start = || fs::write(&archive, &original).unwrap();
    let change = |change| open(&archive).change(&change, &Progress::new()).unwrap();
    let items = || raw_items(&fs::read(&archive).unwrap());
    let paths = |items: &[(String, String, tar::Header, Vec<u8>)]| -> Vec<String> {
        items
            .iter()
            .map(|(path, link, ..)| format!("{path}>{link}"))
            .collect()
    };

    // What isn't touched stays the same to the last byte.
    start();
    change(rename("d/second", "2"));
    let (before, after) = (raw_items(&original), items());
    assert_eq!(before.len(), after.len());
    for (old, new) in before.iter().zip(&after) {
        if new.0 != "d/2" {
            assert_eq!((&old.0, &old.1, &old.3), (&new.0, &new.1, &new.3));
            assert_eq!(old.2.as_bytes(), new.2.as_bytes(), "{}", old.0);
        }
        if new.0.starts_with("d/") {
            assert_eq!(new.2.uid().unwrap(), 4321);
            assert_eq!(new.2.username().unwrap(), Some("somebody"));
            assert_eq!(new.2.mode().unwrap(), 0o4751);
        }
    }

    // The links to a file follow it, and so do its attributes.
    start();
    change(rename("d/first", &"1".repeat(120)));
    let one = format!("d/{}", "1".repeat(120));
    let after = paths(&items());
    assert!(
        after.contains(&format!("d/._{}>", "1".repeat(120))),
        "{after:?}"
    );
    assert!(after.contains(&format!("d/second>{one}")), "{after:?}");

    // A link takes the place of its file.
    start();
    change(delete(&["d/first", "d/link"]));
    let after = items();
    let second = after.iter().find(|(path, ..)| path == "d/second").unwrap();
    assert_eq!(
        (&*second.1, &*second.3),
        ("", &b"contents of the first"[..])
    );
    assert!(paths(&after).contains(&"d/third>d/second".into()));
    assert!(!paths(&after).iter().any(|path| path.contains("first")));

    // Its path is in an extra record, next to one that has to stay.
    start();
    change(rename("d", "e"));
    let all = open(&archive).entries;
    assert!(
        all.iter().any(|e| e.path == long.replacen('d', "e", 1)),
        "{all:?}"
    );
    let bytes = fs::read(&archive).unwrap();
    assert!(bytes.windows(13).any(|w| w == b"14 mtime=5.25"));
    // Files in it can only be read if all of it was found.
    open(&archive).test(&Progress::new()).unwrap();
    case.assert_clean();
}

#[test]
fn locked_7z_files_stay_locked() {
    for hide_names in [false, true] {
        let options = Options {
            format: MakeFormat::SevenZip,
            password: Some(Password::new("pw")),
            hide_names,
            ..Options::default()
        };
        let case = Case::new(&options);
        fs::write(case.path("new"), "new").unwrap();
        let open_it = |password: &str| {
            let password = Password::new(password);
            Archive::open(&case.zip, Some(&password), &Progress::new())
        };
        let change = |password, change: Change| {
            open_it(password).and_then(|a| a.change(&change, &Progress::new()))
        };
        if !hide_names {
            // A name can change without the password. Taking a file out of a block can't.
            case.change(rename("t/a.txt", "b")).unwrap();
            for change in [delete(&["t/b"]), add(&[case.path("new")], "")] {
                let result = case.change(change);
                assert!(matches!(result, Err(Error::PasswordNeeded)), "{result:?}");
            }
            let bytes = fs::read(&case.zip).unwrap();
            for one in [delete(&["t/b"]), add(&[case.path("new")], "")] {
                let result = change("wrong", one);
                assert!(matches!(result, Err(Error::WrongPassword)), "{result:?}");
            }
            assert_eq!(fs::read(&case.zip).unwrap(), bytes);
        } else {
            change("pw", rename("t/a.txt", "b")).unwrap();
        }
        change("pw", delete(&["t/b"])).unwrap();
        change("pw", add(&[case.path("new")], "t")).unwrap();
        let hidden = Archive::open(&case.zip, None, &Progress::new());
        assert_eq!(matches!(hidden, Err(Error::PasswordNeeded)), hide_names);
        let made = open_it("pw").unwrap();
        made.test(&Progress::new()).unwrap();
        assert!(made.entries.iter().filter(|e| e.size > 0).all(|e| e.locked));
        let names: Vec<_> = made.entries.iter().filter(|e| e.size > 0).collect();
        assert_eq!(names.len(), 3);
        case.assert_clean();
    }
}

/// Like the test for ZIP files, for those that are packed again.
#[test]
fn random_damage_in_7z_and_tar_never_makes_a_change_harmful() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").map_or(3000, |r| r.parse().unwrap());
    let case = Case::new(&Options::default());
    let make = |format| {
        let options = Options {
            format,
            if_exists: IfExists::Replace,
            ..Options::default()
        };
        create(&case.zip, &[case.path("t")], &options, &Progress::new()).unwrap();
        fs::read(&case.zip).unwrap()
    };
    let mut seeds = vec![make(MakeFormat::SevenZip), make(MakeFormat::TarZst)];
    if run("tar", &["-cf", "o.tar", "t"], case.dir.path()) {
        seeds.push(fs::read(case.path("o.tar")).unwrap());
    }
    let random = noise(std::process::id().wrapping_add(1).into(), rounds * 40);
    let mut random = random
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize);
    let mut changed = 0;
    for round in 0..rounds / 10 {
        let mut bytes = seeds[round % seeds.len()].clone();
        for _ in 0..random.next().unwrap() % 3 {
            let at = random.next().unwrap() % bytes.len();
            bytes[at] = random.next().unwrap() as u8;
        }
        fs::write(&case.zip, &bytes).unwrap();
        let Ok(archive) = Archive::open(&case.zip, None, &Progress::new()) else {
            continue;
        };
        let change = match round % 2 {
            0 => delete(&["t/in"]),
            _ => rename("t/in", "out"),
        };
        let was_good = archive.test(&Progress::new()).is_ok();
        match archive.change(&change, &Progress::new()) {
            Err(_) => assert_eq!(fs::read(&case.zip).unwrap(), bytes, "round {round}"),
            Ok(_) => {
                changed += 1;
                let made = open(&case.zip);
                if was_good {
                    made.test(&Progress::new()).unwrap();
                }
                assert!(!made.entries.iter().any(|e| e.path.starts_with("t/in")));
            }
        }
    }
    case.assert_clean();
    assert!(changed > rounds / 40, "only {changed} worked");
}

/// `zip -s` makes these. Their positions count from the start of each part.
#[test]
fn split_zips_can_be_changed() {
    let case = Case::new(&Options::default());
    fs::write(case.path("t/noise"), noise(8, 300_000)).unwrap();
    fs::remove_file(&case.zip).unwrap();
    let args = ["-qr", "-s", "64k", "t.zip", "t"];
    if !run("zip", &args, case.dir.path()) {
        return;
    }
    let count = || all_parts(&case.zip).len();
    let before = contents(&case.zip, None);
    let parts = count();
    assert!(parts > 4);
    fs::write(case.path("more"), noise(9, 200_000)).unwrap();
    case.change(add(&[case.path("more")], "t")).unwrap();
    case.change(rename("t/in", "out")).unwrap();
    assert!(count() > parts + 2);
    for part in all_parts(&case.zip) {
        assert!(fs::metadata(part).unwrap().len() <= 64 << 10);
    }
    let after = contents(&case.zip, None);
    assert_eq!(after["t/noise"], before["t/noise"]);
    assert_eq!(after["t/out/b.txt"], before["t/in/b.txt"]);
    assert_eq!(after["t/more"], noise(9, 200_000));
    // `zip` can't join even its own archives on macOS, so this follows the positions by itself.
    let python = "import sys,zlib,struct as s\n\
        p=[open(n,'rb').read() for n in sys.argv[1:]]\n\
        whole=b''.join(p); starts=[sum(map(len,p[:i])) for i in range(len(p))]\n\
        assert whole[:4]==b'PK\\x07\\x08'\n\
        disk,first,here,count,size,at=s.unpack('<HHHHII',p[-1][-18:-2])\n\
        assert disk==len(p)-1\n\
        at+=starts[first]\n\
        for _ in range(count):\n\
        \x20h=s.unpack('<IHHHHHHIIIHHHHHII',whole[at:at+46])\n\
        \x20assert h[0]==0x02014b50\n\
        \x20l=starts[h[13]]+h[16]; f=s.unpack('<IHHHHHIIIHH',whole[l:l+30])\n\
        \x20assert f[0]==0x04034b50\n\
        \x20l+=30+f[9]+f[10]; d=whole[l:l+h[8]]\n\
        \x20d=zlib.decompress(d,-15) if h[4] else d\n\
        \x20assert zlib.crc32(d)==h[7] and len(d)==h[9]\n\
        \x20at+=46+h[10]+h[11]+h[12]";
    let parts = all_parts(&case.zip);
    let in_order = parts[1..].iter().chain(&parts[..1]);
    let in_order = in_order.map(|part| part.to_str().unwrap());
    let args: Vec<_> = ["-I", "-c", python].into_iter().chain(in_order).collect();
    run("python3", &args, case.dir.path());

    // A stranger's file in the way of a new part stops it, and everything stays.
    let bytes = |_: ()| -> Vec<_> {
        all_parts(&case.zip)
            .iter()
            .map(|p| fs::read(p).unwrap())
            .collect()
    };
    let old = bytes(());
    let stranger = case.path(&format!("t.z{:02}", old.len()));
    fs::create_dir(&stranger).unwrap();
    fs::write(case.path("big"), noise(10, 200_000)).unwrap();
    assert!(case.change(add(&[case.path("big")], "")).is_err());
    fs::remove_dir(&stranger).unwrap();
    assert_eq!(bytes(()), old);

    case.change(delete(&["t/noise", "t/more"])).unwrap();
    assert_eq!(count(), 1, "an ordinary ZIP file again");
    assert_eq!(case.contents().len(), before.len() - 1);
    case.assert_clean();
}

fn old_names(names: Names) -> (&'static encoding_rs::Encoding, [&'static str; 3]) {
    match names {
        Names::Japanese => (
            encoding_rs::SHIFT_JIS,
            [
                "資料/ソース表示.txt",
                "資料/新しい予定.txt",
                "資料/桜の写真.jpg",
            ],
        ),
        _ => (
            encoding_rs::IBM866,
            ["Папка/Отчёт.txt", "Папка/Договор.txt", "Папка/Море.jpg"],
        ),
    }
}

fn paths(archive: &Archive) -> Vec<&str> {
    archive.entries.iter().map(|e| &*e.path).collect()
}

/// Old ZIP files don't say how their names are written. They have to stay readable through every
/// change, also when a change leaves too little to guess from.
#[test]
fn old_names_survive_changes() {
    for names in [Names::Japanese, Names::CyrillicDos] {
        let (encoding, texts) = old_names(names);
        let raw = texts.map(|name| Raw {
            system: 0,
            ..Raw::file(encoding.encode(name).0, name.as_bytes())
        });
        let case = Case::new(&Options::default());
        fs::write(&case.zip, raw_zip(&raw)).unwrap();
        let archive = open(&case.zip);
        assert_eq!(archive.names.as_ref().unwrap().read_as, names);
        assert_eq!(paths(&archive), texts);
        let there = case.contents();
        assert!(texts.iter().all(|t| there.contains_key(*t)), "{there:?}");

        let folder = texts[0].split('/').next().unwrap();
        fs::write(case.path("neu ü.txt"), "new").unwrap();
        case.change(Change::Add {
            inputs: vec![case.path("neu ü.txt")],
            folder: folder.into(),
            level: Level::Fast,
            leave_out: Default::default(),
        })
        .unwrap();
        case.change(Change::Rename {
            path: texts[1].into(),
            name: "é.txt".into(),
        })
        .unwrap();
        case.change(Change::Delete(vec![texts[2].into()])).unwrap();
        let archive = open(&case.zip);
        archive.test(&Progress::new()).unwrap();
        let expected = [
            texts[0],
            &format!("{folder}/é.txt"),
            &format!("{folder}/neu ü.txt"),
        ];
        assert_eq!(paths(&archive), expected);
        case.assert_clean();
    }
}

#[test]
fn old_names_can_be_read_in_another_way() {
    let case = Case::new(&Options::default());
    // “ŁódŹ” as Polish DOS wrote it, which nothing can tell from accents of other languages.
    let raw = Raw::file(b"\x9d\xa2d\x8d.txt", b"x");
    fs::write(&case.zip, raw_zip(&[raw])).unwrap();
    let archive = open(&case.zip);
    let names = archive.names.clone().unwrap();
    assert_eq!(names.read_as, Names::Dos);
    assert_eq!(names.samples(Names::CentralDos), ["ŁódŹ.txt"]);

    let progress = Progress::new();
    progress.read_names_as(Names::CentralDos);
    let archive = Archive::open(&case.zip, None, &progress).unwrap();
    assert_eq!(paths(&archive), ["ŁódŹ.txt"]);
    // The choice stays while this archive is open, also after a change.
    let rename = Change::Rename {
        path: "ŁódŹ.txt".into(),
        name: "a.txt".into(),
    };
    archive.change(&rename, &Progress::new()).unwrap();
    assert_eq!(paths(&archive.reopen(&Progress::new()).unwrap()), ["a.txt"]);
    // Names that say what they are aren't affected.
    assert!(open(&case.zip).names.is_none());
}

/// Some tools write the name again in UTF-8, next to the old one.
#[test]
fn a_second_name_in_utf8_wins() {
    let field = |raw: &[u8], name: &str| {
        let mut data = vec![1];
        data.extend(crc32fast::hash(raw).to_le_bytes());
        data.extend(name.as_bytes());
        [&[0x75, 0x70][..], &(data.len() as u16).to_le_bytes(), &data].concat()
    };
    let raw = b"\x82\xa0.txt";
    let good = Raw {
        extra: field(raw, "Жук.txt"),
        ..Raw::file(raw, b"x")
    };
    // This one belongs to a name that was changed since.
    let stale = Raw {
        extra: field(b"other", "wrong.txt"),
        ..Raw::file(b"caf\x82.txt", b"y")
    };
    let case = Case::new(&Options::default());
    fs::write(&case.zip, raw_zip(&[good, stale])).unwrap();
    assert_eq!(paths(&open(&case.zip)), ["Жук.txt", "café.txt"]);
    case.change(Change::Rename {
        path: "café.txt".into(),
        name: "b.txt".into(),
    })
    .unwrap();
    assert_eq!(paths(&open(&case.zip)), ["Жук.txt", "b.txt"]);
    // A name that leads out of the archive is refused there as well.
    let evil = Raw {
        extra: field(raw, "../evil"),
        ..Raw::file(raw, b"x")
    };
    fs::write(&case.zip, raw_zip(&[evil])).unwrap();
    let result = Archive::open(&case.zip, None, &Progress::new());
    assert!(matches!(result, Err(Error::UnsafePath(_))));
}

fn move_to(paths: &[&str], folder: &str) -> Change {
    Change::Move {
        paths: paths.iter().map(|p| (*p).to_owned()).collect(),
        folder: folder.into(),
    }
}

/// `t.zip`, `t.7z` and `t.tar.gz` with the same contents as `Case::new`.
fn every_kind() -> Vec<Case> {
    let kinds = [MakeFormat::Zip, MakeFormat::SevenZip, MakeFormat::TarGz];
    let make = |format: MakeFormat| {
        let mut case = Case::new(&Options::default());
        if format != MakeFormat::Zip {
            fs::remove_file(&case.zip).unwrap();
            case.zip = case.path("t").with_extension(&format.ending()[1..]);
            let options = Options {
                format,
                ..Options::default()
            };
            create(&case.zip, &[case.path("t")], &options, &Progress::new()).unwrap();
        }
        case
    };
    kinds.into_iter().map(make).collect()
}

#[test]
fn items_can_be_moved() {
    for case in every_kind() {
        let zip = &case.zip;
        let mut expected = case.contents();
        // A folder with everything in it, and a file, into another folder. What is inside a chosen
        // folder doesn't have to be chosen, but may be.
        let change = move_to(&["t/in", "t/in/b.txt", "t/a.txt"], "t/empty");
        assert_eq!(change.new_path("t/in/b.txt").unwrap(), "t/empty/in/b.txt");
        assert_eq!(change.new_path("t/inside"), None);
        case.change(change).unwrap();
        for (from, to) in [
            ("t/a.txt", "t/empty/a.txt"),
            ("t/in/b.txt", "t/empty/in/b.txt"),
            ("t/in/deep/c.txt", "t/empty/in/deep/c.txt"),
        ] {
            let data = expected.remove(from).unwrap();
            expected.insert(to.into(), data);
        }
        let files = |all: BTreeMap<String, Vec<u8>>| -> BTreeMap<String, Vec<u8>> {
            all.into_iter()
                .filter(|(_, data)| !data.is_empty())
                .collect()
        };
        assert_eq!(files(case.contents()), files(expected.clone()), "{zip:?}");

        // Up to the top level.
        case.change(move_to(&["t/empty/a.txt"], "")).unwrap();
        assert!(paths(&open(zip)).contains(&"a.txt"));
        case.assert_clean();
    }
}

#[test]
fn what_cannot_move_stays() {
    for case in every_kind() {
        case.change(Change::Rename {
            path: "t/a.txt".into(),
            name: "B.txt".into(),
        })
        .unwrap();
        let before = fs::read(&case.zip).unwrap();
        for (paths, folder, reason) in [
            (&["t/in"][..], "t/in/deep", "into itself"),
            (&["t/in"], "t/in", "into itself"),
            (&["t/B.txt"], "t/in", "already exists"),
            (&["t/B.txt", "t/in/b.txt"], "t/empty", "Two of these"),
            (&["t/B.txt"], "t/in/b.txt", "not in this archive"),
            (&["t/B.txt"], "nowhere", "not in this archive"),
        ] {
            let list: Vec<_> = paths.iter().map(|p| (*p).to_owned()).collect();
            let problem = open(&case.zip).move_problem(&list, folder);
            assert!(problem.unwrap().contains(reason), "{paths:?} {folder}");
            let result = case.change(move_to(paths, folder));
            assert!(matches!(result, Err(Error::Unsupported(_))));
        }
        // They are there already, or not at all.
        assert!(case.change(move_to(&["t/B.txt"], "t")).is_err());
        assert!(matches!(
            case.change(move_to(&["t/gone.txt"], "t/in")),
            Err(Error::Changed)
        ));
        assert_eq!(fs::read(&case.zip).unwrap(), before);
        case.assert_clean();
    }
}

#[test]
fn new_folders_can_be_made() {
    for case in every_kind() {
        let make = |folder: &str, name: &str| {
            case.change(Change::NewFolder {
                folder: folder.into(),
                name: name.into(),
            })
        };
        make("t/in", "Neu ü").unwrap();
        make("", "top").unwrap();
        let archive = open(&case.zip);
        for path in ["t/in/Neu ü", "top"] {
            let folder = archive.entries.iter().find(|e| e.path == path).unwrap();
            assert_eq!(folder.kind, boomzip::Kind::Folder);
            assert!(folder.modified.is_some());
        }
        case.change(move_to(&["t/a.txt"], "t/in/Neu ü")).unwrap();
        assert!(paths(&open(&case.zip)).contains(&"t/in/Neu ü/a.txt"));
        for (folder, name) in [("t", "IN"), ("", "a/b"), ("", ".."), ("", " ")] {
            assert!(matches!(make(folder, name), Err(Error::Unsupported(_))));
        }
        case.assert_clean();
    }
}

/// Finder's hidden items go with the files they belong to, and links still find their files.
#[test]
fn hidden_items_and_hard_links_follow_a_move() {
    let case = Case::new(&Options::default());
    let raw = [
        Raw::folder("d/", 0o755),
        Raw::file("a.txt", b"text"),
        Raw::file("__MACOSX/._a.txt", b"\0\x05\x16\x07hidden"),
    ];
    fs::write(&case.zip, raw_zip(&raw)).unwrap();
    case.change(move_to(&["a.txt"], "d")).unwrap();
    let bytes = fs::read(&case.zip).unwrap();
    let has = |name: &[u8]| bytes.windows(name.len()).any(|part| part == name);
    assert!(has(b"__MACOSX/d/._a.txt") && !has(b"__MACOSX/._a.txt"));

    let tar = case.path("links.tar");
    let mut out = tar::Builder::new(fs::File::create(&tar).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(4);
    out.append_data(&mut header, "file", &b"text"[..]).unwrap();
    header.set_size(0);
    header.set_entry_type(tar::EntryType::Link);
    out.append_link(&mut header, "link", "file").unwrap();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_mode(0o755);
    out.append_data(&mut header, "d/", &[][..]).unwrap();
    out.finish().unwrap();
    drop(out);
    let change = move_to(&["file"], "d");
    open(&tar).change(&change, &Progress::new()).unwrap();
    let there = contents(&tar, None);
    assert_eq!(there["links/d/file"], b"text");
    assert_eq!(there["links/link"], b"text");
}
