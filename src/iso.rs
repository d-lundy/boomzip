//! Reads ISO files, the images of CDs and DVDs, in the format of ISO 9660. Its names are short, so
//! most discs have better ones as well: Rock Ridge from Linux and macOS, or Joliet from Windows.
//! `udf.rs` reads the newer format that many discs use instead.

use std::io::{self, Read, Write};
use std::path::Path;

use crate::archive::{Archive, Entry, Kind, Place, Selection, place, reading};
use crate::error::At;
use crate::extract::Output;
use crate::source::{Source, Watched};
use crate::tarball::copy;
use crate::{Error, Progress, Result, disk, name, udf};

pub(crate) const SECTOR: u64 = 2048;
/// The first sectors are for the computer that starts from the disc.
const FIRST_SECTOR: u64 = 16;
/// How many bytes of lists and paths are read at most. A disc with a million files has a third of it.
const MOST_LIST_BYTES: u64 = 256 << 20;
/// Real discs have about ten. A folder that contains itself gets here too.
const MOST_DEPTH: usize = 100;
/// The parts that the details about one file may be spread over.
const MOST_PIECES: usize = 32;
const LONGEST_LINK: usize = 4096;

const FOLDER: u32 = 0o040_000;
const FILE: u32 = 0o100_000;
const LINK: u32 = 0o120_000;
const TYPE: u32 = 0o170_000;

/// Bytes of a file that lie together. `at` is `None` for a gap, which is all zeros.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Extent {
    pub at: Option<u64>,
    pub length: u64,
}

pub(crate) enum Contents {
    Folder,
    File(Vec<Extent>),
    Link(Vec<u8>),
}

/// What is known about an item apart from its name.
pub(crate) struct About {
    pub contents: Contents,
    pub modified: Option<i64>,
    pub mode: Option<u32>,
}

/// Where everything is, by the index of its entry.
#[derive(Default)]
pub(crate) struct Reader {
    contents: Vec<Contents>,
    notes: Vec<String>,
}

/// Collects what is on the disc, and keeps count of the work that takes.
pub(crate) struct List<'a> {
    pub source: &'a Source,
    path: &'a Path,
    progress: &'a Progress,
    entries: Vec<Entry>,
    reader: Reader,
    used: u64,
}

pub(crate) fn unreadable() -> Error {
    Error::damaged("its list of contents can’t be read")
}

fn unsupported(what: &str) -> Error {
    Error::Unsupported(format!("it uses {what}"))
}

pub(crate) fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().expect("two bytes"))
}

pub(crate) fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().expect("four bytes"))
}

pub(crate) fn utf16(bytes: &[u8]) -> String {
    let (pairs, _) = bytes.as_chunks();
    let units = pairs.iter().map(|&pair| u16::from_be_bytes(pair));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Seconds since 1970. `offset` says by how many minutes the time is ahead of UTC.
pub(crate) fn seconds(date: [i64; 6], offset: i64) -> Option<i64> {
    let [year, month, day, hour, minute, second] = date;
    let is_time =
        (0..24).contains(&hour) && (0..60).contains(&minute) && (0..=60).contains(&second);
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !is_time
    {
        return None;
    }
    // Years that start in March have the leap day at their end.
    let (year, month) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    let days = days - 719_468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second - offset * 60)
}

impl List<'_> {
    /// Counts work, so that a small file can't cause a lot of it.
    pub(crate) fn spend(&mut self, bytes: u64) -> Result<()> {
        self.progress.check()?;
        self.used = self.used.saturating_add(bytes);
        match self.used > MOST_LIST_BYTES {
            true => Err(Error::Unsupported("it has too many items".into())),
            false => Ok(()),
        }
    }

    pub(crate) fn read(&mut self, at: u64, length: u64) -> Result<Vec<u8>> {
        self.spend(length)?;
        let mut data = vec![0; length as usize];
        let read = self.source.read_exact_at(&mut data, at);
        read.map_err(|e| reading(self.path, "its list of contents can’t be read", e))?;
        Ok(data)
    }

    pub(crate) fn note(&mut self, folder: &str, name: &str) {
        let slash = if folder.is_empty() { "" } else { "/" };
        self.reader.notes.push(format!(
            "“{folder}{slash}{name}” was left out: it is not a file or folder."
        ));
    }

    /// Returns the path of the new item.
    pub(crate) fn add(&mut self, folder: &str, raw_name: &str, about: About) -> Result<String> {
        let name = name::clean(raw_name)?;
        if name.is_empty() {
            return Err(unreadable());
        }
        let path = match folder {
            "" => name,
            _ => format!("{folder}/{name}"),
        };
        self.spend(path.len() as u64)?;
        let (kind, size) = match &about.contents {
            Contents::Folder => (Kind::Folder, 0),
            Contents::Link(_) => (Kind::Link, 0),
            Contents::File(extents) => {
                let sizes = extents.iter().map(|extent| extent.length);
                (Kind::File, sizes.fold(0, u64::saturating_add))
            }
        };
        // Everything on a disc is read-only because the disc is. A copy doesn't have to be.
        let writable = if kind == Kind::Folder { 0o700 } else { 0o200 };
        self.entries.push(Entry {
            path: path.clone(),
            kind,
            size,
            modified: about.modified,
            mode: about.mode.map(|mode| mode & 0o777 | writable),
            locked: false,
            place: Place::Index(self.reader.contents.len()),
        });
        self.reader.contents.push(about.contents);
        Ok(path)
    }

    /// Goes through all folders. `visit` adds what is in one, and returns the folders in it.
    pub(crate) fn walk<F>(
        &mut self,
        root: F,
        mut visit: impl FnMut(&mut Self, &F, &str) -> Result<Vec<(F, String)>>,
    ) -> Result<()> {
        let mut waiting = vec![(root, String::new(), 0)];
        while let Some((folder, path, depth)) = waiting.pop() {
            if depth > MOST_DEPTH {
                return Err(Error::damaged("its folders are inside each other"));
            }
            let inside = visit(self, &folder, &path)?;
            waiting.extend(inside.into_iter().map(|(f, path)| (f, path, depth + 1)));
        }
        Ok(())
    }
}

/// Whether the first descriptor of a disc is where it has to be.
pub(crate) fn is_disc(source: &Source) -> bool {
    let mut id = [0; 5];
    let read = source.read_exact_at(&mut id, FIRST_SECTOR * SECTOR + 1);
    read.is_ok() && matches!(&id, b"CD001" | b"BEA01")
}

/// A folder, or anything else with a record: where it is and how long.
#[derive(Clone, Copy)]
struct Root {
    at: u64,
    length: u64,
    block: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Names {
    Plain,
    Joliet,
    /// How many bytes to skip in front of the details.
    RockRidge(usize),
}

pub(crate) fn open(
    source: &Source,
    path: &Path,
    progress: &Progress,
) -> Result<(Reader, Vec<Entry>)> {
    let new = || List {
        source,
        path,
        progress,
        entries: Vec::new(),
        reader: Reader::default(),
        used: 0,
    };
    let mut list = new();
    let (mut plain, mut joliet, mut is_udf) = (None, None, false);
    for sector in FIRST_SECTOR..FIRST_SECTOR + 64 {
        // The disc may end right after the last one.
        if (sector + 1) * SECTOR > source.length() {
            break;
        }
        let data = list.read(sector * SECTOR, SECTOR)?;
        match (&data[1..6], data[0]) {
            (b"CD001", 1) if plain.is_none() => plain = root(&data),
            (b"CD001", 2) if matches!(&data[88..91], b"%/@" | b"%/C" | b"%/E") => {
                joliet = root(&data);
            }
            (b"CD001" | b"BEA01" | b"BOOT2" | b"CDW02", _) => {}
            (b"NSR02" | b"NSR03", _) => is_udf = true,
            _ => break,
        }
    }

    let mut names = Names::Plain;
    if let Some(root) = plain
        && let Some(skip) = rock_ridge(&mut list, root)?
    {
        names = Names::RockRidge(skip);
    }
    // The other two may be cut down, or only say that the disc needs UDF.
    if is_udf && names == Names::Plain {
        match udf::list(&mut list) {
            Err(Error::Unsupported(_)) if plain.is_some() => list = new(),
            result => return result.map(|()| (list.reader, list.entries)),
        }
    }
    let root = match (names, joliet) {
        (Names::Plain, Some(joliet)) => {
            names = Names::Joliet;
            joliet
        }
        _ => plain.ok_or_else(unreadable)?,
    };
    list.walk(root, |list, folder, path| {
        read_folder(list, *folder, path, names)
    })?;
    if let Names::RockRidge(_) = names {
        forget_moved(&mut list);
    }
    Ok((list.reader, list.entries))
}

/// The top folder that a descriptor names.
fn root(descriptor: &[u8]) -> Option<Root> {
    let block = u64::from(le16(descriptor, 128));
    let record = Record::parse(&descriptor[156..190])?;
    matches!(block, 512 | 1024 | 2048).then(|| Root {
        at: record.block() * block,
        length: record.length(),
        block,
    })
}

struct Record<'a> {
    data: &'a [u8],
}

impl<'a> Record<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let length = usize::from(*data.first()?);
        let data = data.get(..length)?;
        (length >= 34 && 33 + usize::from(data[32]) <= length).then_some(Self { data })
    }

    fn block(&self) -> u64 {
        u64::from(le32(self.data, 2)) + u64::from(self.data[1])
    }

    fn length(&self) -> u64 {
        le32(self.data, 10).into()
    }

    fn has(&self, flag: u8) -> bool {
        self.data[25] & flag != 0
    }

    fn name(&self) -> &'a [u8] {
        &self.data[33..33 + usize::from(self.data[32])]
    }

    /// What follows the name, which always takes an odd number of bytes.
    fn details(&self) -> &'a [u8] {
        let end = 33 + usize::from(self.data[32] | 1);
        self.data.get(end..).unwrap_or_default()
    }

    fn modified(&self) -> Option<i64> {
        short_date(&self.data[18..25])
    }
}

const IS_FOLDER: u8 = 2;
/// Belongs to the file after it, such as the resource fork of old Mac files.
const IS_ASSOCIATED: u8 = 4;
/// The next record has more of the same file.
const GOES_ON: u8 = 0x80;

fn short_date(date: &[u8]) -> Option<i64> {
    let [year, month, day, hour, minute, second] = [0, 1, 2, 3, 4, 5].map(|i| i64::from(date[i]));
    let date_parts = [year + 1900, month, day, hour, minute, second];
    seconds(date_parts, i64::from(date[6] as i8) * 15)
}

/// The same in digits: `2026122521301500` and the offset.
fn long_date(date: &[u8]) -> Option<i64> {
    let number = |from, to| std::str::from_utf8(&date[from..to]).ok()?.parse().ok();
    let parts = [
        number(0, 4)?,
        number(4, 6)?,
        number(6, 8)?,
        number(8, 10)?,
        number(10, 12)?,
        number(12, 14)?,
    ];
    seconds(parts, i64::from(date[16] as i8) * 15)
}

/// What Rock Ridge says about an item.
#[derive(Default)]
struct Details {
    name: Option<Vec<u8>>,
    mode: Option<u32>,
    modified: Option<i64>,
    link: Option<Vec<u8>>,
    /// The next part of the link belongs to the same name.
    link_is_open: bool,
    /// The folder is somewhere else, because it was too deep.
    moved_to: Option<u32>,
    /// This is such a folder, which has its real place elsewhere.
    is_moved: bool,
    is_packed: bool,
}

impl Details {
    fn read(list: &mut List, details: &[u8], block: u64) -> Result<Self> {
        let mut all = Self::default();
        let mut next = all.parse(details);
        for _ in 0..MOST_PIECES {
            let Some([at, offset, length]) = next else {
                return Ok(all);
            };
            let data = list.read(u64::from(at) * block + u64::from(offset), length.into())?;
            next = all.parse(&data);
        }
        Err(unreadable())
    }

    /// Returns where more of them are.
    fn parse(&mut self, mut data: &[u8]) -> Option<[u32; 3]> {
        let mut next = None;
        while let [a, b, length, _, ..] = *data {
            let length = usize::from(length);
            if length < 4 || length > data.len() {
                break;
            }
            let (field, rest) = data.split_at(length);
            data = rest;
            match (&[a, b], length) {
                (b"CE", 28..) => next = Some([4, 12, 20].map(|at| le32(field, at))),
                (b"ST", _) => break,
                // The other flags mean this folder and the one above, which have records anyway.
                (b"NM", 5..) if field[4] & 6 == 0 => {
                    self.name.get_or_insert_default().extend(&field[5..]);
                }
                (b"PX", 12..) => self.mode = Some(le32(field, 4)),
                (b"SL", 5..) => self.add_link(&field[5..]),
                (b"TF", 5..) => self.modified = date_field(field).or(self.modified),
                (b"CL", 12..) => self.moved_to = Some(le32(field, 4)),
                (b"RE", _) => self.is_moved = true,
                (b"ZF", _) => self.is_packed = true,
                _ => {}
            }
        }
        next
    }

    fn add_link(&mut self, mut parts: &[u8]) {
        let link = self.link.get_or_insert_default();
        while let [flags, length, rest @ ..] = parts
            && let Some(text) = rest.get(..usize::from(*length))
        {
            if !self.link_is_open && !link.is_empty() && !link.ends_with(b"/") {
                link.push(b'/');
            }
            match flags & 0b1110 {
                2 => link.push(b'.'),
                4 => link.extend(b".."),
                8 => link.push(b'/'),
                _ => link.extend(text),
            }
            self.link_is_open = flags & 1 != 0;
            parts = &rest[usize::from(*length)..];
        }
    }
}

fn date_field(field: &[u8]) -> Option<i64> {
    let flags = field[4];
    if flags & 2 == 0 {
        return None;
    }
    // The date of creation comes first.
    let index = usize::from(flags & 1);
    let size = if flags & 0x80 == 0 { 7 } else { 17 };
    let date = field.get(5 + index * size..5 + (index + 1) * size)?;
    if size == 7 {
        short_date(date)
    } else {
        long_date(date)
    }
}

/// Whether the disc has Rock Ridge, and how many bytes come before its details.
fn rock_ridge(list: &mut List, root: Root) -> Result<Option<usize>> {
    // Nothing but the first record matters, which is the folder itself.
    let Ok(sector) = list.read(root.at, SECTOR) else {
        return Ok(None);
    };
    let Some(record) = Record::parse(&sector) else {
        return Ok(None);
    };
    let all = record.details();
    // Discs of the kind "XA" have something else in front.
    let is_mark = |at: &usize| {
        let mark = all.get(*at..at + 7);
        mark.is_some_and(|mark| mark.starts_with(b"SP\x07\x01\xbe\xef"))
    };
    let Some(at) = [0, 14].into_iter().find(is_mark) else {
        return Ok(None);
    };
    let details = Details::read(list, &all[at..], root.block)?;
    Ok(details.mode.map(|_| usize::from(all[at + 6])))
}

fn read_folder(
    list: &mut List,
    folder: Root,
    path: &str,
    names: Names,
) -> Result<Vec<(Root, String)>> {
    let block = folder.block;
    if folder.at.saturating_add(folder.length) > list.source.length() {
        return Err(Error::damaged("its list of contents is cut off"));
    }
    let data = list.read(folder.at, folder.length)?;
    let mut inside = Vec::new();
    // The parts of a large file so far.
    let mut extents = Vec::new();
    for sector in data.chunks(SECTOR as usize) {
        let mut rest = sector;
        // Records don't go across sectors. Zeros fill what is left.
        while rest.first().is_some_and(|&length| length != 0) {
            let record = Record::parse(rest).ok_or_else(unreadable)?;
            rest = &rest[record.data.len()..];
            // The folder itself and the one above.
            if matches!(record.name(), [0] | [1]) || record.has(IS_ASSOCIATED) {
                continue;
            }
            let details = match names {
                Names::RockRidge(skip) => {
                    let details = record.details().get(skip..).unwrap_or_default();
                    Details::read(list, details, block)?
                }
                _ => Details::default(),
            };
            if details.is_moved {
                continue;
            }
            if details.is_packed {
                return Err(unsupported("compression inside the disc"));
            }
            if record.data[26] != 0 || record.data[27] != 0 {
                return Err(unsupported("files that are mixed together"));
            }
            let name = match (&details.name, names) {
                (Some(name), _) => name::decode(name),
                (None, Names::Joliet) => without_version(&utf16(record.name())).to_owned(),
                (None, _) => {
                    let name = name::decode(record.name());
                    let name = without_version(&name);
                    name.strip_suffix('.').unwrap_or(name).to_owned()
                }
            };
            let modified = details.modified.or(record.modified());
            let mode = details.mode;
            let at = record.block() * block;
            let new = |contents| About {
                contents,
                modified,
                mode,
            };

            if record.has(IS_FOLDER) || details.moved_to.is_some() {
                let place = match details.moved_to {
                    Some(to) => moved_folder(list, u64::from(to) * block, block)?,
                    None => Root {
                        at,
                        length: record.length(),
                        block,
                    },
                };
                inside.push((place, list.add(path, &name, new(Contents::Folder))?));
                continue;
            }
            match mode.map_or(FILE, |mode| mode & TYPE) {
                LINK => {
                    let link = details.link.unwrap_or_default();
                    if link.len() > LONGEST_LINK {
                        return Err(Error::damaged(format!("the link “{name}” is too long")));
                    }
                    list.add(path, &name, new(Contents::Link(link)))?;
                }
                FILE | 0 | FOLDER => {
                    if record.length() > 0 {
                        extents.push(Extent {
                            at: Some(at),
                            length: record.length(),
                        });
                    }
                    if !record.has(GOES_ON) {
                        let extents = std::mem::take(&mut extents);
                        list.add(path, &name, new(Contents::File(extents)))?;
                    }
                }
                _ => list.note(path, &name),
            }
        }
    }
    Ok(inside)
}

/// The first record of a folder is about the folder itself.
fn moved_folder(list: &mut List, at: u64, block: u64) -> Result<Root> {
    let head = list.read(at, 34)?;
    // It has more than what is needed here.
    if head[0] < 34 {
        return Err(unreadable());
    }
    Ok(Root {
        at,
        length: le32(&head, 10).into(),
        block,
    })
}

/// `NAME.TXT;1` → `NAME.TXT`
fn without_version(name: &str) -> &str {
    match name.rsplit_once(';') {
        Some((name, version)) if version.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => name,
    }
}

/// Folders that were too deep lie in a folder of their own, which nobody wants to see.
fn forget_moved(list: &mut List) {
    let is_it = |e: &Entry| {
        e.kind == Kind::Folder && matches!(&*e.path, "rr_moved" | ".rr_moved" | "RR_MOVED")
    };
    let Some(index) = list.entries.iter().position(is_it) else {
        return;
    };
    let inside = format!("{}/", list.entries[index].path);
    if !list.entries.iter().any(|e| e.path.starts_with(&inside)) {
        list.entries.remove(index);
    }
}

/// Reads a file. Nothing has a checksum, so all that can go wrong is that something is missing.
fn read_file(
    archive: &Archive,
    extents: &[Extent],
    progress: &Progress,
    mut write: impl FnMut(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    for extent in extents {
        match extent.at {
            Some(at) => {
                if at.saturating_add(extent.length) > archive.source.length() {
                    return Err(Error::damaged("the end of the file is missing"));
                }
                let inner = archive.source.from(at).take(extent.length);
                write(&mut Watched { inner, progress })?;
            }
            None => write(&mut Watched {
                inner: io::repeat(0).take(extent.length),
                progress,
            })?,
        }
    }
    Ok(())
}

/// The error for one item says which.
fn about(entry: &Entry, error: Error) -> Error {
    match error {
        Error::Damaged(_) => Error::damaged(format!("“{}” can’t be read", entry.path)),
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
    let wanted = archive.entries.iter();
    let wanted = wanted.filter_map(|entry| Some((place(selection, &entry.path)?, entry)));
    let mut total = 0u64;
    let mut files = Vec::new();
    for (at, entry) in wanted {
        match &reader.contents[entry.place.index()] {
            Contents::Folder => out.folder(at, entry.mode, entry.modified)?,
            Contents::Link(target) => out.link(at, target)?,
            Contents::File(extents) => {
                out.parent_of(at)?;
                total = total.saturating_add(entry.size);
                files.push((at, entry, extents));
            }
        }
    }
    disk::require_space(out.destination(), total)?;
    progress.begin(total);
    // A real disc is fastest from the start to the end.
    files.sort_by_key(|(.., extents)| extents.first().and_then(|extent| extent.at));
    for (at, entry, extents) in files {
        let mut new = out.file(at, entry.mode)?;
        read_file(archive, extents, progress, |data| {
            let write = |bytes: &[u8]| new.file.write_all(bytes).at(&new.path);
            let read = |e| reading(&archive.path, "", e);
            copy(data, write).map(drop).map_err(|e| e.into_error(read))
        })
        .map_err(|error| about(entry, error))?;
        out.seal(new, entry.modified)?;
    }
    if selection.is_none() {
        for note in &reader.notes {
            out.note(note.clone());
        }
    }
    Ok(())
}

/// Calls `visit` with each file and whether it can be read.
fn check(
    archive: &Archive,
    reader: &Reader,
    progress: &Progress,
    mut visit: impl FnMut(&Entry, Result<()>) -> Result<()>,
) -> Result<()> {
    // Gaps are fine as they are.
    let on_disc = |entry: &Entry| match &reader.contents[entry.place.index()] {
        Contents::File(extents) => {
            let extents = extents.iter().filter(|extent| extent.at.is_some());
            extents.copied().collect()
        }
        _ => Vec::new(),
    };
    let sizes = archive.entries.iter().flat_map(on_disc).map(|e| e.length);
    progress.begin(sizes.fold(0, u64::saturating_add));
    for entry in &archive.entries {
        let result = read_file(archive, &on_disc(entry), progress, |data| {
            let read = |e| reading(&archive.path, "", e);
            let result = copy(data, |_| Ok(()));
            result.map(drop).map_err(|e| e.into_error(read))
        });
        visit(entry, result.map_err(|error| about(entry, error)))?;
    }
    Ok(())
}

pub(crate) fn test(archive: &Archive, reader: &Reader, progress: &Progress) -> Result<()> {
    check(archive, reader, progress, |_, result| result)
}

pub(crate) fn damaged(
    archive: &Archive,
    reader: &Reader,
    progress: &Progress,
) -> Result<Vec<String>> {
    let mut items = Vec::new();
    check(archive, reader, progress, |entry, result| match result {
        Err(Error::Damaged(_)) => {
            items.push(entry.path.clone());
            Ok(())
        }
        result => result,
    })?;
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(seconds([1970, 1, 1, 0, 0, 0], 0), Some(0));
        assert_eq!(seconds([2024, 2, 29, 12, 0, 0], 60), Some(1_709_204_400));
        assert_eq!(seconds([2000, 3, 1, 0, 0, 1], 0), Some(951_868_801));
        assert_eq!(seconds([1969, 12, 31, 23, 59, 59], 0), Some(-1));
        for wrong in [[0; 6], [2026, 13, 1, 0, 0, 0], [2026, 1, 1, 24, 0, 0]] {
            assert_eq!(seconds(wrong, 0), None);
        }
        // Two hours ahead of UTC.
        assert_eq!(short_date(&[70, 1, 1, 2, 0, 0, 8]), Some(0));
        assert_eq!(short_date(&[0; 7]), None);
        let mut long = *b"1970010102000000\x08";
        assert_eq!(long_date(&long), Some(0));
        long[..16].fill(b'0');
        assert_eq!(long_date(&long), None);
    }

    #[test]
    fn links_in_pieces() {
        let mut details = Details::default();
        details.add_link(&[8, 0, 0, 3, b'u', b's', b'r', 1, 1, b'l']);
        details.add_link(&[0, 2, b'i', b'b', 4, 0, 2, 0]);
        assert_eq!(details.link.unwrap(), b"/usr/lib/../.");
        // A length that goes too far ends it.
        let mut details = Details::default();
        details.add_link(&[0, 1, b'a', 0, 9, b'b']);
        assert_eq!(details.link.unwrap(), b"a");
    }

    #[test]
    fn versions() {
        for (name, short) in [("A.TXT;1", "A.TXT"), ("a;b", "a;b"), ("a", "a")] {
            assert_eq!(without_version(name), short);
        }
    }
}
