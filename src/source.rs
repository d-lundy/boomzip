//! The bytes of an archive, which may be spread over several files.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::error::At;
use crate::{Error, Progress, Result, sys};

/// More parts than this are not opened.
const MOST_PARTS: usize = 10_000;

enum Data {
    File(File),
    Memory(Vec<u8>),
}

struct Piece {
    data: Data,
    start: u64,
    length: u64,
}

/// One or more files, read as if they were one. Never empty.
pub(crate) struct Source {
    pieces: Vec<Piece>,
    length: u64,
    /// Where each file is, and its size and date when it was opened.
    files: Vec<(PathBuf, u64, Option<SystemTime>)>,
    /// Where the items of a split ZIP end. What follows is not needed to change it.
    items_end: Option<u64>,
}

impl Source {
    fn new() -> Self {
        Self {
            pieces: Vec::new(),
            length: 0,
            files: Vec::new(),
            items_end: None,
        }
    }

    /// Opens `path`, and the parts that follow if it is the first of several.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut source = Self::new();
        for part in parts(path)? {
            source.add_file(&part)?;
        }
        Ok(source)
    }

    fn add_file(&mut self, path: &Path) -> Result<()> {
        // Windows can't open a folder like this, and gives a confusing reason.
        if path.is_dir() {
            return Err(Error::NotAnArchive);
        }
        let file = sys::open_read(path).at(path)?;
        let meta = file.metadata().at(path)?;
        if !meta.is_file() {
            return Err(Error::NotAnArchive);
        }
        let modified = meta.modified().ok();
        self.files.push((path.to_path_buf(), meta.len(), modified));
        self.add(Data::File(file), meta.len());
        Ok(())
    }

    fn add(&mut self, data: Data, length: u64) {
        self.pieces.push(Piece {
            data,
            start: self.length,
            length,
        });
        self.length += length;
    }

    pub(crate) fn length(&self) -> u64 {
        self.length
    }

    /// Whether all files still have the size and date they were opened with.
    pub(crate) fn is_unchanged(&self) -> Result<bool> {
        for (path, length, modified) in &self.files {
            let meta = fs::metadata(path).at(path)?;
            if (*length, *modified) != (meta.len(), meta.modified().ok()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Every file of the archive, in order.
    pub(crate) fn files(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.files.iter().map(|(path, ..)| &**path)
    }

    /// The size of the largest file.
    pub(crate) fn part_size(&self) -> u64 {
        let sizes = self.files.iter().map(|(_, length, _)| *length);
        sizes.max().unwrap_or(0)
    }

    pub(crate) fn items_end(&self) -> Option<u64> {
        self.items_end
    }

    /// The first file, which carries the download mark.
    pub(crate) fn first(&self) -> &File {
        match &self.pieces[0].data {
            Data::File(file) => file,
            Data::Memory(_) => unreachable!("a source starts with a file"),
        }
    }

    pub(crate) fn read_at(&self, buffer: &mut [u8], position: u64) -> io::Result<usize> {
        // Most archives are one file, which may still be growing or shrinking.
        if let [
            Piece {
                data: Data::File(file),
                ..
            },
        ] = &self.pieces[..]
        {
            return sys::read_at(file, buffer, position);
        }
        let index = self
            .pieces
            .partition_point(|p| p.start + p.length <= position);
        let Some(piece) = self.pieces.get(index) else {
            return Ok(0);
        };
        let at = position - piece.start;
        let most = buffer
            .len()
            .min(usize::try_from(piece.length - at).unwrap_or(usize::MAX));
        let buffer = &mut buffer[..most];
        match &piece.data {
            Data::File(file) => sys::read_at(file, buffer, at),
            Data::Memory(data) => {
                buffer.copy_from_slice(&data[at as usize..at as usize + most]);
                Ok(most)
            }
        }
    }

    pub(crate) fn read_exact_at(&self, buffer: &mut [u8], position: u64) -> io::Result<()> {
        self.from(position).read_exact(buffer)
    }

    /// A reader with its own position, so several can share this source.
    pub(crate) fn from(&self, position: u64) -> Cursor<'_> {
        Cursor {
            source: self,
            position,
        }
    }
}

impl rawzip::ReaderAt for Source {
    fn read_at(&self, buffer: &mut [u8], position: u64) -> io::Result<usize> {
        self.read_at(buffer, position)
    }
}

pub(crate) struct Cursor<'a> {
    source: &'a Source,
    position: u64,
}

impl Read for Cursor<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read_at(buffer, self.position)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Cursor<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.position.checked_add_signed(by),
            SeekFrom::End(by) => self.source.length.checked_add_signed(by),
        };
        self.position = position.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

/// Reports how much has been read, and stops when cancelled.
pub(crate) struct Watched<'a, R> {
    pub inner: R,
    pub progress: &'a Progress,
}

impl<R: Read> Read for Watched<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.progress.check().map_err(io::Error::other)?;
        let n = self.inner.read(buffer)?;
        self.progress.add(n as u64);
        Ok(n)
    }
}

/// The file to open when the user picks any part of a split archive.
pub(crate) fn first_part(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let Some((stem, ending)) = name.rsplit_once('.') else {
        return path.to_path_buf();
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let first = if digits(ending) && ending.len() >= 3 {
        format!("{stem}.{:0width$}", 1, width = ending.len())
    } else if ending.len() == 3 && ending.starts_with(['z', 'Z']) && digits(&ending[1..]) {
        let zip = if ending.starts_with('z') {
            "zip"
        } else {
            "ZIP"
        };
        format!("{stem}.{zip}")
    } else if ending.len() == 3 && ending.starts_with(['r', 'R']) && digits(&ending[1..]) {
        let rar = if ending.starts_with('r') {
            "rar"
        } else {
            "RAR"
        };
        format!("{stem}.{rar}")
    } else if ending.eq_ignore_ascii_case("rar")
        && let Some((base, part)) = stem.rsplit_once('.')
        && part.len() > 4
        && part.is_char_boundary(4)
        && part[..4].eq_ignore_ascii_case("part")
        && digits(&part[4..])
    {
        let width = part.len() - 4;
        format!("{base}.{}{:0width$}.{ending}", &part[..4], 1)
    } else {
        return path.to_path_buf();
    };
    let first = path.with_file_name(first);
    if first.exists() {
        first
    } else {
        path.to_path_buf()
    }
}

/// Every file that belongs to an archive which starts at `path`, for moving them together.
pub fn all_parts(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut all = parts(path).unwrap_or_else(|_| vec![path.to_path_buf()]);
    let Some((stem, ending)) = name.rsplit_once('.') else {
        return all;
    };
    let first = stem.rsplit_once(".part");
    let numbered: Box<dyn Fn(usize) -> String> = match (&*ending.to_ascii_lowercase(), first) {
        ("rar", Some((stem, one))) if one.parse() == Ok(1u32) => {
            let width = one.len();
            Box::new(move |n| format!("{stem}.part{:0width$}.{ending}", n + 1))
        }
        ("rar", _) => Box::new(|n| format!("{stem}.r{:02}", n - 1)),
        ("zip", _) => Box::new(|n| format!("{stem}.z{n:02}")),
        _ => return all,
    };
    let more = (1..=MOST_PARTS).map(|n| path.with_file_name(numbered(n)));
    all.extend(more.take_while(|part| part.exists()));
    all
}

/// All files of an archive that was cut into `.001`, `.002` and so on, or just this one.
fn parts(path: &Path) -> Result<Vec<PathBuf>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut parts = vec![path.to_path_buf()];
    let Some((stem, ending)) = name.rsplit_once('.') else {
        return Ok(parts);
    };
    let width = ending.len();
    if width < 3 || ending.parse() != Ok(1u32) || !ending.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(parts);
    }
    let part = |number: usize| path.with_file_name(format!("{stem}.{number:0width$}"));
    for number in 2..=MOST_PARTS {
        let next = part(number);
        if !next.exists() {
            // A gap means a missing part. The end of the list can't be told from here.
            if part(number + 1).exists() {
                return Err(missing(&next));
            }
            break;
        }
        parts.push(next);
    }
    Ok(parts)
}

pub(crate) fn missing(part: &Path) -> Error {
    let name = part.file_name().unwrap_or_default();
    Error::MissingPart(name.to_string_lossy().into_owned())
}

const END: &[u8; 4] = b"PK\x05\x06";
const WIDE_END: &[u8; 4] = b"PK\x06\x06";
const LOCATOR: &[u8; 4] = b"PK\x06\x07";
const MAX16: u16 = u16::MAX;
const MAX32: u32 = u32::MAX;

fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().expect("two bytes"))
}

fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().expect("four bytes"))
}

fn le64(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().expect("eight bytes"))
}

/// A split ZIP is `name.z01`, `name.z02` and so on, ending with `name.zip`. Its directory counts
/// from the start of each part. This joins the parts and adds a directory that counts from the
/// start of the whole, so everything after it can treat the archive as a normal one.
///
/// Returns `None` if `path` is not the last part of such an archive.
pub(crate) fn join_split_zip(source: &Source, path: &Path) -> Result<Option<Source>> {
    let tail_length = source.length.min(65_557 + 20 + 56);
    let mut tail = vec![0; tail_length as usize];
    source
        .read_exact_at(&mut tail, source.length - tail_length)
        .at(path)?;
    let Some(end) = (0..tail.len().saturating_sub(21)).rev().find(|&at| {
        tail[at..].starts_with(END) && at + 22 + usize::from(le16(&tail, at + 20)) == tail.len()
    }) else {
        return Ok(None);
    };
    let record = &tail[end..];
    let mut last_disk = u32::from(le16(record, 4));
    let mut start_disk = u32::from(le16(record, 6));
    let mut count = u64::from(le16(record, 10));
    let mut size = u64::from(le32(record, 12));
    let mut start = u64::from(le32(record, 16));
    let mut wide_disk = None;
    if end >= 20 && tail[end - 20..].starts_with(LOCATOR) {
        let locator = &tail[end - 20..end];
        last_disk = le32(locator, 16).wrapping_sub(1);
        wide_disk = Some((le32(locator, 4), le64(locator, 8)));
    }
    if last_disk == 0 || last_disk == u32::from(MAX16) {
        return Ok(None);
    }
    if last_disk as usize > MOST_PARTS {
        return Err(Error::damaged("its list of contents can’t be read"));
    }

    let mut joined = Source::new();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let stem = name.rfind('.').map_or(&*name, |dot| &name[..dot]);
    for number in 1..=last_disk {
        let lower = path.with_file_name(format!("{stem}.z{number:02}"));
        let upper = path.with_file_name(format!("{stem}.Z{number:02}"));
        match [&lower, &upper].into_iter().find(|p| p.exists()) {
            Some(part) => joined.add_file(part)?,
            None => return Err(missing(&lower)),
        }
    }
    joined.add_file(path)?;

    let damaged = || Error::damaged("its list of contents can’t be read");
    let absolute = |joined: &Source, disk: u32, offset: u64| {
        let piece = joined.pieces.get(disk as usize).ok_or_else(damaged)?;
        piece.start.checked_add(offset).ok_or_else(damaged)
    };
    if let Some((disk, offset)) = wide_disk {
        let mut wide = [0; 56];
        let at = absolute(&joined, disk, offset)?;
        joined.read_exact_at(&mut wide, at).map_err(|_| damaged())?;
        if !wide.starts_with(WIDE_END) {
            return Err(damaged());
        }
        start_disk = le32(&wide, 20);
        count = le64(&wide, 32);
        size = le64(&wide, 40);
        start = le64(&wide, 48);
    }
    let start = absolute(&joined, start_disk, start)?;
    joined.items_end = Some(start);
    if size > joined.length || size > 1 << 30 || count > size / 46 {
        return Err(damaged());
    }
    let mut directory = vec![0; size as usize];
    joined
        .read_exact_at(&mut directory, start)
        .map_err(|_| damaged())?;
    let directory = rebased(&directory, count, |disk, offset| {
        absolute(&joined, disk, offset)
    })
    .ok_or_else(damaged)?;

    let mut memory = directory;
    let (at, size) = (joined.length, memory.len() as u64);
    let end_at = at + size;
    memory.extend(WIDE_END);
    memory.extend(44u64.to_le_bytes());
    memory.extend([45, 3, 45, 0]);
    memory.extend([0; 8]);
    for value in [count, count, size, at] {
        memory.extend(value.to_le_bytes());
    }
    memory.extend(LOCATOR);
    memory.extend([0; 4]);
    memory.extend(end_at.to_le_bytes());
    memory.extend(1u32.to_le_bytes());
    memory.extend(END);
    memory.extend([0; 4]);
    memory.extend([0xff; 12]);
    memory.extend([0; 2]);
    let length = memory.len() as u64;
    joined.add(Data::Memory(memory), length);
    Ok(Some(joined))
}

/// Rewrites a directory so that every item's position counts from the start of the whole.
fn rebased(
    directory: &[u8],
    count: u64,
    absolute: impl Fn(u32, u64) -> Result<u64>,
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(directory.len() + count as usize * 32);
    let mut rest = directory;
    for _ in 0..count {
        if rest.len() < 46 || !rest.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (packed, raw) = (le32(rest, 20), le32(rest, 24));
        let (name, extra, comment) = (le16(rest, 28), le16(rest, 30), le16(rest, 32));
        let (disk, offset) = (le16(rest, 34), le32(rest, 42));
        let name_end = 46 + usize::from(name);
        let extra_end = name_end + usize::from(extra);
        let end = extra_end + usize::from(comment);
        if rest.len() < end {
            return None;
        }

        let mut kept: Vec<u8> = Vec::new();
        let (mut disk, mut offset) = (u32::from(disk), u64::from(offset));
        let (mut wide_raw, mut wide_packed) = (u64::from(raw), u64::from(packed));
        let mut fields = &rest[name_end..extra_end];
        while fields.len() >= 4 {
            let length = 4 + usize::from(le16(fields, 2));
            if fields.len() < length {
                return None;
            }
            let (field, next) = fields.split_at(length);
            fields = next;
            if le16(field, 0) != 1 {
                kept.extend(field);
                continue;
            }
            let mut values = &field[4..];
            let mut take = |size: usize| {
                let (value, next) = values.split_at_checked(size)?;
                values = next;
                Some(value)
            };
            if raw == MAX32 {
                wide_raw = le64(take(8)?, 0);
            }
            if packed == MAX32 {
                wide_packed = le64(take(8)?, 0);
            }
            if offset == u64::from(MAX32) {
                offset = le64(take(8)?, 0);
            }
            if disk == u32::from(MAX16) {
                disk = le32(take(4)?, 0);
            }
        }
        let offset = absolute(disk, offset).ok()?;

        // Always in the long form: a fixed size, and right for every archive.
        let mut wide = vec![1, 0, 24, 0];
        for value in [wide_raw, wide_packed, offset] {
            wide.extend(value.to_le_bytes());
        }
        let extra = u16::try_from(wide.len() + kept.len()).ok()?;
        out.extend(&rest[..20]);
        out.extend([0xff; 8]);
        out.extend(name.to_le_bytes());
        out.extend(extra.to_le_bytes());
        out.extend(comment.to_le_bytes());
        out.extend([0; 2]);
        out.extend(&rest[36..42]);
        out.extend([0xff; 4]);
        out.extend(&rest[46..name_end]);
        out.extend(wide);
        out.extend(kept);
        out.extend(&rest[extra_end..end]);
        rest = &rest[end..];
    }
    Some(out)
}

pub(crate) type Shared = Arc<Source>;

/// Whether a file is a part of a split archive that can't be opened alone.
pub(crate) fn is_later_part(path: &Path) -> bool {
    first_part(path) != path && fs::metadata(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_parts_are_found() {
        for (names, stranger) in [
            (&["a.7z.001", "a.7z.002", "a.7z.003"][..], "a.7z.005x"),
            (&["a.zip", "a.z01", "a.z02"], "a.z04"),
            (&["a.rar", "a.r00", "a.r01"], "ab.r02"),
            (&["a.part01.rar", "a.part02.rar"], "b.part03.rar"),
            (&["a.part1.rar", "a.part2.rar"], "a.part02.rar"),
            (&["a.tar.gz"], "a.tar"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            for name in names.iter().chain([&stranger]) {
                std::fs::write(dir.path().join(name), "").unwrap();
            }
            let all = all_parts(&dir.path().join(names[0]));
            let all: Vec<_> = all.iter().map(|p| p.file_name().unwrap()).collect();
            assert_eq!(all, names);
        }
    }
}
