//! Reads RPM files, the packages of Fedora, Red Hat and openSUSE. In front is a list of the files,
//! which is quick to read. Their contents follow in one compressed stream, in the format of `cpio`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::archive::{Archive, Entry, Kind, Place, Selection, place, reading};
use crate::error::At;
use crate::extract::{Output, Owner};
use crate::packing::{LZMA, Packing};
use crate::source::{Cursor, Source, Watched};
use crate::tarball::{copy, decompressed};
use crate::{Error, Progress, Result, disk, name};

const START: [u8; 4] = [0xed, 0xab, 0xee, 0xdb];
/// The first block is only there for very old programs.
const LEAD: u64 = 96;
const HEADER: [u8; 4] = [0x8e, 0xad, 0xe8, 1];
const LIST: &str = "its list of contents can’t be read";
/// `rpm` itself doesn't accept more either.
const MOST_HEADER_BYTES: u64 = 256 << 20;
const LONGEST_NAME: u32 = 1 << 20;
const TRAILER: &[u8] = b"TRAILER!!!";

/// The numbers that `rpm` gives to what the header can hold.
mod tag {
    pub const SIZES: u32 = 1028;
    pub const MODES: u32 = 1030;
    pub const TIMES: u32 = 1034;
    pub const LINKS: u32 = 1036;
    pub const FLAGS: u32 = 1037;
    pub const USERS: u32 = 1039;
    pub const GROUPS: u32 = 1040;
    pub const DEVICES: u32 = 1095;
    pub const INODES: u32 = 1096;
    /// Whole paths, which is how it was until 1998.
    pub const OLD_NAMES: u32 = 1027;
    pub const FOLDER_OF: u32 = 1116;
    pub const NAMES: u32 = 1117;
    pub const FOLDERS: u32 = 1118;
    pub const FORMAT: u32 = 1124;
    /// For files of 4 GB and more.
    pub const LONG_SIZES: u32 = 5008;
    pub const SHA256: u32 = 5092;
}

const IS_GHOST: u32 = 1 << 6;

const TYPE: u16 = 0o170_000;
const FOLDER: u16 = 0o040_000;
const FILE: u16 = 0o100_000;
const LINK: u16 = 0o120_000;

pub(crate) fn is_start(start: &[u8]) -> bool {
    start.starts_with(&START)
}

/// What the header says about one file, by its position there.
struct Item {
    path: String,
    size: u64,
    kind: Option<Kind>,
    target: Vec<u8>,
    owner: Owner,
    /// The first file that shares its contents, which may be itself.
    group: usize,
    /// Whether it only gets its contents from another one.
    is_shared: bool,
}

pub(crate) struct Reader {
    items: Vec<Item>,
    by_path: HashMap<String, usize>,
    /// Which one of a group comes with the contents, if the contents have no sizes of their own.
    last_of: HashMap<usize, usize>,
    /// Where the contents start.
    at: u64,
    packing: Option<Packing>,
    checksum: Option<String>,
    notes: Vec<String>,
}

fn broken() -> Error {
    Error::damaged(LIST)
}

fn be32(data: &[u8]) -> u32 {
    u32::from_be_bytes(data[..4].try_into().expect("four bytes"))
}

/// A block of numbered values.
struct Header {
    index: Vec<u8>,
    store: Vec<u8>,
    end: u64,
}

impl Header {
    fn read(source: &Source, path: &Path, at: u64) -> Result<Self> {
        let list = |e| reading(path, LIST, e);
        let mut head = [0; 16];
        source.read_exact_at(&mut head, at).map_err(list)?;
        let (index, store) = (
            u64::from(be32(&head[8..])) * 16,
            u64::from(be32(&head[12..])),
        );
        let end = at + 16 + index + store;
        if head[..4] != HEADER || index + store > MOST_HEADER_BYTES || end > source.length() {
            return Err(broken());
        }
        let mut index = vec![0; index as usize];
        let mut store = vec![0; store as usize];
        source.read_exact_at(&mut index, at + 16).map_err(list)?;
        let after = at + 16 + index.len() as u64;
        source.read_exact_at(&mut store, after).map_err(list)?;
        Ok(Self { index, store, end })
    }

    /// The type of a value, how many there are, and the data from its start.
    fn find(&self, tag: u32) -> Option<(u32, usize, &[u8])> {
        let (entries, _) = self.index.as_chunks::<16>();
        let entry = entries.iter().find(|entry| be32(&entry[..]) == tag)?;
        let data = self.store.get(be32(&entry[8..]) as usize..)?;
        Some((be32(&entry[4..]), be32(&entry[12..]) as usize, data))
    }

    /// Numbers of any width. Empty if there are none, or if they don't fit.
    fn numbers(&self, tag: u32) -> Vec<u64> {
        let Some((kind, count, data)) = self.find(tag) else {
            return Vec::new();
        };
        let width = match kind {
            3 => 2,
            4 => 4,
            5 => 8,
            _ => return Vec::new(),
        };
        let data = count
            .checked_mul(width)
            .and_then(|length| data.get(..length));
        let number = |bytes: &[u8]| bytes.iter().fold(0, |all, &b| all << 8 | u64::from(b));
        let all = data.unwrap_or_default().chunks_exact(width);
        all.map(number).collect()
    }

    fn texts(&self, tag: u32) -> Vec<&[u8]> {
        match self.find(tag) {
            Some((6 | 8 | 9, count, data)) if count <= data.len() => {
                data.split(|&b| b == 0).take(count).collect()
            }
            _ => Vec::new(),
        }
    }

    fn text(&self, tag: u32) -> Option<String> {
        let text = String::from_utf8_lossy(self.texts(tag).first()?);
        Some(text.into_owned())
    }
}

/// The paths of all files, as the header has them.
fn paths(header: &Header) -> Result<Vec<String>> {
    let names = header.texts(tag::NAMES);
    if names.is_empty() {
        let old = header.texts(tag::OLD_NAMES);
        return Ok(old.into_iter().map(name::decode).collect());
    }
    let folders = header.texts(tag::FOLDERS);
    let folder_of = header.numbers(tag::FOLDER_OF);
    if folder_of.len() != names.len() {
        return Err(broken());
    }
    // A small file could name one long folder a million times.
    let mut total = 0;
    let all = names.into_iter().zip(folder_of).map(|(name, folder)| {
        let folder = *folders.get(folder as usize).ok_or_else(broken)?;
        total += folder.len() + name.len();
        if total as u64 > MOST_HEADER_BYTES {
            return Err(Error::Unsupported("it has too many items".into()));
        }
        Ok(name::decode(&[folder, name].concat()))
    });
    all.collect()
}

pub(crate) fn open(source: &Source, path: &Path) -> Result<(Reader, Vec<Entry>)> {
    let signature = Header::read(source, path, LEAD)?;
    let header = Header::read(source, path, signature.end.next_multiple_of(8))?;
    if let Some(format) = header.text(tag::FORMAT).filter(|format| format != "cpio") {
        return Err(Error::Unsupported(format!(
            "its contents are in the format “{format}”"
        )));
    }

    let paths = paths(&header)?;
    let mut sizes = header.numbers(tag::LONG_SIZES);
    if sizes.is_empty() {
        sizes = header.numbers(tag::SIZES);
    }
    let modes = header.numbers(tag::MODES);
    if sizes.len() != paths.len() || modes.len() != paths.len() {
        return Err(broken());
    }
    let times = header.numbers(tag::TIMES);
    let flags = header.numbers(tag::FLAGS);
    let inodes = header.numbers(tag::INODES);
    let devices = header.numbers(tag::DEVICES);
    let links = header.texts(tag::LINKS);
    let (users, groups) = (header.texts(tag::USERS), header.texts(tag::GROUPS));
    let text = |all: &[&[u8]], i: usize| {
        let bytes = all.get(i).copied().unwrap_or_default();
        String::from_utf8_lossy(bytes).into_owned()
    };

    let mut reader = Reader {
        items: Vec::with_capacity(paths.len()),
        by_path: HashMap::new(),
        last_of: HashMap::new(),
        at: header.end,
        packing: None,
        checksum: header.text(tag::SHA256).filter(|sum| sum.len() == 64),
        notes: Vec::new(),
    };
    let mut entries = Vec::with_capacity(paths.len());
    let mut first_with = HashMap::new();
    for (i, raw) in paths.iter().enumerate() {
        let path = name::clean(raw)?;
        let mode = modes[i] as u16;
        let is_ghost = flags
            .get(i)
            .is_some_and(|&flags| flags as u32 & IS_GHOST != 0);
        let kind = match mode & TYPE {
            // It belongs to the package, but isn't inside.
            _ if is_ghost || path.is_empty() => None,
            FOLDER => Some(Kind::Folder),
            FILE => Some(Kind::File),
            LINK => Some(Kind::Link),
            _ => {
                let note = format!("“{path}” was left out: it is not a file or folder.");
                reader.notes.push(note);
                None
            }
        };
        let is_file = kind == Some(Kind::File);
        // Two names for one file have the same number here.
        let group = match inodes.get(i) {
            Some(&inode) if is_file => {
                let same = (devices.get(i).copied(), inode, sizes[i]);
                *first_with.entry(same).or_insert(i)
            }
            _ => i,
        };
        if group != i {
            reader.items[group].is_shared = true;
        }
        if is_file {
            reader.last_of.insert(group, i);
        }
        if let Some(kind) = kind {
            entries.push(Entry {
                path: path.clone(),
                kind,
                size: if is_file { sizes[i] } else { 0 },
                modified: times.get(i).map(|&time| time as i64),
                mode: Some(u32::from(mode) & 0o7777),
                locked: false,
                place: Place::Index(i),
            });
        }
        reader.by_path.insert(path.clone(), i);
        reader.items.push(Item {
            path,
            size: sizes[i],
            kind,
            target: links.get(i).copied().unwrap_or_default().to_vec(),
            owner: Owner {
                numbers: (0, 0),
                user: text(&users, i),
                group: text(&groups, i),
            },
            group,
            is_shared: group != i,
        });
    }

    let mut start = [0; 16];
    let list = |e| reading(path, LIST, e);
    let n = source.read_at(&mut start, reader.at).map_err(list)?;
    reader.packing = match &start[..n] {
        [LZMA, ..] => Some(Packing::Xz),
        start if start.starts_with(b"0707") || start.is_empty() => None,
        start => Some(Packing::detect(start).ok_or_else(|| Error::damaged(CONTENTS))?),
    };
    Ok((reader, entries))
}

const CONTENTS: &str = "its contents can’t be read";

/// Compares everything that was read with a checksum once the end is reached.
struct Checked<'a> {
    inner: Cursor<'a>,
    so_far: Option<(Sha256, &'a str)>,
}

impl Read for Checked<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        if n > 0 {
            if let Some((sum, _)) = &mut self.so_far {
                sum.update(&buffer[..n]);
            }
        } else if !buffer.is_empty()
            && let Some((sum, expected)) = self.so_far.take()
        {
            let found: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if !found.eq_ignore_ascii_case(expected) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(n)
    }
}

/// Keeps count of the position, because everything starts at a multiple of four.
struct Stream<'a> {
    inner: &'a mut dyn Read,
    at: u64,
}

impl Read for Stream<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Stream<'_> {
    fn take_exact<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut data = [0; N];
        self.read_exact(&mut data)?;
        Ok(data)
    }

    fn align(&mut self) -> io::Result<()> {
        let skip = self.at.next_multiple_of(4) - self.at;
        self.read_exact(&mut [0; 4][..skip as usize])
    }

    fn number(&mut self) -> io::Result<u32> {
        let digits = self.take_exact::<8>()?;
        let text = std::str::from_utf8(&digits).ok();
        let number = text.and_then(|text| u32::from_str_radix(text, 16).ok());
        number.ok_or(io::ErrorKind::InvalidData.into())
    }

    /// The next file: its position in the header, and its size. `None` at the end.
    fn next(&mut self, reader: &Reader) -> io::Result<Option<(usize, u64)>> {
        self.align()?;
        match &self.take_exact::<6>()? {
            b"070701" | b"070702" => {
                let mut fields = [0; 13];
                for field in &mut fields {
                    *field = self.number()?;
                }
                let (size, length) = (fields[6], fields[11]);
                if length > LONGEST_NAME {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut raw = vec![0; length as usize];
                self.read_exact(&mut raw)?;
                self.align()?;
                let raw = raw.split(|&b| b == 0).next().unwrap_or_default();
                if raw == TRAILER {
                    return Ok(None);
                }
                let path = name::clean(&name::decode(raw)).ok();
                let index = path.and_then(|path| reader.by_path.get(&path).copied());
                let index = index.ok_or(io::ErrorKind::InvalidData)?;
                Ok(Some((index, size.into())))
            }
            // With files of 4 GB and more, only the header has names and sizes.
            b"07070X" => {
                let index = self.number()? as usize;
                self.align()?;
                if index == u32::MAX as usize {
                    return Ok(None);
                }
                let item = reader.items.get(index).ok_or(io::ErrorKind::InvalidData)?;
                let has_contents = match item.kind {
                    Some(Kind::File) => reader.last_of.get(&item.group) == Some(&index),
                    Some(Kind::Link) => true,
                    _ => false,
                };
                Ok(Some((index, if has_contents { item.size } else { 0 })))
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

impl Reader {
    /// Calls `visit` with the contents of each file, and returns which ones there were.
    fn walk(
        &self,
        source: &Source,
        path: &Path,
        progress: &Progress,
        visit: &mut dyn FnMut(usize, &mut dyn Read) -> Result<()>,
    ) -> Result<Vec<bool>> {
        progress.begin(source.length() - self.at);
        let sum = self.checksum.as_deref();
        let packed = Checked {
            inner: source.from(self.at),
            so_far: sum.map(|sum| (Sha256::new(), sum)),
        };
        match self.packing {
            Some(packing) => decompressed(packed, packing, progress, |contents| {
                self.files(path, contents, visit)
            }),
            None => {
                let mut contents = Watched {
                    inner: io::BufReader::with_capacity(256 << 10, packed),
                    progress,
                };
                self.files(path, &mut contents, visit)
            }
        }
    }

    fn files(
        &self,
        path: &Path,
        contents: &mut dyn Read,
        visit: &mut dyn FnMut(usize, &mut dyn Read) -> Result<()>,
    ) -> Result<Vec<bool>> {
        let unreadable = |e| reading(path, CONTENTS, e);
        let mut stream = Stream {
            inner: contents,
            at: 0,
        };
        // By group, because all of one group have the same contents.
        let mut done = vec![false; self.items.len()];
        while let Some((index, size)) = stream.next(self).map_err(unreadable)? {
            let item = &self.items[index];
            let mut data = (&mut stream).take(size);
            if item.kind == Some(Kind::File) {
                let waits = size == 0 && item.size > 0 && item.is_shared;
                if !waits {
                    if size != item.size || done[item.group] && size > 0 {
                        return Err(broken());
                    }
                    visit(index, &mut data)?;
                    done[item.group] = true;
                }
            }
            io::copy(&mut data, &mut io::sink()).map_err(unreadable)?;
            if data.limit() > 0 {
                return Err(cut_off(item));
            }
        }
        // The checksum is only compared at the very end.
        io::copy(&mut stream, &mut io::sink()).map_err(unreadable)?;
        Ok(done)
    }

    fn first_missing(&self, done: &[bool]) -> Option<&Item> {
        let is_missing = |item: &&Item| item.kind == Some(Kind::File) && !done[item.group];
        self.items.iter().find(is_missing)
    }
}

fn cut_off(item: &Item) -> Error {
    Error::damaged(format!("“{}” is cut off", item.path))
}

/// Reads one file to its end.
fn read_file(
    path: &Path,
    item: &Item,
    data: &mut dyn Read,
    write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let size = copy(data, write).map_err(|e| e.into_error(|e| reading(path, CONTENTS, e)))?;
    if size == item.size {
        Ok(())
    } else {
        Err(cut_off(item))
    }
}

pub(crate) fn extract(
    archive: &Archive,
    reader: &Reader,
    selection: Option<&Selection>,
    out: &mut Output,
    progress: &Progress,
) -> Result<()> {
    // Where the files of each group go.
    let mut wanted: HashMap<usize, Vec<(&str, &Entry)>> = HashMap::new();
    let mut total = 0u64;
    for entry in &archive.entries {
        let Some(at) = place(selection, &entry.path) else {
            continue;
        };
        let item = &reader.items[entry.place.index()];
        out.owner(at, item.owner.clone());
        match entry.kind {
            Kind::Folder => out.folder(at, entry.mode, entry.modified)?,
            Kind::Link => out.link(at, &item.target)?,
            Kind::File => {
                out.parent_of(at)?;
                let same = wanted.entry(item.group).or_default();
                if same.is_empty() {
                    total = total.saturating_add(entry.size);
                }
                same.push((at, entry));
            }
        }
    }
    if selection.is_none() {
        for note in &reader.notes {
            out.note(note.clone());
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    disk::require_space(out.destination(), total)?;
    let done = reader.walk(
        &archive.source,
        &archive.path,
        progress,
        &mut |index, data| {
            let item = &reader.items[index];
            let Some(places) = wanted.get(&item.group) else {
                return Ok(());
            };
            let (at, entry) = places[0];
            let mut new = out.file(at, entry.mode)?;
            read_file(&archive.path, item, data, |data| {
                new.file.write_all(data).at(&new.path)
            })?;
            out.seal(new, entry.modified)?;
            places[1..]
                .iter()
                .try_for_each(|(copy, _)| out.hard_link(copy, at))
        },
    )?;
    let missing = wanted.keys().find(|group| !done[**group]);
    missing.map_or(Ok(()), |&group| Err(cut_off(&reader.items[group])))
}

pub(crate) fn test(archive: &Archive, reader: &Reader, progress: &Progress) -> Result<()> {
    let done = reader.walk(
        &archive.source,
        &archive.path,
        progress,
        &mut |index, data| read_file(&archive.path, &reader.items[index], data, |_| Ok(())),
    )?;
    reader
        .first_missing(&done)
        .map_or(Ok(()), |item| Err(cut_off(item)))
}

/// The damaged item, if there is one, and how many before it are good.
pub(crate) fn damaged(
    archive: &Archive,
    reader: &Reader,
    progress: &Progress,
) -> Result<(Vec<String>, usize)> {
    let mut good = vec![false; reader.items.len()];
    let mut current = None;
    let result = reader.walk(
        &archive.source,
        &archive.path,
        progress,
        &mut |index, data| {
            let item = &reader.items[index];
            current = Some(item.path.clone());
            read_file(&archive.path, item, data, |_| Ok(()))?;
            current = None;
            good[item.group] = true;
            Ok(())
        },
    );
    match result {
        Ok(done) if reader.first_missing(&done).is_none() => Ok((Vec::new(), usize::MAX)),
        Ok(_) | Err(Error::Damaged(_)) => {
            // What a link leads to is in the header.
            let is_good = |entry: &&Entry| match entry.kind {
                Kind::Folder => false,
                Kind::Link => true,
                Kind::File => good[reader.items[entry.place.index()].group],
            };
            let count = |is_wanted: &dyn Fn(&&Entry) -> bool| {
                archive.entries.iter().filter(is_wanted).count()
            };
            let mut good = count(&is_good);
            // If only the checksum of everything is wrong, any of them can be the damaged one.
            if current.is_none() && good == count(&|entry| entry.kind != Kind::Folder) {
                good = 0;
            }
            Ok((current.into_iter().collect(), good))
        }
        Err(error) => Err(error),
    }
}
