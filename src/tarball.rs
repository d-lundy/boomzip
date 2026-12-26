//! Reads TAR files and compressed single files from start to end. The `tar` library parses the headers.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread;

use tar::EntryType;

use crate::archive::{Archive, Entry, Format, Kind, Place, Selection, place, reading};
use crate::attributes::{self, Attributes, TAR_PREFIX, from_apple_double};
use crate::edit_tar::{self, Links};
use crate::error::At;
use crate::extract::{Output, Owner};
use crate::packing::Packing;
use crate::source::{Source, Watched};
use crate::{Error, Progress, Result, name};

const BUFFER: usize = 256 << 10;
pub(crate) const BLOCK: usize = 512;
/// Headers are read into memory whole. Real ones are far smaller than this.
pub(crate) const MOST_HEADER_BYTES: u64 = 4 << 20;

/// Limits how much can be read while the limit is set.
pub(crate) struct Limited<R> {
    pub inner: R,
    pub left: Rc<Cell<u64>>,
    /// Gets a copy of what is read while there is a limit, which are the headers.
    pub head: Option<Rc<RefCell<Vec<u8>>>>,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        if let Some(head) = &self.head
            && self.left.get() <= MOST_HEADER_BYTES
        {
            head.borrow_mut().extend_from_slice(&buffer[..n]);
        }
        let left = self.left.get().checked_sub(n as u64);
        self.left.set(left.ok_or(io::ErrorKind::InvalidData)?);
        Ok(n)
    }
}

/// Receives data that another thread decompresses ahead of time.
pub(crate) struct Ahead {
    blocks: Receiver<io::Result<Vec<u8>>>,
    block: Vec<u8>,
    used: usize,
}

impl Read for Ahead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.used == self.block.len() {
            match self.blocks.recv() {
                Ok(block) => self.block = block?,
                Err(_) => return Ok(0),
            }
            self.used = 0;
        }
        let n = buffer.len().min(self.block.len() - self.used);
        buffer[..n].copy_from_slice(&self.block[self.used..self.used + n]);
        self.used += n;
        Ok(n)
    }
}

/// Runs `use_it` with a reader for the decompressed contents of `packed`.
pub(crate) fn decompressed<T>(
    packed: impl Read + Send,
    packing: Packing,
    progress: &Progress,
    use_it: impl FnOnce(&mut Ahead) -> Result<T>,
) -> Result<T> {
    thread::scope(|scope| {
        let (sender, blocks) = sync_channel(8);
        scope.spawn(move || {
            let packed = io::BufReader::with_capacity(
                BUFFER,
                Watched {
                    inner: packed,
                    progress,
                },
            );
            let mut reader = match packing.reader(packed, progress.most_memory()) {
                Ok(reader) => reader,
                Err(error) => {
                    let _ = sender.send(Err(error));
                    return;
                }
            };
            loop {
                let mut block = Vec::with_capacity(BUFFER);
                let result = (&mut reader).take(BUFFER as u64).read_to_end(&mut block);
                let more = !block.is_empty() && result.is_ok();
                if !block.is_empty() && sender.send(Ok(block)).is_err() {
                    return;
                }
                if let Err(error) = result {
                    let _ = sender.send(Err(error));
                }
                if !more {
                    return;
                }
            }
        });
        use_it(&mut Ahead {
            blocks,
            block: Vec::new(),
            used: 0,
        })
    })
}

/// Whether this is the first block of a TAR file. Its checksum makes a mistake very unlikely.
fn is_tar_header(block: &[u8; BLOCK]) -> bool {
    let sum = |i: usize, b: u8| u32::from(if (148..156).contains(&i) { b' ' } else { b });
    let expected: u32 = block.iter().enumerate().map(|(i, &b)| sum(i, b)).sum();
    let header = tar::Header::from_byte_slice(block);
    // Some programs give no name to the records in front of an item.
    let has_name = block[0] != 0 || header.entry_type() == EntryType::XHeader;
    has_name && header.cksum().is_ok_and(|stored| stored == expected)
}

/// `None` if it is neither a TAR file nor compressed with something we know.
///
/// `start` holds the first bytes, up to one block.
pub(crate) fn detect(
    source: &Source,
    start: &[u8],
    file_name: &str,
    most_memory: u64,
) -> Option<Format> {
    // An archive without any items is just empty blocks. Only the name tells what it is.
    let is_tar = |block: &[u8; BLOCK], endings: &[&str]| {
        is_tar_header(block)
            || block.iter().all(|&b| b == 0) && endings.iter().any(|e| file_name.ends_with(e))
    };
    if start.try_into().is_ok_and(|block| is_tar(block, &[".tar"])) {
        return Some(Format::Tar(None));
    }
    let packing = Packing::detect(start)?;
    let mut block = [0; BLOCK];
    let inner = packing
        .reader(io::BufReader::new(source.from(0)), most_memory)
        .and_then(|mut inner| inner.read_exact(&mut block));
    Some(match inner {
        Ok(()) if is_tar(&block, packing.tar_endings()) => Format::Tar(Some(packing)),
        // Damage is reported when it is read in full.
        _ => Format::Packed(packing),
    })
}

/// The records in front of an item, from everything read since the item before.
fn records_of(read: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    // The item before may have been filled up with zeros.
    let mut head = &read[read.len() % BLOCK..];
    let mut all = Vec::new();
    while let Some(block) = head.get(..BLOCK) {
        let header = tar::Header::from_byte_slice(block);
        let kind = header.entry_type();
        let has_data = kind == EntryType::XHeader
            || kind == EntryType::GNULongName
            || kind == EntryType::GNULongLink;
        if !has_data {
            break;
        }
        let size = usize::try_from(header.entry_size().ok()?).ok()?;
        let data = head.get(BLOCK..BLOCK.checked_add(size)?)?;
        if kind == EntryType::XHeader {
            all.extend(edit_tar::records(data)?);
        }
        head = head.get(BLOCK + size.checked_next_multiple_of(BLOCK)?..)?;
    }
    Some(all)
}

/// Attributes and the owner, for an item that is extracted.
fn more_about(header: &tar::Header, read: &[u8]) -> (Attributes, Owner) {
    let text = |bytes: Option<&[u8]>| {
        let bytes = bytes.unwrap_or_default();
        String::from_utf8_lossy(bytes).into_owned()
    };
    let number = |n: io::Result<u64>| n.ok().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    let mut owner = Owner {
        numbers: (number(header.uid()), number(header.gid())),
        user: text(header.username_bytes()),
        group: text(header.groupname_bytes()),
    };
    let mut attributes = Attributes::new();
    for (key, value) in records_of(read).unwrap_or_default() {
        match key {
            b"uname" => owner.user = text(Some(value)),
            b"gname" => owner.group = text(Some(value)),
            _ => {
                let name = key.strip_prefix(TAR_PREFIX.as_bytes());
                if let Some(name) = name.and_then(|name| std::str::from_utf8(name).ok()) {
                    attributes.push((name.to_owned(), value.to_vec()));
                }
            }
        }
    }
    (attributes, owner)
}

/// A TAR file, or one of those that are inside a DEB file.
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub at: u64,
    pub length: u64,
    pub packing: Option<Packing>,
    /// The folder its items are shown in, with a slash at the end.
    pub folder: &'static str,
}

/// A TAR file of its own.
pub(crate) fn whole(source: &Source, packing: Option<Packing>) -> [Part; 1] {
    [Part {
        at: 0,
        length: source.length(),
        packing,
        folder: "",
    }]
}

/// One item while walking through a TAR file.
struct Item {
    entry: Entry,
    /// For a hard link, the path of the file it repeats.
    original: Option<String>,
    link: Option<Vec<u8>>,
    /// These two are only known while extracting.
    attributes: Attributes,
    owner: Owner,
}

type Visit<'a> = dyn FnMut(&Item, &mut dyn Read) -> Result<()> + 'a;

struct Walk<'a> {
    path: &'a Path,
    folder: &'static str,
    notes: Vec<String>,
    /// Everything read since the last item, if attributes and owners are wanted.
    head: Option<Rc<RefCell<Vec<u8>>>>,
    /// Attributes from macOS's hidden files, with the path of the file they are for.
    hidden: Vec<(String, Attributes)>,
}

impl<'a> Walk<'a> {
    fn new(path: &'a Path) -> Self {
        Self {
            path,
            folder: "",
            notes: Vec::new(),
            head: None,
            hidden: Vec::new(),
        }
    }
}

impl Walk<'_> {
    fn damaged(&self, error: io::Error) -> Error {
        reading(self.path, "its contents can’t be read", error)
    }

    /// Calls `visit` for each item. `length` is given if the reader can skip over data.
    fn entries<R: Read>(
        &mut self,
        entries: tar::Entries<'_, R>,
        left: &Cell<u64>,
        length: Option<u64>,
        visit: &mut Visit,
    ) -> Result<()> {
        let mut entries = entries;
        loop {
            left.set(MOST_HEADER_BYTES);
            if let Some(head) = &self.head {
                head.borrow_mut().clear();
            }
            let Some(entry) = entries.next() else {
                return Ok(());
            };
            let mut entry = entry.map_err(|e| self.damaged(e))?;
            left.set(u64::MAX);

            let raw_name = name::decode(&entry.path_bytes());
            let header = entry.header();
            let kind = header.entry_type();
            let modified = header.mtime().ok().and_then(|t| i64::try_from(t).ok());
            let mode = header.mode().ok();
            let size = entry.size();
            let path = name::clean(&format!("{}{raw_name}", self.folder))?;
            let target = entry.link_name_bytes().map(|l| l.into_owned());

            let (kind, original, link) = match kind {
                EntryType::Regular | EntryType::Continuous | EntryType::GNUSparse => {
                    // Before 1988, folders were files whose name ends with a slash.
                    let folder = raw_name.ends_with('/') && size == 0;
                    (if folder { Kind::Folder } else { Kind::File }, None, None)
                }
                EntryType::Directory => (Kind::Folder, None, None),
                EntryType::Symlink => (Kind::Link, None, Some(target.unwrap_or_default())),
                EntryType::Link => {
                    let original = name::decode(&target.unwrap_or_default());
                    let original = name::clean(&format!("{}{original}", self.folder))?;
                    (Kind::File, Some(original), None)
                }
                EntryType::XGlobalHeader => continue,
                _ => {
                    self.notes.push(format!(
                        "“{path}” was left out: it is not a file or folder."
                    ));
                    continue;
                }
            };
            if let Some(length) = length
                && kind == Kind::File
                && original.is_none()
                && !entry.header().entry_type().is_gnu_sparse()
                && entry.raw_file_position().saturating_add(size) > length
            {
                return Err(Error::damaged(format!("“{path}” is cut off")));
            }
            // macOS `tar` adds a hidden companion with attributes for almost every file.
            let mut start = Vec::new();
            if kind == Kind::File && original.is_none() && name::may_be_apple_double(&path) {
                (&mut entry)
                    .take(4)
                    .read_to_end(&mut start)
                    .map_err(|e| self.damaged(e))?;
            }
            let hidden = start == name::APPLE_DOUBLE;
            if hidden && self.head.is_some() && size <= attributes::MOST as u64 {
                let mut data = start.clone();
                entry.read_to_end(&mut data).map_err(|e| self.damaged(e))?;
                let owner = attributes::owner(&path);
                self.hidden.extend(owner.zip(from_apple_double(&data)));
            }
            let (attributes, owner) = match &self.head {
                Some(head) => more_about(entry.header(), &head.borrow()),
                None => Default::default(),
            };
            let item = Item {
                entry: Entry {
                    path,
                    kind,
                    size: if kind == Kind::File { size } else { 0 },
                    modified,
                    mode,
                    locked: false,
                    place: Place::Path,
                },
                original,
                link,
                attributes,
                owner,
            };
            if !hidden {
                visit(&item, &mut start.as_slice().chain(&mut entry))?;
            }
            if length.is_none() {
                io::copy(&mut entry, &mut io::sink()).map_err(|e| self.damaged(e))?;
            }
        }
    }

    fn run(
        &mut self,
        source: &Source,
        parts: &[Part],
        skip: bool,
        progress: &Progress,
        visit: &mut Visit,
    ) -> Result<()> {
        progress.begin(parts.iter().map(|part| part.length).sum());
        for part in parts {
            self.folder = part.folder;
            self.part(source, part, skip, progress, visit)?;
        }
        Ok(())
    }

    fn part(
        &mut self,
        source: &Source,
        part: &Part,
        skip: bool,
        progress: &Progress,
        visit: &mut Visit,
    ) -> Result<()> {
        let left = Rc::new(Cell::new(u64::MAX));
        let file = source.from(part.at);
        if let Some(packing) = part.packing {
            return decompressed(file.take(part.length), packing, progress, |reader| {
                let limited = Limited {
                    inner: reader,
                    left: left.clone(),
                    head: self.head.clone(),
                };
                let mut archive = tar::Archive::new(limited);
                let entries = archive.entries().map_err(|e| self.damaged(e))?;
                self.entries(entries, &left, None, visit)?;
                // The checksum comes at the very end, after the last item.
                left.set(u64::MAX);
                io::copy(&mut archive.into_inner(), &mut io::sink())
                    .map_err(|e| self.damaged(e))?;
                Ok(())
            });
        }
        if skip && part.at == 0 {
            let mut archive = tar::Archive::new(file);
            let entries = archive.entries_with_seek().map_err(|e| self.damaged(e))?;
            return self.entries(entries, &left, Some(part.length), visit);
        }
        let watched = io::BufReader::with_capacity(
            BUFFER,
            Watched {
                inner: file.take(part.length),
                progress,
            },
        );
        let mut archive = tar::Archive::new(Limited {
            inner: watched,
            left: left.clone(),
            head: self.head.clone(),
        });
        let entries = archive.entries().map_err(|e| self.damaged(e))?;
        self.entries(entries, &left, None, visit)
    }
}

/// A compressed file that is not a TAR holds one file. It is named after the archive.
fn only_entry(path: &Path, source: &Source, size: u64) -> Entry {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    let stem = match file_name.rfind('.') {
        Some(dot) if dot > 0 => &file_name[..dot],
        _ => &file_name,
    };
    let modified = source
        .first()
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok());
    let modified = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Entry {
        path: stem.to_owned(),
        kind: Kind::File,
        size,
        modified: modified.map(|t| t.as_secs() as i64),
        mode: None,
        locked: false,
        place: Place::Path,
    }
}

/// Lists a compressed single file. Its size is only known after reading all of it.
pub(crate) fn list_packed(
    source: &Source,
    path: &Path,
    packing: Packing,
    progress: &Progress,
) -> Result<Vec<Entry>> {
    progress.begin(source.length());
    let size = decompressed(source.from(0), packing, progress, |reader| {
        copy(reader, |_| Ok(())).map_err(|e| unreadable(path, e))
    })?;
    Ok(vec![only_entry(path, source, size)])
}

/// Also returns which items are hard links.
pub(crate) fn list(
    source: &Source,
    path: &Path,
    parts: &[Part],
    progress: &Progress,
) -> Result<(Vec<Entry>, Links)> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut links = Links::new();
    let mut walk = Walk::new(path);
    walk.run(source, parts, true, progress, &mut |item, _| {
        if !item.entry.path.is_empty() {
            entries.push(item.entry.clone());
            let original = item.original.clone();
            links.extend(original.map(|original| (item.entry.path.clone(), original)));
        }
        Ok(())
    })?;
    // A later item with the same path replaces an earlier one.
    let mut seen = HashSet::new();
    let mut index = entries.len();
    let keep: Vec<bool> = entries
        .iter()
        .rev()
        .map(|e| seen.insert(e.path.as_str()))
        .collect();
    entries.retain(|_| {
        index -= 1;
        keep[index]
    });
    Ok((entries, links))
}

pub(crate) enum CopyError {
    Read(io::Error),
    Write(Error),
}

impl CopyError {
    pub(crate) fn into_error(self, read: impl FnOnce(io::Error) -> Error) -> Error {
        match self {
            Self::Read(error) => read(error),
            Self::Write(error) => error,
        }
    }
}

fn unreadable(path: &Path, error: CopyError) -> Error {
    error.into_error(|e| reading(path, "its contents can’t be read", e))
}

pub(crate) fn copy(
    reader: &mut dyn Read,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> std::result::Result<u64, CopyError> {
    let mut buffer = vec![0; BUFFER];
    let mut size = 0;
    loop {
        let mut filled = 0;
        while filled < buffer.len() {
            match reader
                .read(&mut buffer[filled..])
                .map_err(CopyError::Read)?
            {
                0 => break,
                n => filled += n,
            }
        }
        if filled == 0 {
            return Ok(size);
        }
        write(&buffer[..filled]).map_err(CopyError::Write)?;
        size += filled as u64;
    }
}

pub(crate) fn extract_packed(
    archive: &Archive,
    packing: Packing,
    selection: Option<&Selection>,
    output: &mut Output,
    progress: &Progress,
) -> Result<()> {
    let entry = &archive.entries[0];
    if place(selection, &entry.path).is_none() {
        return Ok(());
    }
    progress.begin(archive.source.length());
    decompressed(archive.source.from(0), packing, progress, |reader| {
        let mut new = output.file(&entry.path, None)?;
        copy(reader, |data| new.file.write_all(data).at(&new.path))
            .map_err(|e| unreadable(&archive.path, e))?;
        output.seal(new, entry.modified)
    })
}

pub(crate) fn extract(
    archive: &Archive,
    parts: &[Part],
    selection: Option<&Selection>,
    output: &mut Output,
    progress: &Progress,
) -> Result<()> {
    let path = &archive.path;
    let mut written = HashSet::new();
    let mut walk = Walk::new(path);
    walk.head = cfg!(unix).then(Rc::default);
    walk.run(
        &archive.source,
        parts,
        false,
        progress,
        &mut |item, reader| {
            let entry = &item.entry;
            let Some(place_at) = place(selection, &entry.path) else {
                return Ok(());
            };
            if entry.kind != Kind::Folder && !written.insert(place_at.to_owned()) {
                output.forget(place_at)?;
            }
            if item.link.is_none() && item.original.is_none() {
                output.attributes(place_at, item.attributes.clone());
            }
            output.owner(place_at, item.owner.clone());
            match (&item.link, &item.original, entry.kind) {
                (Some(target), ..) => output.link(place_at, target),
                (_, Some(original), _) => match place(selection, original) {
                    Some(original) => output.hard_link(place_at, original),
                    None => {
                        output.leave_out_copy(place_at, original);
                        Ok(())
                    }
                },
                (.., Kind::Folder) => output.folder(place_at, entry.mode, entry.modified),
                _ => {
                    output.parent_of(place_at)?;
                    let mut new = output.file(place_at, entry.mode)?;
                    let size = copy(reader, |data| new.file.write_all(data).at(&new.path))
                        .map_err(|e| unreadable(path, e))?;
                    if size != entry.size {
                        return Err(Error::damaged(format!("“{}” is cut off", entry.path)));
                    }
                    output.seal(new, entry.modified)
                }
            }
        },
    )?;
    for (owner, all) in walk
        .hidden
        .into_iter()
        .filter(|_| cfg!(target_os = "macos"))
    {
        if let Some(at) = place(selection, &owner) {
            output.attributes(at, all);
        }
    }
    for note in walk.notes {
        output.note(note);
    }
    Ok(())
}

pub(crate) fn test(archive: &Archive, parts: &[Part], progress: &Progress) -> Result<()> {
    let path = &archive.path;
    let mut walk = Walk::new(path);
    walk.run(
        &archive.source,
        parts,
        false,
        progress,
        &mut |item, reader| {
            let size = copy(reader, |_| Ok(())).map_err(|e| unreadable(path, e))?;
            if item.entry.kind == Kind::File && item.original.is_none() && size != item.entry.size {
                return Err(Error::damaged(format!("“{}” is cut off", item.entry.path)));
            }
            Ok(())
        },
    )
}

/// The damaged item, if there is one, and how many before it are good.
pub(crate) fn damaged(
    archive: &Archive,
    parts: &[Part],
    progress: &Progress,
) -> Result<(Vec<String>, usize)> {
    let mut walk = Walk::new(&archive.path);
    let mut good = 0;
    let mut current = None;
    let result = walk.run(
        &archive.source,
        parts,
        false,
        progress,
        &mut |item, reader| {
            let entry = &item.entry;
            current = Some(entry.path.clone());
            let size = copy(reader, |_| Ok(())).map_err(|e| unreadable(&archive.path, e))?;
            if entry.kind == Kind::File && item.original.is_none() && size != entry.size {
                return Err(Error::damaged("cut off"));
            }
            current = None;
            good += usize::from(entry.kind != Kind::Folder);
            Ok(())
        },
    );
    match result {
        Ok(()) => Ok((Vec::new(), usize::MAX)),
        Err(Error::Damaged(_)) => Ok((current.into_iter().collect(), good)),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_limit_stops_reading() {
        let left = Rc::new(Cell::new(10));
        let mut reader = Limited {
            head: None,
            inner: io::repeat(1),
            left: left.clone(),
        };
        let mut buffer = [0; 6];
        assert!(reader.read(&mut buffer).is_ok());
        assert!(reader.read(&mut buffer).is_err());
    }
}
