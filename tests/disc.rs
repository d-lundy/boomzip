//! ISO files, made by other programs because boomzip only opens them.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use boomzip::{
    Archive, Damage, Error, Existing, Format, Kind, Progress, Selection, looks_like_archive,
};
use common::*;
use tempfile::tempdir;

const KINDS: [&str; 4] = ["iso", "joliet", "rockridge", "udf"];

/// The same few files on a disc of each kind.
fn disc(kind: &str) -> Vec<u8> {
    let packed = fs::File::open(sample(&format!("{kind}.iso.gz"))).unwrap();
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(packed)
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn open(path: &Path) -> Archive {
    let archive = Archive::open(path, None, &Progress::new()).unwrap();
    assert_eq!(archive.format, Format::Iso);
    archive
}

fn data() -> Vec<u8> {
    (0..5000u32).map(|i| ((i * i) >> 3) as u8).collect()
}

#[test]
fn discs_of_every_kind() {
    let dir = tempdir().unwrap();
    for kind in KINDS {
        let path = dir.path().join(format!("{kind}.iso"));
        fs::write(&path, disc(kind)).unwrap();
        assert!(looks_like_archive(&path));
        let archive = open(&path);
        assert!(!archive.can_change());
        archive.test(&Progress::new()).unwrap();
        let damage = archive.find_damage(&Progress::new()).unwrap();
        assert_eq!(damage, Damage::default());

        let items: BTreeMap<&str, _> = archive.entries.iter().map(|e| (&*e.path, e)).collect();
        if kind == "rockridge" || kind == "udf" {
            assert_eq!(items["empty/link"].kind, Kind::Link);
        }
        // Only the oldest kind has no other names than these.
        let spell = |name: &str| match kind {
            "iso" => name.to_uppercase(),
            _ => name.to_owned(),
        };
        let file = items[&*spell("data.bin")];
        assert_eq!((file.kind, file.size), (Kind::File, 5000), "{kind}");
        assert!(file.modified.is_some());
        if kind == "rockridge" || kind == "udf" {
            assert_eq!(file.modified, Some(1_577_934_245), "{kind}");
        }
        assert_eq!(items[&*spell("nothing")].size, 0);
        let folder = spell("A long folder name");
        assert_eq!(items[&*folder].kind, Kind::Folder);
        assert!(items.contains_key(&*spell("empty")));

        let to = dir.path().join(format!("to {kind}"));
        fs::create_dir(&to).unwrap();
        let extracted = unzip(&path, &to).unwrap();
        assert!(extracted.notes.is_empty(), "{:?}", extracted.notes);
        assert_eq!(extracted.path, to.join(kind));
        let read = |name: &str| fs::read(extracted.path.join(name)).unwrap();
        assert_eq!(read(&file.path), data());
        let deep = format!("{folder}/1/2/3/4/5/6/7/8/{}", spell("deep.txt"));
        assert_eq!(read(&deep), b"deep");
        if kind != "iso" {
            assert_eq!(read("A long folder name/ünï €.txt"), b"hello");
        }

        #[cfg(unix)]
        if kind == "rockridge" || kind == "udf" {
            let link = fs::read_link(extracted.path.join("empty/link")).unwrap();
            assert_eq!(link, Path::new("../A long folder name"));
        }

        // A part of it, as when something is dragged out.
        let selection = Selection {
            folder: folder.clone(),
            names: ["1".to_owned()].into(),
        };
        let part = archive.extract(&to, Some(&selection), Existing::KeepBoth, &Progress::new());
        assert_eq!(part.unwrap().path, to.join("1"));
    }
}

/// Some programs keep all permissions, and some only whether a file can be started.
#[cfg(unix)]
fn with_modes(tree: &Path, change: fn(u32) -> u32) -> BTreeMap<String, Node> {
    let mut all = snapshot(tree);
    for node in all.values_mut() {
        if let Node::File { mode, .. } = node {
            *mode = change(*mode);
        }
    }
    all
}

#[cfg(unix)]
fn assert_same(before: &BTreeMap<String, Node>, after: &Path) {
    let after = snapshot(after);
    // Apple's programs spell accents as separate characters.
    let spell = |name: &str| name.replace("i\u{308}", "ï");
    let after: BTreeMap<_, _> = after.into_iter().map(|(n, v)| (spell(&n), v)).collect();
    for (name, node) in before {
        assert!(after.get(name) == Some(node), "{name} differs");
    }
    assert_eq!(before.len(), after.len());
}

#[cfg(unix)]
#[test]
fn a_whole_tree_by_other_programs() {
    let dir = tempdir().unwrap();
    let tree = sample_tree(dir.path());
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    if run(
        "bsdtar",
        &["--format=iso9660", "-cf", "rock.iso", "sample"],
        dir.path(),
    ) {
        let made = unzip(&dir.path().join("rock.iso"), &to).unwrap();
        let expected = with_modes(&tree, |mode| if mode & 0o100 == 0 { 0o644 } else { 0o755 });
        assert_same(&expected, &made.path);
    }
    if cfg!(target_os = "macos") {
        let args = ["makehybrid", "-quiet", "-udf", "-o", "wide.iso", "sample"];
        assert!(run("hdiutil", &args, dir.path()));
        let made = unzip(&dir.path().join("wide.iso"), &to).unwrap();
        // The owner can always change a copy.
        let expected = with_modes(&tree, |mode| mode | 0o200);
        assert_same(&expected, &made.path);
    }
}

/// Windows can make discs too, in the versions of UDF that its own installers and Blu-ray use.
#[cfg(windows)]
#[test]
fn discs_by_windows() {
    const SCRIPT: &str = r#"
param($From, $To, [int]$Kinds, [int]$Revision)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
public static class Disc {
    public static void Save(object from, string to, int size, int count) {
        var stream = (IStream)from;
        var buffer = new byte[size];
        var read = Marshal.AllocHGlobal(4);
        using (var file = File.Create(to)) {
            for (; count > 0; count--) {
                stream.Read(buffer, size, read);
                file.Write(buffer, 0, Marshal.ReadInt32(read));
            }
        }
        Marshal.FreeHGlobal(read);
    }
}
'@
$image = New-Object -ComObject IMAPI2FS.MsftFileSystemImage
$image.FileSystemsToCreate = $Kinds
if ($Revision) { $image.UDFRevision = $Revision }
$image.FreeMediaBlocks = 0
$image.Root.AddTree($From, $false)
$result = $image.CreateResultImage()
[Disc]::Save($result.ImageStream, $To, $result.BlockSize, $result.TotalBlocks)
"#;
    let dir = tempdir().unwrap();
    let tree = dir.path().join("tree");
    fs::create_dir_all(tree.join("A long folder name/deep/er")).unwrap();
    let mut files = BTreeMap::new();
    for i in 0..300 {
        let name = format!("A long folder name/a file with number {i} €.bin");
        files.insert(name, noise(i, 1000 + i as usize * 100));
    }
    files.insert("A long folder name/deep/er/empty".into(), vec![]);
    files.insert("large".into(), noise(7, 5_000_001));
    for (name, data) in &files {
        fs::write(tree.join(name), data).unwrap();
    }
    let script = dir.path().join("make.ps1");
    // Older versions of PowerShell need the mark in front to read it as UTF-8.
    fs::write(&script, format!("\u{feff}{SCRIPT}")).unwrap();
    // Joliet, UDF, and all of them on one disc.
    for (kinds, revision) in [(3, 0), (4, 0x102), (4, 0x201), (4, 0x250), (7, 0x102)] {
        let path = dir.path().join(format!("{kinds}-{revision:x}.iso"));
        let [kinds, revision] = [kinds, revision].map(|n| n.to_string());
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg(&tree)
            .arg(&path)
            .args([&kinds, &revision])
            .output()
            .unwrap();
        assert!(output.status.success(), "{kinds} {revision}: {output:?}");
        let archive = open(&path);
        archive.test(&Progress::new()).unwrap();
        let to = dir.path().join(format!("to {kinds} {revision}"));
        fs::create_dir(&to).unwrap();
        let made = unzip(&path, &to).unwrap();
        for (name, data) in &files {
            let read = fs::read(made.path.join(name));
            assert!(read.is_ok_and(|read| read == *data), "{path:?}: {name}");
        }
    }
}

/// What a disc says about itself can be wrong in any way. That must never do harm.
#[test]
fn random_damage() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").map_or(3000, |r| r.parse().unwrap());
    let dir = tempdir().unwrap();
    let path = dir.path().join("a.iso");
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    let discs = KINDS.map(disc);
    // Most of a disc is empty. Damage there would prove nothing.
    let used = discs.each_ref().map(|disc| {
        let used = disc.iter().enumerate().filter(|(_, b)| **b != 0);
        used.map(|(at, _)| at).collect::<Vec<_>>()
    });
    let seed = std::env::var("FUZZ_SEED").map_or(std::process::id(), |s| s.parse().unwrap());
    let random = noise(seed.into(), rounds * 64);
    let mut random = random
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize);
    let mut opened = 0;
    for round in 0..rounds {
        let kind = round % KINDS.len();
        let mut bytes = discs[kind].clone();
        for _ in 0..1 + random.next().unwrap() % 4 {
            let used = &used[kind];
            let at = used[random.next().unwrap() % used.len()] + random.next().unwrap() % 3;
            if let Some(byte) = bytes.get_mut(at) {
                *byte = random.next().unwrap() as u8;
            }
        }
        // Without this, the checksum of a tag would find nearly all of it.
        if KINDS[kind] == "udf" {
            for tag in bytes.chunks_mut(2048).filter(|sector| sector[0] != 0) {
                let sum = |all: u8, i: usize| all.wrapping_add(if i == 4 { 0 } else { tag[i] });
                tag[4] = (0..16).fold(0, sum);
            }
        }
        fs::write(&path, &bytes).unwrap();
        let progress = Progress::new();
        let Ok(archive) = Archive::open(&path, None, &progress) else {
            continue;
        };
        opened += 1;
        let _ = archive.find_damage(&progress);
        // Gaps can make a file huge without needing any space in the ISO.
        let size: u64 = archive.entries.iter().map(|e| e.size).sum();
        if size < 50_000_000
            && let Ok(made) = archive.extract(&to, None, Existing::KeepBoth, &progress)
        {
            // It is a file if the damage left only one.
            boomzip::remove(&made.path).unwrap();
        }
        assert_eq!(names(&to), [""; 0], "seed {seed}, round {round}");
    }
    assert!(opened > rounds / 10, "only {opened} could be opened");
    let left = fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(left, 2, "nothing may appear next to it");
}

#[test]
fn cut_off_discs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a.iso");
    let to = dir.path().join("to");
    fs::create_dir(&to).unwrap();
    for kind in KINDS {
        let whole = disc(kind);
        for cut in (32_768..whole.len()).step_by(whole.len() / 60) {
            fs::write(&path, &whole[..cut]).unwrap();
            let Ok(archive) = Archive::open(&path, None, &Progress::new()) else {
                continue;
            };
            let damage = archive.find_damage(&Progress::new()).unwrap();
            let result = archive.extract(&to, None, Existing::KeepBoth, &Progress::new());
            match result {
                // Only what comes after the last file is missing.
                Ok(made) => {
                    assert_eq!(damage, Damage::default());
                    let name = if kind == "iso" {
                        "DATA.BIN"
                    } else {
                        "data.bin"
                    };
                    assert_eq!(fs::read(made.path.join(name)).unwrap(), data());
                    boomzip::remove_tree(&made.path);
                }
                Err(Error::Damaged(_)) => assert!(!damage.items.is_empty()),
                Err(error) => panic!("{error:?}"),
            }
            assert_eq!(names(&to), [""; 0]);
        }
    }
}

/// Where a folder of the plain disc says it is.
fn folder_record(bytes: &[u8], name: &str) -> usize {
    let at = bytes.windows(name.len()).enumerate().position(|(at, w)| {
        let is_record = at > 33 && usize::from(bytes[at - 1]) == name.len();
        w == name.as_bytes() && is_record && bytes[at - 8] & 2 != 0
    });
    at.unwrap() - 33
}

#[test]
fn folders_inside_each_other() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a.iso");
    let mut bytes = disc("iso");
    let record = folder_record(&bytes, "EMPTY");
    // The top folder, as the first descriptor has it.
    let root = bytes[16 * 2048 + 156 + 2..][..16].to_vec();
    bytes[record + 2..][..16].copy_from_slice(&root);
    fs::write(&path, bytes).unwrap();
    let error = Archive::open(&path, None, &Progress::new()).err().unwrap();
    assert!(matches!(error, Error::Damaged(_)), "{error:?}");
}

#[test]
fn names_that_lead_outside() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a.iso");
    let mut bytes = disc("iso");
    let record = folder_record(&bytes, "EMPTY");
    bytes[record + 33..][..5].copy_from_slice(b"../ab");
    fs::write(&path, bytes).unwrap();
    let error = Archive::open(&path, None, &Progress::new()).err().unwrap();
    assert!(matches!(error, Error::UnsafePath(_)), "{error:?}");
}
