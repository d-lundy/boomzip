//! CAB, DEB and RPM files. boomzip only opens them, so other programs or this file make them.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use boomzip::{
    Archive, Damage, Error, Existing, Format, MakeFormat, Options, Progress, Selection, create,
    looks_like_archive,
};
use common::*;
use sha2::{Digest, Sha256};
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

    fn open(&self, name: &str, bytes: &[u8]) -> boomzip::Result<Archive> {
        Archive::open(&self.save(name, bytes), None, &Progress::new())
    }

    fn extract(&self, archive: &Archive) -> boomzip::Result<boomzip::Extracted> {
        archive.extract(&self.to, None, Existing::KeepBoth, &Progress::new())
    }

    /// Damaged in a way that shows when it is opened, or at the latest when it is read.
    fn fails(&self, name: &str, bytes: &[u8]) -> Error {
        let error = match self.open(name, bytes) {
            Err(error) => error,
            Ok(archive) => {
                let tested = archive.test(&Progress::new());
                assert!(tested.is_err(), "{name}: the test finds nothing");
                self.extract(&archive).unwrap_err()
            }
        };
        assert_eq!(names(&self.to), [""; 0], "nothing may be left");
        error
    }
}

/// Everything that an archive has to be able to do, and what comes out.
fn check(case: &Case, archive: &Archive) -> boomzip::Extracted {
    assert!(looks_like_archive(&archive.path));
    assert!(!archive.can_change());
    archive.test(&Progress::new()).unwrap();
    let damage = archive.find_damage(&Progress::new()).unwrap();
    assert_eq!(damage, Damage::default());
    case.extract(archive).unwrap()
}

type Packer = fn(&Path, &[u8]) -> Vec<u8>;

fn packed_as(dir: &Path, data: &[u8], format: MakeFormat) -> Vec<u8> {
    let (from, to) = (dir.join("unpacked"), dir.join("packed"));
    fs::write(&from, data).unwrap();
    let options = Options {
        format,
        ..replacing()
    };
    let made = create(&to, &[from], &options, &Progress::new()).unwrap();
    fs::read(made.path).unwrap()
}

/// What Linux packages were packed with over the years.
const PACKERS: [(&str, Packer); 6] = [
    ("", |_, data| data.to_vec()),
    (".gz", |dir, data| packed_as(dir, data, MakeFormat::Gz)),
    (".bz2", |dir, data| packed_as(dir, data, MakeFormat::Bz2)),
    (".xz", |dir, data| packed_as(dir, data, MakeFormat::Xz)),
    (".zst", |dir, data| packed_as(dir, data, MakeFormat::Zst)),
    (".lzma", |_, data| {
        let options = lzma_rust2::LzmaOptions::with_preset(6);
        let mut writer =
            lzma_rust2::LzmaWriter::new_use_header(Vec::new(), &options, None).unwrap();
        writer.write_all(data).unwrap();
        writer.finish().unwrap()
    }),
];

const TIME: u64 = 1_700_000_000;

// --- DEB ---

fn tar_with(add: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    add(&mut tar);
    tar.into_inner().unwrap()
}

fn header(kind: tar::EntryType, mode: u32, size: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_mtime(TIME);
    header.set_size(size);
    header
}

fn ar(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    for (name, data) in members {
        writeln!(
            out,
            "{name:<16}{TIME:<12}0     0     100644  {:<10}`",
            data.len()
        )
        .unwrap();
        out.extend(*data);
        if data.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

fn control() -> Vec<u8> {
    tar_with(|tar| {
        let folder = &mut header(tar::EntryType::Directory, 0o755, 0);
        tar.append_data(folder, "./", &b""[..]).unwrap();
        let text = b"Package: sample\n";
        let file = &mut header(tar::EntryType::Regular, 0o644, text.len() as u64);
        tar.append_data(file, "./control", &text[..]).unwrap();
    })
}

fn installed() -> Vec<u8> {
    tar_with(|tar| {
        for path in ["./", "./usr/", "./usr/bin/"] {
            let folder = &mut header(tar::EntryType::Directory, 0o755, 0);
            tar.append_data(folder, path, &b""[..]).unwrap();
        }
        let data = noise(1, 300_001);
        let file = &mut header(tar::EntryType::Regular, 0o755, data.len() as u64);
        tar.append_data(file, "./usr/bin/tool", &data[..]).unwrap();
        let link = &mut header(tar::EntryType::Symlink, 0o777, 0);
        tar.append_link(link, "./usr/bin/link", "tool").unwrap();
        let same = &mut header(tar::EntryType::Link, 0o755, 0);
        tar.append_link(same, "./usr/bin/same", "./usr/bin/tool")
            .unwrap();
    })
}

fn deb(dir: &Path, ending: &str, pack: Packer) -> Vec<u8> {
    ar(&[
        ("debian-binary", b"2.0\n"),
        (&format!("control.tar{ending}"), &pack(dir, &control())),
        (&format!("data.tar{ending}/"), &pack(dir, &installed())),
        ("_gpgorigin", b"a signature"),
    ])
}

#[test]
fn deb_files_open() {
    for (ending, pack) in PACKERS {
        let case = Case::new();
        let bytes = deb(case.dir.path(), ending, pack);
        // The name doesn't matter.
        let archive = case.open("a.package", &bytes).unwrap();
        assert_eq!(archive.format, Format::Deb);
        let made = check(&case, &archive);
        assert_eq!(made.notes, [""; 0], "{ending}");
        assert_eq!(
            names(&made.path),
            [
                "DEBIAN",
                "DEBIAN/control",
                "usr",
                "usr/bin",
                "usr/bin/link",
                "usr/bin/same",
                "usr/bin/tool"
            ]
        );
        let read = |name: &str| fs::read(made.path.join(name)).unwrap();
        assert_eq!(read("DEBIAN/control"), b"Package: sample\n");
        assert!(read("usr/bin/tool") == noise(1, 300_001));
        assert!(read("usr/bin/same") == read("usr/bin/tool"));
        assert!(read("usr/bin/link") == read("usr/bin/tool"));
        let time = fs::metadata(made.path.join("usr/bin/tool")).unwrap();
        let time = time
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH);
        assert_eq!(time.unwrap().as_secs(), TIME);

        let only = Selection {
            folder: "DEBIAN".into(),
            names: ["control".to_owned()].into(),
        };
        let progress = &Progress::new();
        let part = archive.extract(&case.to, Some(&only), Existing::KeepBoth, progress);
        assert_eq!(part.unwrap().path, case.to.join("control"));
    }
}

#[test]
fn strange_deb_files_are_refused() {
    let case = Case::new();
    let (control, data) = (control(), installed());
    let bare = ar(&[("debian-binary", b"2.0\n"), ("control.tar", &control)]);
    assert!(matches!(case.fails("a.deb", &bare), Error::Damaged(_)));
    let new = ar(&[("debian-binary", b"2.0\n"), ("data.tar.new", &data[1..])]);
    assert!(matches!(case.fails("a.deb", &new), Error::Unsupported(_)));
    let evil = tar_with(|tar| {
        let mut file = header(tar::EntryType::Regular, 0o644, 0);
        file.as_old_mut().name[..7].copy_from_slice(b"../evil");
        file.set_cksum();
        tar.append(&file, &b""[..]).unwrap();
    });
    for name in ["control.tar", "data.tar"] {
        let other = [("control.tar", &control[..]), ("data.tar", &data[..])];
        let members = other.map(|(n, d)| if n == name { (n, &evil[..]) } else { (n, d) });
        let bytes = ar(&[("debian-binary", b"2.0\n"), members[0], members[1]]);
        assert!(
            matches!(case.fails("a.deb", &bytes), Error::UnsafePath(_)),
            "{name}"
        );
    }
    // A library of compiled code has the same format around it.
    let library = ar(&[("thing.o", b"code")]);
    assert!(!looks_like_archive(&case.save("a.a", &library)));
}

// --- RPM ---

#[derive(Clone)]
struct Item {
    path: &'static str,
    mode: u16,
    data: Vec<u8>,
    flags: u32,
    inode: u32,
}

fn item(path: &'static str, mode: u16, data: &[u8]) -> Item {
    static INODE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    Item {
        path,
        mode,
        data: data.to_vec(),
        flags: 0,
        inode: INODE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    }
}

const FOLDER: u16 = 0o040_755;
const FILE: u16 = 0o100_644;
const LINK: u16 = 0o120_777;

fn rpm_items() -> Vec<Item> {
    let tool = item("/usr/bin/tool", 0o100_755, &noise(1, 300_001));
    vec![
        item("/usr/bin", FOLDER, b""),
        Item {
            path: "/usr/bin/same",
            ..tool.clone()
        },
        tool,
        item("/usr/bin/link", LINK, b"tool"),
        item("/usr/share/empty", FILE, b""),
        item("/usr/share/ünï €.txt", FILE, b"hello"),
        Item {
            flags: 1 << 6,
            ..item("/var/log/later", FILE, b"not inside")
        },
        item("/dev/thing", 0o020_644, b""),
    ]
}

fn rpm_header(tags: &[(u32, u32, u32, Vec<u8>)]) -> Vec<u8> {
    let (mut index, mut store) = (Vec::new(), Vec::new());
    for (tag, kind, count, data) in tags {
        let width: usize = [1, 1, 1, 2, 4, 8, 1, 1, 1, 1][*kind as usize];
        store.resize(store.len().next_multiple_of(width), 0);
        for number in [*tag, *kind, store.len() as u32, *count] {
            index.extend(number.to_be_bytes());
        }
        store.extend(data);
    }
    let mut out = vec![0x8e, 0xad, 0xe8, 1, 0, 0, 0, 0];
    out.extend((tags.len() as u32).to_be_bytes());
    out.extend((store.len() as u32).to_be_bytes());
    [out, index, store].concat()
}

/// How an RPM file can differ.
#[derive(Clone, Copy, Default)]
struct Ways {
    /// The way for files of 4 GB and more, where the contents have no names.
    is_large: bool,
    has_old_names: bool,
    has_checksum: bool,
}

fn rpm(dir: &Path, items: &[Item], ways: Ways, pack: Packer) -> Vec<u8> {
    let count = items.len() as u32;
    let texts = |all: &mut dyn Iterator<Item = &str>| {
        all.flat_map(|text| [text.as_bytes(), b"\0"].concat())
            .collect::<Vec<u8>>()
    };
    let numbers = |number: &dyn Fn(&Item) -> u32| {
        items
            .iter()
            .flat_map(|item| number(item).to_be_bytes())
            .collect::<Vec<u8>>()
    };
    let split = |item: &Item| item.path.rsplit_once('/').unwrap();
    let folders: Vec<String> = items
        .iter()
        .map(|item| format!("{}/", split(item).0))
        .collect();
    let mut contents = Vec::new();
    let align = |out: &mut Vec<u8>| out.resize(out.len().next_multiple_of(4), 0);
    for (i, item) in items.iter().enumerate() {
        if item.flags != 0 {
            continue;
        }
        let is_last = !items[i + 1..].iter().any(|other| other.inode == item.inode);
        let data = if is_last { &item.data[..] } else { b"" };
        if ways.is_large {
            write!(contents, "07070X{i:08x}").unwrap();
        } else {
            let name = format!(".{}\0", item.path);
            let fields = [
                item.inode,
                item.mode.into(),
                0,
                0,
                1,
                0,
                data.len() as u32,
                0,
                0,
                0,
                0,
                name.len() as u32,
                0,
            ];
            write!(contents, "070701").unwrap();
            for field in fields {
                write!(contents, "{field:08x}").unwrap();
            }
            contents.extend(name.bytes());
        }
        align(&mut contents);
        contents.extend(data);
        align(&mut contents);
    }
    write!(contents, "070701{:0>88}{:08x}{:08x}TRAILER!!!\0", 0, 11, 0).unwrap();
    align(&mut contents);
    let packed = pack(dir, &contents);

    let mut tags = vec![
        (
            1030,
            3,
            count,
            items
                .iter()
                .flat_map(|item| item.mode.to_be_bytes())
                .collect(),
        ),
        (1034, 4, count, numbers(&|_| TIME as u32)),
        (
            1036,
            8,
            count,
            texts(&mut items.iter().map(|item| match item.mode {
                LINK => std::str::from_utf8(&item.data).unwrap(),
                _ => "",
            })),
        ),
        (1037, 4, count, numbers(&|item| item.flags)),
        (1096, 4, count, numbers(&|item| item.inode)),
        (1124, 6, 1, b"cpio\0".to_vec()),
    ];
    if ways.is_large {
        let sizes = items
            .iter()
            .flat_map(|item| (item.data.len() as u64).to_be_bytes());
        tags.push((5008, 5, count, sizes.collect()));
    } else {
        tags.push((1028, 4, count, numbers(&|item| item.data.len() as u32)));
    }
    if ways.has_old_names {
        tags.push((
            1027,
            8,
            count,
            texts(&mut items.iter().map(|item| item.path)),
        ));
    } else {
        let folder_of = (0..count).flat_map(u32::to_be_bytes).collect();
        tags.push((1116, 4, count, folder_of));
        tags.push((
            1117,
            8,
            count,
            texts(&mut items.iter().map(|item| split(item).1)),
        ));
        tags.push((
            1118,
            8,
            count,
            texts(&mut folders.iter().map(|folder| &**folder)),
        ));
    }
    if ways.has_checksum {
        let sum: String = Sha256::digest(&packed)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        tags.push((5092, 8, 1, format!("{sum}\0").into()));
    }

    let mut out = vec![0xed, 0xab, 0xee, 0xdb, 3, 0];
    out.resize(96, 0);
    out.extend(rpm_header(&[
        (1000, 4, 1, vec![0; 4]),
        (62, 7, 3, vec![1; 3]),
    ]));
    out.resize(out.len().next_multiple_of(8), 0);
    out.extend(rpm_header(&tags));
    out.extend(packed);
    out
}

#[test]
fn rpm_files_open() {
    let normal = Ways {
        has_checksum: true,
        ..Ways::default()
    };
    let old = Ways {
        has_old_names: true,
        ..Ways::default()
    };
    let large = Ways {
        is_large: true,
        ..normal
    };
    for (ending, pack) in PACKERS {
        for ways in [normal, old, large] {
            let case = Case::new();
            let bytes = rpm(case.dir.path(), &rpm_items(), ways, pack);
            let archive = case.open("a.rpm", &bytes).unwrap();
            assert_eq!(archive.format, Format::Rpm);
            let made = check(&case, &archive);
            assert_eq!(
                made.notes,
                ["“dev/thing” was left out: it is not a file or folder."],
                "{ending}"
            );
            let root = &made.path;
            assert_eq!(names(&root.join("bin")).len(), 3);
            let read = |name: &str| fs::read(root.join(name)).unwrap();
            assert!(read("bin/tool") == noise(1, 300_001));
            assert!(read("bin/same") == read("bin/tool"));
            assert!(read("bin/link") == read("bin/tool"));
            assert_eq!(read("share/empty"), b"");
            assert_eq!(read("share/ünï €.txt"), b"hello");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let of = |name: &str| fs::metadata(root.join(name)).unwrap();
                assert_eq!(of("bin/tool").ino(), of("bin/same").ino());
                assert_eq!(of("bin/tool").mode() & 0o777, 0o755);
                assert_eq!(of("bin/tool").mtime(), TIME as i64);
            }

            // Only one of two names for a file, which may not be the one with the contents.
            for name in ["same", "tool"] {
                let only = Selection {
                    folder: "usr/bin".into(),
                    names: [name.to_owned()].into(),
                };
                let progress = &Progress::new();
                let part = archive.extract(&case.to, Some(&only), Existing::KeepBoth, progress);
                let part = part.unwrap();
                assert!(part.notes.is_empty());
                assert!(fs::read(part.path).unwrap() == noise(1, 300_001));
            }
        }
    }
}

#[test]
fn false_rpm_files_are_refused() {
    let case = Case::new();
    let dir = case.dir.path();
    let plain = PACKERS[0].1;
    let ways = Ways {
        has_checksum: true,
        ..Ways::default()
    };
    let good = rpm(dir, &rpm_items(), ways, plain);
    // Only the checksum can tell.
    let mut bytes = good.clone();
    let at = bytes.len() - 100_000;
    bytes[at] ^= 1;
    assert!(matches!(case.fails("a.rpm", &bytes), Error::Damaged(_)));
    let archive = case.open("a.rpm", &bytes).unwrap();
    let damage = archive.find_damage(&Progress::new()).unwrap();
    assert_eq!((damage.items.len(), damage.unknown), (0, 5));

    // The list and the contents disagree.
    let (all, fewer) = (rpm_items(), &rpm_items()[..5]);
    let contents_at = |bytes: &[u8]| bytes.windows(6).position(|w| w == b"070701").unwrap();
    let (long, short) = (
        rpm(dir, &all, Ways::default(), plain),
        rpm(dir, fewer, Ways::default(), plain),
    );
    for (head, contents) in [(&long, &short), (&short, &long)] {
        let mixed = [
            &head[..contents_at(head)],
            &contents[contents_at(contents)..],
        ]
        .concat();
        assert!(matches!(case.fails("a.rpm", &mixed), Error::Damaged(_)));
    }

    let evil = [item("/usr/../../evil", FILE, b"2")];
    let bytes = rpm(dir, &evil, Ways::default(), plain);
    assert!(matches!(case.fails("a.rpm", &bytes), Error::UnsafePath(_)));

    // Only the differences to another version.
    let at = good.windows(5).position(|w| w == b"cpio\0").unwrap();
    let mut delta = good;
    delta[at..at + 4].copy_from_slice(b"drpm");
    assert!(matches!(case.fails("a.rpm", &delta), Error::Unsupported(_)));

    let nothing = rpm(dir, &[], Ways::default(), plain);
    assert_eq!(case.open("a.rpm", &nothing).unwrap().entries.len(), 0);
}

// --- CAB ---

/// Name, contents and where they start. Without a start, they follow the file before.
struct Packed<'a> {
    name: &'a [u8],
    data: &'a [u8],
    start: Option<usize>,
}

fn follows<'a>(name: &'a str, data: &'a [u8]) -> Packed<'a> {
    Packed {
        name: name.as_bytes(),
        data,
        start: None,
    }
}

fn cab_sum(data: &[u8], start: u32) -> u32 {
    data.chunks(4).fold(start, |sum, four| match four {
        &[a, b, c, d] => sum ^ u32::from_le_bytes([a, b, c, d]),
        rest => sum ^ rest.iter().fold(0, |all, &b| all << 8 | u32::from(b)),
    })
}

fn cab(folders: &[(bool, &[Packed])], reserve: usize) -> Vec<u8> {
    let (mut files, mut blocks, mut heads) = (Vec::new(), Vec::new(), Vec::new());
    let count: usize = folders.iter().map(|(_, files)| files.len()).sum();
    for (number, (deflated, inside)) in folders.iter().enumerate() {
        let mut data = Vec::new();
        for file in *inside {
            let start = file.start.unwrap_or(data.len());
            data.resize(data.len().max(start + file.data.len()), 0);
            data[start..start + file.data.len()].copy_from_slice(file.data);
            files.extend((file.data.len() as u32).to_le_bytes());
            files.extend((start as u32).to_le_bytes());
            files.extend((number as u16).to_le_bytes());
            // 2023-11-14, 22:13:20
            files.extend([0x6e, 0x57, 0xaa, 0xb1]);
            files.extend(if file.name.is_ascii() {
                [0x20, 0]
            } else {
                [0xa0, 0]
            });
            files.extend(file.name);
            files.push(0);
        }
        heads.push((blocks.len(), data.len().div_ceil(32768), *deflated));
        let mut before: &[u8] = &[];
        for block in data.chunks(32768) {
            let packed = if *deflated {
                let mut deflate = flate2::Compress::new(flate2::Compression::new(6), false);
                if !before.is_empty() {
                    deflate.set_dictionary(before).unwrap();
                }
                let mut out = Vec::with_capacity(40_000);
                out.extend(b"CK");
                deflate
                    .compress_vec(block, &mut out, flate2::FlushCompress::Finish)
                    .unwrap();
                out
            } else {
                block.to_vec()
            };
            before = block;
            let mut sizes = (packed.len() as u16).to_le_bytes().to_vec();
            sizes.extend((block.len() as u16).to_le_bytes());
            sizes.extend(vec![7; reserve]);
            blocks.extend(cab_sum(&sizes, cab_sum(&packed, 0)).to_le_bytes());
            blocks.extend(sizes);
            blocks.extend(packed);
        }
    }
    let extra = if reserve > 0 { 4 + 5 } else { 0 };
    let first_file = 36 + extra + heads.len() * (8 + reserve);
    let first_block = first_file + files.len();
    let mut out = b"MSCF\0\0\0\0".to_vec();
    for number in [first_block + blocks.len(), 0, first_file, 0] {
        out.extend((number as u32).to_le_bytes());
    }
    out.extend([3, 1]);
    for number in [folders.len(), count, if reserve > 0 { 4 } else { 0 }, 77, 0] {
        out.extend((number as u16).to_le_bytes());
    }
    if reserve > 0 {
        out.extend([5, 0, reserve as u8, reserve as u8]);
        out.extend(b"extra");
    }
    for (at, count, deflated) in heads {
        out.extend(((first_block + at) as u32).to_le_bytes());
        out.extend((count as u16).to_le_bytes());
        out.extend((deflated as u16).to_le_bytes());
        out.extend(vec![9; reserve]);
    }
    [out, files, blocks].concat()
}

fn text(size: usize) -> Vec<u8> {
    let words = noise(3, size / 4 + 1);
    let words = words
        .iter()
        .flat_map(|b| [b"call", b"move", b"jump", b"stop"][*b as usize % 4]);
    words.copied().take(size).collect()
}

#[test]
fn cab_files_open() {
    let (long, loose) = (text(200_000), noise(4, 70_000));
    let first = [
        follows("empty", b""),
        follows("Sub\\Folder\\long.txt", &long),
        follows("Sub\\loose.bin", &loose),
        // Installers store equal files once.
        Packed {
            start: Some(200_000),
            ..follows("Sub\\same.bin", &loose)
        },
        follows("ünï €.txt", b"hello"),
    ];
    // Exactly one block, and exactly two.
    let (one, two) = (text(32_768), text(65_536));
    let second = [follows("one", &one), follows("two", &two)];
    for deflated in [false, true] {
        for reserve in [0, 20] {
            let case = Case::new();
            let bytes = cab(&[(deflated, &first), (!deflated, &second)], reserve);
            let archive = case.open("a.cab", &bytes).unwrap();
            assert_eq!(archive.format, Format::Cab);
            let made = check(&case, &archive);
            assert_eq!(made.notes, [""; 0]);
            let read = |name: &str| fs::read(made.path.join(name)).unwrap();
            assert_eq!(names(&made.path).len(), 9);
            assert_eq!(read("empty"), b"");
            assert!(read("Sub/Folder/long.txt") == long);
            assert!(read("Sub/loose.bin") == loose && read("Sub/same.bin") == loose);
            assert_eq!(read("ünï €.txt"), b"hello");
            assert!(read("one") == one && read("two") == two);
            let time = archive.entries[0]
                .modified
                .and_then(boomzip::local_time)
                .unwrap();
            assert_eq!((time.year, time.month, time.day), (2023, 11, 14));
            assert_eq!((time.hour, time.minute, time.second), (22, 13, 20));

            let only = Selection {
                folder: "Sub".into(),
                names: ["same.bin".to_owned()].into(),
            };
            let progress = &Progress::new();
            let part = archive.extract(&case.to, Some(&only), Existing::KeepBoth, progress);
            assert!(fs::read(part.unwrap().path).unwrap() == loose);
        }
    }
}

#[test]
fn false_cab_files_are_refused() {
    let case = Case::new();
    let long = text(100_000);
    let good = cab(&[(true, &[follows("a", &long), follows("b", b"2")])], 0);
    // In the last block, so that only the file that needs it is lost.
    let mut bytes = good.clone();
    let at = bytes.len() - 5;
    bytes[at] ^= 1;
    let archive = case.open("a.cab", &bytes).unwrap();
    let damage = archive.find_damage(&Progress::new()).unwrap();
    assert_eq!(
        (damage.items, damage.unknown),
        (vec!["a".into(), "b".into()], 0)
    );
    assert!(matches!(case.fails("a.cab", &bytes), Error::Damaged(_)));

    let overlap = Packed {
        start: Some(5),
        ..follows("b", &long[..50_000])
    };
    let bytes = cab(&[(false, &[follows("a", &long), overlap])], 0);
    assert!(matches!(case.fails("a.cab", &bytes), Error::Damaged(_)));

    for name in ["..\\evil", "a\\..\\..\\evil", "../evil"] {
        let bytes = cab(&[(false, &[follows(name, b"2")])], 0);
        assert!(matches!(case.fails("a.cab", &bytes), Error::UnsafePath(_)));
    }

    // The number of the folder, and the kind of compression.
    let file = 36 + 8;
    let mut split = good.clone();
    split[file + 8..file + 10].copy_from_slice(&[0xfe, 0xff]);
    assert!(matches!(case.fails("a.cab", &split), Error::Unsupported(_)));
    let mut quantum = good;
    quantum[42] = 2;
    assert!(matches!(
        case.fails("a.cab", &quantum),
        Error::Unsupported(_)
    ));
}

// --- All of them ---

/// Bytes like those of a program, with jumps to a few places, which LZX handles in its own way.
fn program() -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for (i, random) in noise(5, 24_000).into_iter().enumerate() {
        if random % 4 == 0 {
            // One of them is address 0, which some decoders get wrong.
            let to = i32::from(random / 16) * 9_999;
            let distance = to - out.len() as i32;
            out.push(0xe8);
            out.extend(distance.to_le_bytes());
        } else {
            out.extend([b"\x55\x89\xe5", b"\x8b\x45\x08", b"\x5d\xc3\x90"][random as usize % 3]);
        }
        if i == 12_000 {
            out.extend(noise(6, 40_000));
        }
    }
    out
}

fn small_files() -> BTreeMap<&'static str, Vec<u8>> {
    [
        ("data.bin", noise(7, 5000)),
        ("nothing", vec![]),
        ("folder/deep/er/text.txt", text(90_000)),
        ("folder/program", program()),
    ]
    .into()
}

#[cfg(windows)]
fn write_files(root: &Path) {
    for (name, data) in small_files() {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

fn assert_files(root: &Path) {
    for (name, data) in small_files() {
        assert!(fs::read(root.join(name)).unwrap() == data, "{name}");
    }
}

/// Made by `makecab`, because nothing on other systems writes LZX.
#[test]
fn a_cab_file_with_lzx() {
    let case = Case::new();
    let archive = Archive::open(&sample("lzx.cab"), None, &Progress::new()).unwrap();
    assert_files(&check(&case, &archive).path);
}

/// Windows' own program, with every size of LZX's window.
#[cfg(windows)]
fn make_cab(dir: &Path, kind: &str, memory: u32) -> PathBuf {
    let tree = dir.join("tree");
    write_files(&tree);
    let name = format!("{}{memory}.cab", kind.to_lowercase());
    let mut script = format!(
        ".OPTION EXPLICIT\n.Set CabinetNameTemplate={name}\n.Set DiskDirectoryTemplate=\n\
         .Set MaxDiskSize=0\n.Set Cabinet=on\n.Set RptFileName=nul\n.Set InfFileName=nul\n"
    );
    script += match kind {
        "None" => ".Set Compress=off\n",
        _ => ".Set Compress=on\n",
    };
    if kind != "None" {
        script += &format!(".Set CompressionType={kind}\n");
    }
    if memory > 0 {
        script += &format!(".Set CompressionMemory={memory}\n");
    }
    for name in small_files().keys() {
        let from = tree.join(name.replace('/', "\\"));
        script += &format!("\"{}\" \"{}\"\n", from.display(), name.replace('/', "\\"));
    }
    fs::write(dir.join("make.ddf"), script).unwrap();
    assert!(run("makecab", &["/F", "make.ddf"], dir));
    dir.join(name)
}

#[cfg(windows)]
#[test]
fn cab_files_by_windows() {
    let lzx = (15..=21).map(|memory| ("LZX", memory));
    for (kind, memory) in lzx.chain([("MSZIP", 0), ("None", 0)]) {
        let case = Case::new();
        let path = make_cab(case.dir.path(), kind, memory);
        let archive = Archive::open(&path, None, &Progress::new()).unwrap();
        assert_files(&check(&case, &archive).path);
        if let Some(folder) = std::env::var_os("BOOMZIP_SAMPLES") {
            fs::copy(&path, Path::new(&folder).join(path.file_name().unwrap())).unwrap();
        }
    }
}

#[cfg(unix)]
fn assert_same(before: &BTreeMap<String, Node>, after: &Path) {
    let after = snapshot(after);
    for (name, node) in before {
        assert!(after.get(name) == Some(node), "{name} differs");
    }
}

#[cfg(unix)]
#[test]
fn a_deb_file_by_debian() {
    let case = Case::new();
    let dir = case.dir.path();
    let root = dir.join("root");
    fs::create_dir_all(root.join("DEBIAN")).unwrap();
    let control = "Package: sample\nVersion: 1\nArchitecture: all\n\
                   Maintainer: Nobody <nobody@example.com>\nDescription: Sample\n";
    fs::write(root.join("DEBIAN/control"), control).unwrap();
    sample_tree(&root);
    // Everything in a package can be read by everybody.
    for kind in ["none", "gzip", "xz", "zstd"] {
        let packing = format!("-Z{kind}");
        let args = ["--root-owner-group", &packing, "-b", "root", "a.deb"];
        if !run("dpkg-deb", &args, dir) {
            return;
        }
        let archive = Archive::open(&dir.join("a.deb"), None, &Progress::new()).unwrap();
        assert_eq!(archive.format, Format::Deb);
        assert_same(&snapshot(&root), &check(&case, &archive).path);
    }
}

#[cfg(unix)]
#[test]
fn an_rpm_file_by_red_hat() {
    let case = Case::new();
    let dir = case.dir.path();
    let tree = sample_tree(dir);
    fs::hard_link(tree.join("mixed"), tree.join("deep/mixed too")).unwrap();
    let before = snapshot(&tree);
    let spec = format!(
        "%define __os_install_post %{{nil}}\nName: sample\nVersion: 1\nRelease: 1\n\
         Summary: Sample\nLicense: None\nBuildArch: noarch\nAutoReqProv: no\n%description\nSample\n\
         %install\nmkdir -p %{{buildroot}}/opt\ncp -a '{}' %{{buildroot}}/opt/sample\n\
         %files\n/opt/sample\n",
        tree.display()
    );
    fs::write(dir.join("sample.spec"), spec).unwrap();
    for packing in ["w9.gzdio", "w9.bzdio", "w6.xzdio", "w6.lzdio", "w3.zstdio"] {
        let top = format!("_topdir {}", dir.join("rpm").display());
        let packing = format!("_binary_payload {packing}");
        let args = ["-bb", "--quiet", "-D", &top, "-D", &packing, "sample.spec"];
        if !run("rpmbuild", &args, dir) {
            return;
        }
        let path = dir.join("rpm/RPMS/noarch/sample-1-1.noarch.rpm");
        let archive = Archive::open(&path, None, &Progress::new()).unwrap();
        assert_eq!(archive.format, Format::Rpm);
        assert_same(&before, &check(&case, &archive).path.join("sample"));
    }
}

fn remove(made: &Path) {
    match made.is_dir() {
        true => boomzip::remove_tree(made),
        false => fs::remove_file(made).unwrap(),
    }
}

/// Without the checksums of its blocks, so that damage gets as far as the decoder.
fn lzx_without_checksums() -> Vec<u8> {
    let mut bytes = fs::read(sample("lzx.cab")).unwrap();
    let number = |bytes: &[u8], at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize;
    let mut at = number(&bytes, 36) | number(&bytes, 38) << 16;
    for _ in 0..number(&bytes, 40) {
        bytes[at..at + 4].fill(0);
        at += 8 + number(&bytes, at + 4);
    }
    assert_eq!(at, bytes.len());
    bytes
}

/// One of each kind.
fn each_kind(dir: &Path) -> Vec<(&'static str, Vec<u8>)> {
    let ways = Ways {
        has_checksum: true,
        ..Ways::default()
    };
    let large = Ways {
        is_large: true,
        ..Ways::default()
    };
    let items: Vec<Item> = rpm_items()
        .into_iter()
        .map(|mut item| {
            item.data.truncate(3000);
            item
        })
        .collect();
    let long = text(70_000);
    let files = [follows("a\\long", &long), follows("b", &long[..2000])];
    let (plain, gz) = (PACKERS[0].1, PACKERS[1].1);
    vec![
        (
            "plain.deb",
            ar(&[
                ("debian-binary", b"2.0\n"),
                ("control.tar", &control()),
                ("data.tar", &control()),
            ]),
        ),
        ("gz.deb", deb(dir, ".gz", gz)),
        ("plain.rpm", rpm(dir, &items, Ways::default(), plain)),
        ("large.rpm", rpm(dir, &items, large, plain)),
        ("gz.rpm", rpm(dir, &items, ways, gz)),
        ("stored.cab", cab(&[(false, &files)], 0)),
        ("lzx.cab", lzx_without_checksums()),
        ("deflated.cab", cab(&[(true, &files), (true, &files)], 8)),
    ]
}

#[test]
fn cut_off_files() {
    let case = Case::new();
    for (name, whole) in each_kind(case.dir.path()) {
        for cut in (100..whole.len()).step_by(whole.len() / 40) {
            let Ok(archive) = case.open(name, &whole[..cut]) else {
                continue;
            };
            let damage = archive.find_damage(&Progress::new()).unwrap();
            match case.extract(&archive) {
                // Only the end is missing, which has no contents.
                Ok(made) => {
                    assert_eq!(damage, Damage::default(), "{name} at {cut}");
                    remove(&made.path);
                }
                Err(Error::Damaged(_)) => {
                    assert!(damage != Damage::default(), "{name} at {cut}");
                }
                Err(error) => panic!("{name} at {cut}: {error:?}"),
            }
            assert_eq!(names(&case.to), [""; 0]);
        }
    }
}

/// What a file says about itself can be wrong in any way. That must never do harm.
#[test]
fn random_damage() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").map_or(4000, |r| r.parse().unwrap());
    let case = Case::new();
    let kinds = each_kind(case.dir.path());
    let before = fs::read_dir(case.dir.path()).unwrap().count();
    let random = noise(std::process::id().into(), rounds * 64);
    let mut random = random
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize);
    let mut opened = 0;
    for round in 0..rounds {
        let (name, whole) = &kinds[round % kinds.len()];
        let mut bytes = whole.clone();
        for _ in 0..1 + random.next().unwrap() % 4 {
            // The lists are in front, and most of what can go wrong is there.
            let most = [600, bytes.len()][random.next().unwrap() % 2].min(bytes.len());
            let at = random.next().unwrap() % most;
            bytes[at] = random.next().unwrap() as u8;
        }
        let Ok(archive) = case.open("a", &bytes) else {
            continue;
        };
        opened += 1;
        let _ = archive.find_damage(&Progress::new());
        if let Ok(made) = case.extract(&archive) {
            remove(&made.path);
        }
        assert_eq!(names(&case.to), [""; 0], "{name}, round {round}");
    }
    assert!(opened > rounds / 10, "only {opened} could be opened");
    let left = fs::read_dir(case.dir.path()).unwrap().count();
    assert_eq!(left, before + 1, "nothing may appear next to it");
}
