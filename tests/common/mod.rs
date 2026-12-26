#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use boomzip::{
    Archive, Created, Existing, Extracted, IfExists, Options, Password, Progress, Result, create,
    use_rar_helper,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Node {
    Folder {
        mode: u32,
        modified: i64,
    },
    File {
        mode: u32,
        modified: i64,
        data: Vec<u8>,
    },
    Link(PathBuf),
}

/// Everything under `root`, by relative path.
pub fn snapshot(root: &Path) -> BTreeMap<String, Node> {
    fn walk(root: &Path, at: &Path, all: &mut BTreeMap<String, Node>) {
        for item in fs::read_dir(at).unwrap() {
            let path = item.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let (mode, modified) = (mode(&meta), modified(&meta));
            let node = if meta.is_dir() {
                walk(root, &path, all);
                Node::Folder { mode, modified }
            } else if meta.is_symlink() {
                Node::Link(fs::read_link(&path).unwrap())
            } else {
                let data = fs::read(&path).unwrap();
                Node::File {
                    mode,
                    modified,
                    data,
                }
            };
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let name = if cfg!(windows) {
                name.replace('\\', "/")
            } else {
                name.to_owned()
            };
            all.insert(name, node);
        }
    }
    let mut all = BTreeMap::new();
    walk(root, root, &mut all);
    all
}

pub fn names(root: &Path) -> Vec<String> {
    snapshot(root).into_keys().collect()
}

pub fn noise(seed: u64, length: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..length)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

fn modified(meta: &fs::Metadata) -> i64 {
    match meta.modified().unwrap().duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

#[cfg(unix)]
fn mode(meta: &fs::Metadata) -> u32 {
    std::os::unix::fs::MetadataExt::mode(meta) & 0o7777
}

/// Windows has no such permissions.
#[cfg(windows)]
fn mode(_: &fs::Metadata) -> u32 {
    0
}

pub fn chmod(path: impl AsRef<Path>, mode: u32) {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    #[cfg(windows)]
    let _ = (path, mode);
}

pub fn symlink(target: &str, at: impl AsRef<Path>) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    // Needs an administrator or Developer Mode, which CI has.
    #[cfg(windows)]
    {
        let target = PathBuf::from(target.replace('/', "\\"));
        if at.as_ref().parent().unwrap().join(&target).is_dir() {
            std::os::windows::fs::symlink_dir(&target, at).unwrap();
        } else {
            std::os::windows::fs::symlink_file(&target, at).unwrap();
        }
    }
}

pub fn touch(path: impl AsRef<Path>, unix: u64) {
    #[cfg(unix)]
    let file = fs::File::open(path).unwrap();
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        // Folders open only with this flag.
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    };
    let time = UNIX_EPOCH + std::time::Duration::from_secs(unix);
    file.set_times(fs::FileTimes::new().set_modified(time))
        .unwrap();
}

/// A folder with a bit of everything: sizes around every internal limit, odd names, links.
pub fn sample_tree(parent: &Path) -> PathBuf {
    let root = parent.join("sample");
    fs::create_dir_all(root.join("empty folder")).unwrap();
    fs::create_dir_all(root.join("deep/er/and/deeper")).unwrap();
    fs::write(root.join("empty"), "").unwrap();
    fs::write(root.join("one"), "1").unwrap();
    fs::write(root.join("text.txt"), "hello world\n".repeat(9000)).unwrap();
    fs::write(root.join("noise.bin"), noise(1, 300_000)).unwrap();
    const MIB: usize = 1 << 20;
    for (i, size) in [MIB - 1, MIB, MIB + 1, 3 * MIB + 77]
        .into_iter()
        .enumerate()
    {
        fs::write(
            root.join(format!("deep/noise-{size}")),
            noise(i as u64 + 2, size),
        )
        .unwrap();
        let text: Vec<u8> = (0..size)
            .map(|i| b"abcdefgh\n"[(i / 7 + i / 1000) % 9])
            .collect();
        fs::write(root.join(format!("deep/er/text-{size}")), text).unwrap();
    }
    let mixed = [noise(9, MIB), vec![b'x'; MIB], noise(10, MIB / 2)].concat();
    fs::write(root.join("mixed"), mixed).unwrap();
    fs::write(root.join("日本語 naïve 🎉.txt"), "unicode").unwrap();
    if cfg!(unix) {
        fs::write(root.join("back\\slash"), "b").unwrap();
    }
    fs::write(root.join("deep/er/and/deeper/-dash"), "d").unwrap();
    fs::write(root.join("run.sh"), "#!/bin/sh\n").unwrap();
    chmod(root.join("run.sh"), 0o755);
    fs::write(root.join("read-only"), "r").unwrap();
    fs::write(root.join("private"), "p").unwrap();
    symlink("../text.txt", root.join("deep/link"));
    symlink("nowhere", root.join("dangling"));
    symlink("deep", root.join("to folder"));
    touch(root.join("text.txt"), 1_000_000_000);
    touch(root.join("one"), 1_766_500_001);
    chmod(root.join("read-only"), 0o444);
    chmod(root.join("private"), 0o600);
    touch(root.join("deep/er"), 1_234_567_890);
    touch(root.join("empty folder"), 1_111_111_111);
    root
}

/// The same without a name that makes Windows' own `tar` crash.
pub fn sample_tree_for_tar(parent: &Path) -> PathBuf {
    let root = sample_tree(parent);
    if cfg!(windows) {
        fs::remove_file(root.join("日本語 naïve 🎉.txt")).unwrap();
    }
    root
}

pub fn zip(output: &Path, inputs: &[PathBuf]) -> Result<Created> {
    create(output, inputs, &Options::default(), &Progress::new())
}

pub fn replacing() -> Options {
    Options {
        if_exists: IfExists::Replace,
        ..Options::default()
    }
}

pub fn unzip(archive: &Path, folder: &Path) -> Result<Extracted> {
    unlock(archive, folder, None)
}

pub fn unlock(archive: &Path, folder: &Path, password: Option<&str>) -> Result<Extracted> {
    use_rar_helper(env!("CARGO_BIN_EXE_boomzip"));
    let progress = Progress::new();
    let password = password.map(Password::new);
    Archive::open(archive, password.as_ref(), &progress)?.extract(
        folder,
        None,
        Existing::KeepBoth,
        &progress,
    )
}

/// One entry for a hand-made ZIP file. Every field can lie.
#[derive(Clone)]
pub struct Raw {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub method: u16,
    pub flags: u16,
    pub system: u8,
    pub attributes: u32,
    pub crc: Option<u32>,
    pub size: Option<u32>,
    pub offset: Option<u32>,
    pub extra: Vec<u8>,
}

impl Raw {
    pub fn file(name: impl AsRef<[u8]>, data: &[u8]) -> Self {
        Self {
            name: name.as_ref().to_vec(),
            data: data.to_vec(),
            method: 0,
            flags: 0,
            system: 3,
            attributes: 0o100_644 << 16,
            crc: None,
            size: None,
            offset: None,
            extra: Vec::new(),
        }
    }

    pub fn link(name: &str, target: &str) -> Self {
        Self {
            attributes: 0o120_777 << 16,
            ..Self::file(name, target.as_bytes())
        }
    }

    pub fn folder(name: &str, mode: u32) -> Self {
        Self {
            attributes: (0o040_000 | mode) << 16,
            ..Self::file(name, b"")
        }
    }
}

pub fn raw_zip(entries: &[Raw]) -> Vec<u8> {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    for e in entries {
        let offset = e.offset.unwrap_or(out.len() as u32);
        let mut common = Vec::new();
        common.extend(20u16.to_le_bytes());
        common.extend(e.flags.to_le_bytes());
        common.extend(e.method.to_le_bytes());
        common.extend([0, 0, 0x21, 0]);
        common.extend(e.crc.unwrap_or(crc32fast::hash(&e.data)).to_le_bytes());
        common.extend((e.data.len() as u32).to_le_bytes());
        common.extend(e.size.unwrap_or(e.data.len() as u32).to_le_bytes());
        common.extend((e.name.len() as u16).to_le_bytes());
        common.extend((e.extra.len() as u16).to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(&e.name);
        out.extend(&e.extra);
        out.extend(&e.data);
        directory.extend(b"PK\x01\x02");
        directory.extend([20, e.system]);
        directory.extend(&common);
        directory.extend([0; 6]);
        directory.extend(e.attributes.to_le_bytes());
        directory.extend(offset.to_le_bytes());
        directory.extend(&e.name);
        directory.extend(&e.extra);
    }
    let start = out.len() as u32;
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((directory.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0, 0]);
    out
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

/// A file in `tests/samples`.
pub fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/samples")
        .join(name)
}

/// Runs another program in `folder`. Returns false if this computer doesn't have it.
pub fn run(program: &str, args: &[&str], folder: &Path) -> bool {
    let output = std::process::Command::new(program)
        .args(args)
        .current_dir(folder)
        .output();
    match output {
        // Windows comes with a python3 that only says how to install it.
        Ok(output) if cfg!(windows) && output.status.code() == Some(9009) => false,
        Ok(output) => {
            assert!(
                output.status.success(),
                "{program} {args:?}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            true
        }
        // CI on Linux installs all of them, so a missing one can't go unnoticed there.
        Err(error) if cfg!(target_os = "linux") && program != "ditto" => {
            panic!("{program}: {error}")
        }
        Err(_) => false,
    }
}

pub fn tar_with(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    builder.into_inner().unwrap()
}

pub fn header(kind: tar::EntryType, size: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(0o644);
    header.set_mtime(1_000_000_000);
    header
}
