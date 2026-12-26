//! Reads CAB files, the cabinets of Windows and its installers. Files lie one after the other in
//! "folders", which only say what is compressed together. Real folders are part of the names.

use std::io::{self, Write};
use std::path::Path;

use flate2::{Decompress, FlushDecompress, Status};

use crate::archive::{Archive, Entry, Kind, Place, Selection, place, reading};
use crate::error::At;
use crate::extract::{NewFile, Output};
use crate::iso::{le16, le32};
use crate::lzx::{FRAME, Lzx};
use crate::source::Source;
use crate::time::from_dos;
use crate::{Error, Progress, Result, disk, name};

const START: &[u8] = b"MSCF\0\0\0\0";
const LIST: &str = "its list of contents can’t be read";
/// Compressed data may be a bit larger than what went in.
const MOST_PACKED: usize = FRAME + 6144;
const LONGEST_NAME: usize = 1024;

const HAS_PREVIOUS: u16 = 1;
const HAS_NEXT: u16 = 2;
const HAS_RESERVE: u16 = 4;
/// From here on, the number of a folder says that the file goes on in another cabinet.
const FIRST_SPLIT: u16 = 0xfffd;
const IS_UTF8: u16 = 0x80;

#[derive(Clone, Copy)]
enum Packing {
    Stored,
    /// Deflate, the compression in ZIP files.
    MsZip,
    /// With the size of its window, as a power of two.
    Lzx(u32),
}

struct Folder {
    at: u64,
    blocks: u16,
    packing: Packing,
}

/// Where a file is among everything in its folder.
struct Span {
    folder: usize,
    start: u64,
    size: u64,
}

pub(crate) struct Reader {
    folders: Vec<Folder>,
    files: Vec<Span>,
    /// Bytes in front of each block that belong to whoever made the cabinet.
    reserve: usize,
}

pub(crate) fn is_start(start: &[u8]) -> bool {
    start.starts_with(START)
}

fn broken() -> Error {
    Error::damaged(LIST)
}

/// Reads the list from start to end.
struct List<'a> {
    source: &'a Source,
    path: &'a Path,
    at: u64,
}

impl List<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut data = [0; N];
        let read = self.source.read_exact_at(&mut data, self.at);
        read.map_err(|e| reading(self.path, LIST, e))?;
        self.at += N as u64;
        Ok(data)
    }

    /// Up to a zero byte.
    fn text(&mut self) -> Result<Vec<u8>> {
        let mut data = vec![0; LONGEST_NAME];
        let mut filled = 0;
        while filled < data.len() {
            let at = self.at + filled as u64;
            let read = self.source.read_at(&mut data[filled..], at);
            match read.map_err(|e| reading(self.path, LIST, e))? {
                0 => break,
                n => filled += n,
            }
        }
        let end = data[..filled].iter().position(|&b| b == 0);
        data.truncate(end.ok_or_else(broken)?);
        self.at += data.len() as u64 + 1;
        Ok(data)
    }
}

pub(crate) fn open(
    source: &Source,
    path: &Path,
    progress: &Progress,
) -> Result<(Reader, Vec<Entry>)> {
    let mut list = List {
        source,
        path,
        at: 0,
    };
    let head = list.take::<36>()?;
    let first_file = u64::from(le32(&head, 16));
    let (folders, files, flags) = (le16(&head, 26), le16(&head, 28), le16(&head, 30));
    let (mut skip, mut reserve) = (0, 0);
    if flags & HAS_RESERVE != 0 {
        let sizes = list.take::<4>()?;
        list.at += u64::from(le16(&sizes, 0));
        (skip, reserve) = (u64::from(sizes[2]), usize::from(sizes[3]));
    }
    // The names of the cabinets before and after this one, and of their disks.
    for flag in [HAS_PREVIOUS, HAS_NEXT] {
        if flags & flag != 0 {
            list.text()?;
            list.text()?;
        }
    }

    let mut reader = Reader {
        folders: Vec::new(),
        files: Vec::new(),
        reserve,
    };
    for _ in 0..folders {
        let folder = list.take::<8>()?;
        list.at += skip;
        let kind = le16(&folder, 6);
        reader.folders.push(Folder {
            at: le32(&folder, 0).into(),
            blocks: le16(&folder, 4),
            packing: match (kind & 15, kind >> 8 & 31) {
                (0, _) => Packing::Stored,
                (1, _) => Packing::MsZip,
                (3, bits @ 15..=21) => Packing::Lzx(bits.into()),
                (2, _) => return Err(Error::Unsupported("it uses Quantum compression".into())),
                _ => return Err(broken()),
            },
        });
    }

    let mut entries = Vec::new();
    list.at = first_file;
    for index in 0..usize::from(files) {
        progress.check()?;
        let file = list.take::<16>()?;
        let raw = list.text()?;
        let folder = le16(&file, 8);
        if folder >= FIRST_SPLIT {
            let reason = "it is one part of a set, with files that go on in another part";
            return Err(Error::Unsupported(reason.into()));
        }
        if usize::from(folder) >= reader.folders.len() {
            return Err(broken());
        }
        let raw = match le16(&file, 14) & IS_UTF8 {
            0 => name::decode(&raw),
            _ => String::from_utf8_lossy(&raw).into_owned(),
        };
        let clean = name::clean(&raw.replace('\\', "/"))?;
        if clean.is_empty() {
            return Err(broken());
        }
        let size = u64::from(le32(&file, 0));
        entries.push(Entry {
            path: clean,
            kind: Kind::File,
            size,
            modified: from_dos(le16(&file, 10), le16(&file, 12)),
            mode: None,
            locked: false,
            place: Place::Index(index),
        });
        reader.files.push(Span {
            folder: folder.into(),
            start: le32(&file, 4).into(),
            size,
        });
    }
    Ok((reader, entries))
}

/// The bytes of a number at the end are added in another order than all others.
fn checksum(data: &[u8], start: u32) -> u32 {
    let (whole, rest) = data.as_chunks::<4>();
    let sum = whole
        .iter()
        .fold(start, |sum, &four| sum ^ u32::from_le_bytes(four));
    sum ^ rest.iter().fold(0, |all, &byte| all << 8 | u32::from(byte))
}

enum Unpacker {
    Stored,
    MsZip(Decompress),
    Lzx(Box<Lzx>),
}

/// Unpacks a folder block by block.
struct Blocks<'a> {
    source: &'a Source,
    path: &'a Path,
    at: u64,
    left: u16,
    reserve: usize,
    unpacker: Unpacker,
    packed: Vec<u8>,
    block: Vec<u8>,
}

impl<'a> Blocks<'a> {
    fn new(archive: &'a Archive, reader: &Reader, folder: &Folder) -> Result<Self> {
        Ok(Self {
            source: &archive.source,
            path: &archive.path,
            at: folder.at,
            left: folder.blocks,
            reserve: reader.reserve,
            unpacker: match folder.packing {
                Packing::Stored => Unpacker::Stored,
                Packing::MsZip => Unpacker::MsZip(Decompress::new(false)),
                Packing::Lzx(bits) => Unpacker::Lzx(Box::new(Lzx::new(bits).ok_or_else(broken)?)),
            },
            packed: Vec::new(),
            // One more, so that a block that is too long shows.
            block: Vec::with_capacity(FRAME + 1),
        })
    }

    /// Goes on to the next block, which is empty after the last one.
    fn next(&mut self) -> Result<()> {
        if self.left == 0 {
            self.block.clear();
            return Ok(());
        }
        self.left -= 1;
        let damaged = || Error::damaged("a block can’t be read");
        let failed = |e: io::Error| reading(self.path, "a block can’t be read", e);
        let mut head = [0; 8 + u8::MAX as usize];
        let head = &mut head[..8 + self.reserve];
        self.source.read_exact_at(head, self.at).map_err(failed)?;
        let (sum, length) = (le32(head, 0), usize::from(le16(head, 4)));
        let size = usize::from(le16(head, 6));
        if length > MOST_PACKED || size > FRAME || size == 0 {
            return Err(damaged());
        }
        self.at += head.len() as u64;
        self.packed.resize(length, 0);
        let packed = &mut self.packed[..];
        self.source.read_exact_at(packed, self.at).map_err(failed)?;
        self.at += length as u64;
        // Without a checksum there is a zero. Some programs leave the reserve out of it.
        let of_data = checksum(packed, 0);
        if sum != 0 && checksum(&head[4..], of_data) != sum && checksum(&head[4..8], of_data) != sum
        {
            return Err(damaged());
        }
        match &mut self.unpacker {
            Unpacker::Stored => {
                self.block.clear();
                self.block.extend_from_slice(packed);
            }
            Unpacker::MsZip(inflate) => {
                let packed = packed.strip_prefix(b"CK").ok_or_else(damaged)?;
                // Every block is a stream of its own that knows the block before.
                inflate.reset(false);
                if !self.block.is_empty() {
                    inflate.set_dictionary(&self.block).map_err(|_| damaged())?;
                }
                self.block.clear();
                let status =
                    inflate.decompress_vec(packed, &mut self.block, FlushDecompress::Finish);
                // A block that is longer than it says doesn't get to its end.
                if !matches!(status, Ok(Status::StreamEnd)) {
                    return Err(damaged());
                }
            }
            Unpacker::Lzx(lzx) => {
                let block = lzx.next(packed, size).map_err(|_| damaged())?;
                self.block.clear();
                self.block.extend_from_slice(block);
            }
        }
        if self.block.len() != size {
            return Err(damaged());
        }
        Ok(())
    }
}

/// What happens to a file while its folder is unpacked.
enum Step<'a> {
    Start,
    Data(&'a [u8]),
    End,
}

/// Goes through some files of one folder. An error comes with the file that has the problem.
fn walk(
    archive: &Archive,
    reader: &Reader,
    files: &[usize],
    progress: &Progress,
    mut visit: impl FnMut(usize, Step) -> Result<()>,
) -> std::result::Result<(), (usize, Error)> {
    let Some(&first) = files.first() else {
        return Ok(());
    };
    let folder = &reader.folders[reader.files[first].folder];
    let mut blocks = Blocks::new(archive, reader, folder).map_err(|e| (first, e))?;
    // Where the block starts and ends in the folder.
    let (mut from, mut to) = (0, 0);
    let mut read = |index: usize| {
        let span = &reader.files[index];
        let end = span.start + span.size;
        visit(index, Step::Start)?;
        let mut at = span.start;
        while at < end {
            if at < from {
                return Err(Error::damaged("its files overlap"));
            }
            if at >= to {
                progress.check()?;
                blocks.next()?;
                if blocks.block.is_empty() {
                    return Err(Error::damaged("the end of the file is missing"));
                }
                from = to;
                to += blocks.block.len() as u64;
                progress.add(to - from);
                continue;
            }
            let until = end.min(to);
            let data = &blocks.block[(at - from) as usize..(until - from) as usize];
            visit(index, Step::Data(data))?;
            at = until;
        }
        visit(index, Step::End)
    };
    files
        .iter()
        .try_for_each(|&index| read(index).map_err(|e| (index, e)))
}

/// The chosen files of each folder, sorted by where they start. Some programs store equal files
/// once. The second list has those that repeat one, and which.
fn by_folder(
    reader: &Reader,
    chosen: impl Iterator<Item = usize>,
) -> (Vec<Vec<usize>>, Vec<(usize, usize)>) {
    let mut chosen: Vec<usize> = chosen.collect();
    let span = |index: usize| {
        let span = &reader.files[index];
        (span.folder, span.start, span.size)
    };
    chosen.sort_by_key(|&index| span(index));
    let mut folders: Vec<Vec<usize>> = Vec::new();
    let mut copies = Vec::new();
    for index in chosen {
        match folders.last_mut() {
            Some(files) if reader.files[files[0]].folder == reader.files[index].folder => {
                let last = files[files.len() - 1];
                if span(last) == span(index) && reader.files[index].size > 0 {
                    copies.push((index, last));
                } else {
                    files.push(index);
                }
            }
            _ => folders.push(vec![index]),
        }
    }
    (folders, copies)
}

/// How much has to be unpacked, for the progress.
fn work(reader: &Reader, folders: &[Vec<usize>]) -> u64 {
    let ends = folders.iter().filter_map(|files| files.last());
    let ends = ends.map(|&last| reader.files[last].start + reader.files[last].size);
    ends.sum()
}

fn about(archive: &Archive, (index, error): (usize, Error)) -> Error {
    match error {
        Error::Damaged(_) => {
            Error::damaged(format!("“{}” can’t be read", archive.entries[index].path))
        }
        other => other,
    }
}

pub(crate) fn extract(
    archive: &Archive,
    reader: &Reader,
    selection: Option<&Selection>,
    out: &mut Output,
    progress: &Progress,
) -> Result<()> {
    let places = archive.entries.iter().map(|e| place(selection, &e.path));
    let places: Vec<Option<&str>> = places.collect();
    let chosen = (0..places.len()).filter(|&index| places[index].is_some());
    let place = |index: usize| places[index].expect("only the chosen ones are asked for");
    let (folders, copies) = by_folder(reader, chosen);
    let sizes = folders
        .iter()
        .flatten()
        .map(|&index| reader.files[index].size);
    disk::require_space(out.destination(), sizes.sum())?;
    progress.begin(work(reader, &folders));
    for files in &folders {
        let mut open: Option<NewFile> = None;
        let result = walk(archive, reader, files, progress, |index, step| {
            match (step, &mut open) {
                (Step::Start, _) => {
                    out.parent_of(place(index))?;
                    open = Some(out.file(place(index), None)?);
                }
                (Step::Data(data), Some(new)) => new.file.write_all(data).at(&new.path)?,
                (Step::End, _) => {
                    let new = open.take().expect("it was started");
                    out.seal(new, archive.entries[index].modified)?;
                }
                (Step::Data(_), None) => unreachable!("it was started"),
            }
            Ok(())
        });
        result.map_err(|e| about(archive, e))?;
    }
    let mut copies = copies.into_iter();
    copies.try_for_each(|(index, original)| out.copy_of(place(index), place(original)))
}

pub(crate) fn test(archive: &Archive, reader: &Reader, progress: &Progress) -> Result<()> {
    let (folders, _) = by_folder(reader, 0..reader.files.len());
    progress.begin(work(reader, &folders));
    folders.iter().try_for_each(|files| {
        let result = walk(archive, reader, files, progress, |_, _| Ok(()));
        result.map_err(|e| about(archive, e))
    })
}

/// A problem also affects everything after it in the same folder.
pub(crate) fn damaged(
    archive: &Archive,
    reader: &Reader,
    progress: &Progress,
) -> Result<Vec<String>> {
    let (folders, copies) = by_folder(reader, 0..reader.files.len());
    progress.begin(work(reader, &folders));
    let mut items = Vec::new();
    for files in &folders {
        match walk(archive, reader, files, progress, |_, _| Ok(())) {
            Ok(()) => {}
            Err((index, Error::Damaged(_))) => {
                items.extend(files.iter().copied().skip_while(|&file| file != index));
            }
            Err((_, error)) => return Err(error),
        }
    }
    let originals: std::collections::HashSet<usize> = items.iter().copied().collect();
    let same = copies
        .iter()
        .filter(|(_, original)| originals.contains(original));
    items.extend(same.map(|&(copy, _)| copy));
    items.sort_unstable();
    let path = |index: usize| archive.entries[index].path.clone();
    Ok(items.into_iter().map(path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        assert_eq!(checksum(&[1, 2, 3, 4], 0), 0x0403_0201);
        assert_eq!(
            checksum(&[1, 2, 3, 4, 5, 6, 7], 0),
            0x0403_0201 ^ 0x0005_0607
        );
        assert_eq!(checksum(&[9], 1), 8);
    }
}
