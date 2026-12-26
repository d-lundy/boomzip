//! Adding, deleting and renaming inside a ZIP file.
//!
//! Everything that stays is copied byte for byte, so nothing is lost or compressed again. The new
//! archive is written next to the old one, checked, and only then takes its place.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::archive::{Archive, Entry, Format, Kind};
use crate::create::{LeaveOut, Level, Options, Source as Input, collect};
use crate::error::At;
use crate::source::Source;
use crate::split::Parts;
use crate::zip_writer::{ZipWriter, wide_extra};
use crate::{
    Error, Names, Password, Progress, Result, attributes, disk, edit_seven, edit_tar, make_zip,
    name, seven, split, unzip,
};

pub enum Change {
    /// Paths in the archive. A folder goes with everything in it.
    Delete(Vec<String>),
    Rename {
        path: String,
        /// Only the last part of the path.
        name: String,
    },
    Move {
        /// Paths in the archive. What is inside another one goes with that.
        paths: Vec<String>,
        /// The folder in the archive, or empty for the top level.
        folder: String,
    },
    NewFolder {
        /// The folder it goes into, or empty for the top level.
        folder: String,
        name: String,
    },
    Add {
        inputs: Vec<PathBuf>,
        /// The folder in the archive, or empty for the top level.
        folder: String,
        level: Level,
        leave_out: LeaveOut,
    },
    /// Puts new contents in the place of old ones.
    Update {
        /// Paths in the archive, and the files with their new contents.
        files: Vec<(String, PathBuf)>,
        level: Level,
    },
}

impl Change {
    /// Where an item is after renaming or moving, if it goes with that.
    pub fn new_path(&self, path: &str) -> Option<String> {
        let (from, to) = match self {
            Self::Rename { path: from, name } => (from, beside(from, name)),
            Self::Move { paths, folder } => {
                // The outermost one takes the others along.
                let from = paths.iter().filter(|from| is_in(path, from));
                let from = from.min_by_key(|from| from.len())?;
                (
                    from,
                    within(folder, from.rsplit('/').next().unwrap_or(from)),
                )
            }
            _ => return None,
        };
        is_in(path, from).then(|| format!("{to}{}", &path[from.len()..]))
    }
}

/// What a change does to an item.
pub(crate) enum Fate {
    Stays,
    Gone,
    Renamed(String),
}

/// A change, for asking what it does to each path.
pub(crate) struct Fates<'a> {
    deleted: &'a [String],
    /// From where to where. None is inside another.
    renamed: Vec<(String, String)>,
}

impl Fates<'_> {
    pub(crate) fn of(&self, path: &str) -> Fate {
        if self.deleted.iter().any(|item| is_in(path, item)) {
            return Fate::Gone;
        }
        // Archives can have many items, and many can be moved. The folders of one are few.
        let ends = path.match_indices('/').map(|(end, _)| end);
        let new = ends.chain([path.len()]).find_map(|end| {
            let at = self
                .renamed
                .binary_search_by(|(from, _)| (**from).cmp(&path[..end]));
            at.ok().map(|at| &self.renamed[at])
        });
        match new {
            Some((from, to)) => Fate::Renamed(format!("{to}{}", &path[from.len()..])),
            None => Fate::Stays,
        }
    }
}

const CENTRAL: usize = 46;
const LOCAL: usize = 30;
const END: usize = 22;
const MAX32: u64 = u32::MAX as u64;
const UTF8: u16 = 1 << 11;
const WIDE_FIELD: u16 = 1;
/// A second copy of the name, which would contradict a new one.
const NAME_FIELD: u16 = 0x7075;
/// Finder keeps attributes here, under the name of the file they belong to.
const FINDER_FOLDER: &str = "__MACOSX/";

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()).into()
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn unusual() -> Error {
    Error::Unsupported("this ZIP file is built in an unusual way, so it can’t be changed".into())
}

/// One item in the archive's directory.
struct Record {
    /// Everything up to the name.
    head: [u8; CENTRAL],
    name: Vec<u8>,
    /// Without the field for large values.
    extra: Vec<u8>,
    comment: Vec<u8>,
    raw: u64,
    packed: u64,
    offset: u64,
    /// Where its data ends, at the latest.
    end: u64,
    /// The path as the rest of boomzip sees it.
    path: String,
}

struct Directory {
    /// What comes before the first item, such as a program that unpacks the rest.
    front: u64,
    records: Vec<Record>,
    comment: Vec<u8>,
}

/// Goes through the fields `(id, whole field)`.
fn fields(mut extra: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let head = extra.get(..4)?;
        let length = 4 + usize::from(u16_at(head, 2));
        let field = extra.get(..length)?;
        extra = &extra[length..];
        Some((u16_at(field, 0), field))
    })
}

fn without(extra: &[u8], id: u16) -> Vec<u8> {
    let kept = fields(extra).filter(|(field, _)| *field != id);
    kept.flat_map(|(_, field)| field).copied().collect()
}

impl Directory {
    fn read(archive: &Archive) -> Result<Self> {
        let source = &archive.source;
        let path = &archive.path;
        let length = source.length();
        let tail_start = length.saturating_sub((END + 0xffff + 20) as u64);
        let mut tail = vec![0; (length - tail_start) as usize];
        source.read_exact_at(&mut tail, tail_start).at(path)?;
        // The end record is the last one whose comment reaches exactly to the end.
        let end = (0..=tail.len().saturating_sub(END)).rev().find(|&at| {
            tail.len() >= at + END
                && tail[at..].starts_with(b"PK\x05\x06")
                && at + END + usize::from(u16_at(&tail, at + 20)) == tail.len()
        });
        let end = end.ok_or_else(unusual)?;
        let record = &tail[end..];
        let (mut count, mut size, mut start) = (
            u64::from(u16_at(record, 10)),
            u32_at(record, 12),
            u32_at(record, 16),
        );
        let mut directory_end = tail_start + end as u64;
        if let Some(locator) = end.checked_sub(20).map(|at| &tail[at..end])
            && locator.starts_with(b"PK\x06\x07")
        {
            let at = u64_at(locator, 8);
            let mut wide = [0; 56];
            source.read_exact_at(&mut wide, at).map_err(|_| unusual())?;
            if !wide.starts_with(b"PK\x06\x06") {
                return Err(unusual());
            }
            (count, size, start) = (u64_at(&wide, 32), u64_at(&wide, 40), u64_at(&wide, 48));
            directory_end = at;
        }
        // If something was put in front of the archive, its offsets may count from elsewhere.
        if start.checked_add(size) != Some(directory_end) {
            return Err(unusual());
        }

        let size = usize::try_from(size).map_err(|_| unusual())?;
        let mut bytes = vec![0; size];
        source.read_exact_at(&mut bytes, start).at(path)?;
        let mut records = Vec::new();
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let (record, length) = Record::parse(rest, archive.read_as()).ok_or_else(unusual)?;
            records.push(record);
            rest = &rest[length..];
        }
        if records.len() as u64 != count {
            return Err(unusual());
        }
        let mut order: Vec<_> = (0..records.len()).collect();
        order.sort_unstable_by_key(|&i| records[i].offset);
        let mut end = source.items_end().unwrap_or(start);
        for i in order.into_iter().rev() {
            let record = &mut records[i];
            record.end = end;
            if record.offset.saturating_add(LOCAL as u64) > end {
                return Err(unusual());
            }
            end = record.offset;
        }
        Ok(Self {
            // A split archive starts with a mark, which its new version gets again.
            front: if source.items_end().is_some() { 0 } else { end },
            records,
            comment: record[END..].to_vec(),
        })
    }
}

impl Record {
    /// Also returns the length.
    fn parse(bytes: &[u8], old: Names) -> Option<(Self, usize)> {
        let head: [u8; CENTRAL] = bytes.get(..CENTRAL)?.try_into().ok()?;
        if !head.starts_with(b"PK\x01\x02") {
            return None;
        }
        let [name, extra, comment] = [28, 30, 32].map(|at| usize::from(u16_at(&head, at)));
        let length = CENTRAL + name + extra + comment;
        let rest = bytes.get(CENTRAL..length)?;
        let (name, rest) = rest.split_at(name);
        let (extra, comment) = rest.split_at(extra);

        let [mut packed, mut raw, mut offset] = [20, 24, 42].map(|at| u32_at(&head, at));
        let large = fields(extra).find(|(id, _)| *id == WIDE_FIELD);
        let mut large = large.map_or(&[][..], |(_, field)| &field[4..]);
        for value in [&mut raw, &mut packed, &mut offset] {
            if *value == MAX32 {
                let (first, rest) = large.split_at_checked(8)?;
                *value = u64_at(first, 0);
                large = rest;
            }
        }
        let made_by_dos = matches!(head[5], 0 | 10);
        let own = fields(extra).find(|(id, _)| *id == NAME_FIELD);
        let own = unzip::own_name(name, own.map(|(_, field)| &field[4..]));
        let is_utf8 = u16_at(&head, 8) & UTF8 != 0;
        let path = unzip::decode_name(name, is_utf8, own, old, made_by_dos);
        let record = Self {
            head,
            name: name.to_vec(),
            extra: without(extra, WIDE_FIELD),
            comment: comment.to_vec(),
            raw,
            packed,
            offset,
            end: 0,
            path: name::clean(&path).ok()?,
        };
        Some((record, length))
    }

    fn rename(&mut self, name: Vec<u8>) {
        set_name_flag(&mut self.head[8..10], &name);
        self.extra = without(&self.extra, NAME_FIELD);
        self.name = name;
    }

    /// `disk` is the number of the part that `offset` counts in.
    fn write(&self, disk: u16, offset: u64, out: &mut Vec<u8>) -> io::Result<()> {
        let mut head = self.head;
        let mut put = |at: usize, value: u64| {
            head[at..at + 4].copy_from_slice(&(value.min(MAX32) as u32).to_le_bytes());
        };
        put(20, self.packed);
        put(24, self.raw);
        put(42, offset);
        let mut extra = wide_extra(&[self.raw, self.packed, offset]);
        if !extra.is_empty() {
            let version = u16_at(&head, 6).max(45);
            head[6..8].copy_from_slice(&version.to_le_bytes());
        }
        extra.extend_from_slice(&self.extra);
        for (at, length) in [(28, self.name.len()), (30, extra.len())] {
            let length = u16::try_from(length).map_err(|_| too_long())?;
            head[at..at + 2].copy_from_slice(&length.to_le_bytes());
        }
        head[34..36].copy_from_slice(&disk.to_le_bytes());
        for part in [&head[..], &self.name, &extra, &self.comment] {
            out.extend_from_slice(part);
        }
        Ok(())
    }
}

fn too_long() -> io::Error {
    io::Error::other("the name is too long for a ZIP file")
}

fn set_name_flag(flags: &mut [u8], name: &[u8]) {
    if !name.is_ascii() {
        let new = u16_at(flags, 0) | UTF8;
        flags.copy_from_slice(&new.to_le_bytes());
    }
}

/// Whether `path` is `item` or inside it.
fn is_in(path: &str, item: &str) -> bool {
    path.strip_prefix(item)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `a/b.txt` for `__MACOSX/a/._b.txt`, which has to share its fate.
fn owner(path: &str) -> Option<String> {
    let path = path.strip_prefix(FINDER_FOLDER)?;
    let (folder, name) = path.rsplit_once('/').map_or(("", path), |(f, n)| (f, n));
    let name = name.strip_prefix("._").unwrap_or(name);
    Some(if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    })
}

/// Where a path goes. `None` if it stays.
fn moved(path: &str, fates: &Fates) -> Option<String> {
    if let Some(owner) = owner(path) {
        let new = moved(&owner, fates)?;
        let has_mark = path.rsplit('/').next().is_some_and(|n| n.starts_with("._"));
        let (folder, name) = new.rsplit_once('/').map_or(("", &*new), |(f, n)| (f, n));
        let slash = if folder.is_empty() { "" } else { "/" };
        let mark = if has_mark { "._" } else { "" };
        return Some(format!("{FINDER_FOLDER}{folder}{slash}{mark}{name}"));
    }
    match fates.of(path) {
        Fate::Renamed(new) => Some(new),
        _ => None,
    }
}

/// The path of `name` in `folder`.
fn within(folder: &str, name: &str) -> String {
    match folder {
        "" => name.to_owned(),
        _ => format!("{folder}/{name}"),
    }
}

/// The path of `name` in the same folder as `path`.
fn beside(path: &str, name: &str) -> String {
    match path.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/{name}"),
        None => name.to_owned(),
    }
}

fn name_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("The name can’t be empty.")
    } else if name == "." || name == ".." {
        Some("This name has a special meaning.")
    } else if name.contains(['/', '\\', '\0']) || name.contains(char::is_control) {
        Some("The name can’t contain slashes or control characters.")
    } else if name.len() > 255 {
        Some("The name is too long.")
    } else {
        None
    }
}

impl Archive {
    /// Whether `change` can work.
    pub fn can_change(&self) -> bool {
        let has_items = matches!(self.format, Format::Zip | Format::SevenZip | Format::Tar(_));
        has_items
    }

    /// Why an item can't have this name, if it can't.
    pub fn rename_problem(&self, path: &str, name: &str) -> Option<String> {
        if let Some(problem) = name_problem(name) {
            return Some(problem.into());
        }
        let to = beside(path, name);
        let is_taken = |e: &Entry| !is_in(&e.path, path) && is_same_or_in(&e.path, &to);
        let is_taken = self.entries.iter().any(is_taken);
        is_taken.then(|| format!("“{name}” already exists here."))
    }

    /// Why a new folder can't have this name, if it can't.
    pub fn folder_problem(&self, folder: &str, name: &str) -> Option<String> {
        if let Some(problem) = name_problem(name) {
            return Some(problem.into());
        }
        let new = within(folder, name);
        let is_taken = self.entries.iter().any(|e| is_same_or_in(&e.path, &new));
        is_taken.then(|| format!("“{name}” already exists here."))
    }

    /// Why these items can't go into this folder, if they can't. Nothing has to move if they are
    /// there already.
    pub fn move_problem(&self, paths: &[String], folder: &str) -> Option<String> {
        self.moves(paths, folder).err()
    }

    /// From where to where, in order.
    fn moves(
        &self,
        paths: &[String],
        folder: &str,
    ) -> std::result::Result<Vec<(String, String)>, String> {
        let is_folder = |e: &Entry| match e.path == folder {
            true => e.kind == Kind::Folder,
            false => is_in(&e.path, folder),
        };
        if !folder.is_empty() && !self.entries.iter().any(is_folder) {
            return Err("That folder is not in this archive any more.".into());
        }
        let all: HashSet<&str> = paths.iter().map(|path| &**path).collect();
        let mut moves = Vec::new();
        let mut taken = HashSet::new();
        for path in &all {
            let mut above = path.match_indices('/').map(|(end, _)| &path[..end]);
            if above.any(|above| all.contains(above)) {
                continue;
            }
            let (from, name) = path.rsplit_once('/').unwrap_or(("", path));
            if from == folder {
                continue;
            }
            if is_in(folder, path) {
                return Err(format!("“{name}” can’t go into itself."));
            }
            if !taken.insert(name.to_lowercase()) {
                return Err(format!("Two of these items are called “{name}”."));
            }
            moves.push(((*path).to_owned(), within(folder, name)));
        }
        // What stays in the folder keeps its name.
        let there = self.entries.iter().filter_map(|e| match folder {
            "" => Some(&*e.path),
            _ => e.path.strip_prefix(folder)?.strip_prefix('/'),
        });
        let mut there = there.map(|path| path.split('/').next().unwrap_or(path));
        if let Some(name) = there.find(|name| taken.contains(&name.to_lowercase())) {
            return Err(format!("“{name}” already exists there."));
        }
        moves.sort_unstable();
        Ok(moves)
    }

    /// What a change renames, after checking that it can.
    fn renames(&self, change: &Change) -> Result<Vec<(String, String)>> {
        let renames = match change {
            Change::Rename { path, name } => match self.rename_problem(path, name) {
                Some(problem) => return Err(Error::Unsupported(problem)),
                None => vec![(path.clone(), beside(path, name))],
            },
            Change::Move { paths, folder } => {
                let moves = self.moves(paths, folder).map_err(Error::Unsupported)?;
                if moves.is_empty() {
                    let reason = "these items are in that folder already";
                    return Err(Error::Unsupported(reason.into()));
                }
                moves
            }
            _ => return Ok(Vec::new()),
        };
        let is_there = |path: &str| self.entries.iter().any(|e| is_in(&e.path, path));
        match renames.iter().all(|(from, _)| is_there(from)) {
            true => Ok(renames),
            false => Err(Error::Changed),
        }
    }

    /// The same file as it is now, with the same password.
    pub fn reopen(&self, progress: &Progress) -> Result<Self> {
        if let Some(names) = &self.names {
            progress.read_names_as(names.read_as);
        }
        Self::open(&self.path, self.password().as_ref(), progress)
    }

    /// Changes the archive file. This `Archive` still shows the old one, so open it again.
    /// Returns what the user should know, such as items that were left out.
    pub fn change(&self, change: &Change, progress: &Progress) -> Result<Vec<String>> {
        if !self.can_change() {
            let reason = "only ZIP, 7z and TAR files can be changed";
            return Err(Error::Unsupported(reason.into()));
        }
        // A link should lead to the new file, not be replaced by it.
        let real = |path: &Path| fs::canonicalize(path).at(path);
        let files = self.source.files().map(real).collect::<Result<Vec<_>>>()?;
        let path = &files[0];
        let folder = path.parent().unwrap_or(Path::new("/"));
        let before = fs::metadata(path).at(path)?;
        for file in &files {
            if fs::metadata(file).at(file)?.permissions().readonly() {
                return Err(Error::io(file, io::ErrorKind::PermissionDenied.into()));
            }
        }
        self.is_unchanged()?;

        let work = disk::work_path(folder);
        let result = self
            .with_memory(progress, || match self.format {
                Format::Zip => self.write_change(change, Directory::read(self)?, &work, progress),
                _ => self.repack(change, &work, progress),
            })
            .and_then(|notes| {
                let mark = disk::Quarantine::of(self.source.first(), path).at(path)?;
                let finish = |new: &Path| {
                    fs::set_permissions(new, before.permissions()).at(new)?;
                    mark.mark(&File::open(new).at(new)?, new).at(new)
                };
                if files.len() == 1 {
                    finish(&work)?;
                    progress.check()?;
                    self.is_unchanged()?;
                    fs::rename(&work, path).at(path)?;
                } else {
                    self.replace_parts(&work, &files, finish, progress)?;
                }
                Ok(notes)
            });
        if result.is_err() {
            let _ = fs::remove_file(&work);
        }
        result
    }

    /// Another app may have changed the file since it was opened.
    fn is_unchanged(&self) -> Result<()> {
        match self.source.is_unchanged()? {
            true => Ok(()),
            false => Err(Error::Changed),
        }
    }

    /// Cuts the new version into parts like the old ones, checks them and puts them in place.
    fn replace_parts(
        &self,
        work: &Path,
        old: &[PathBuf],
        finish: impl Fn(&Path) -> Result<()>,
        progress: &Progress,
    ) -> Result<()> {
        let last = &old[old.len() - 1];
        let folder = last.parent().unwrap_or(Path::new("/"));
        // The new parts get their final names in here.
        let inside = disk::work_path(folder);
        fs::create_dir(&inside).at(&inside)?;
        let size = self.source.part_size();
        let result = match self.source.items_end() {
            Some(_) => span_zip(work, last, &inside, size, progress),
            None => split::cut_again(work, &old[0], &inside, size, progress),
        };
        let result = result.and_then(|parts| {
            let quiet = Progress::new();
            if self.is_roomy() {
                quiet.allow_memory();
            }
            quiet.read_names_as(self.read_as());
            let is_right = if self.source.items_end().is_some() {
                let whole = Self::open(work, self.password().as_ref(), &quiet)?;
                let made = Self::open(&parts[parts.len() - 1], None, &quiet)?;
                let same = |(a, b): (&Entry, &Entry)| (&a.path, a.size) == (&b.path, b.size);
                whole.entries.len() == made.entries.len()
                    && whole.entries.iter().zip(&made.entries).all(same)
            } else {
                // Together, they are the file that was checked already.
                Source::open(&parts[0])?.length() == fs::metadata(work).at(work)?.len()
            };
            if !is_right {
                return Err(Error::damaged("the new parts are not what they should be"));
            }
            parts.iter().try_for_each(|part| finish(part))?;
            progress.check()?;
            self.is_unchanged()?;
            split::swap(old, &parts, folder)
        });
        disk::remove_tree(&inside);
        if result.is_ok() {
            let _ = fs::remove_file(work);
        }
        result
    }

    /// Writes the new version of an archive that can't be put together from its pieces.
    fn repack(&self, change: &Change, work: &Path, progress: &Progress) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        let mut new = Vec::new();
        let mut fates = Fates {
            deleted: &[],
            renamed: self.renames(change)?,
        };
        let blank;
        let mut options = Options {
            password: self.password(),
            hide_names: self.password().is_some() && seven::hides_names(&self.source),
            ..Options::default()
        };
        let updated: Vec<String>;
        match change {
            Change::Delete(paths) => fates.deleted = paths,
            Change::Update { files, level } => {
                options.level = *level;
                if !options.hide_names {
                    options.password = self.checked_password(progress)?;
                }
                new = self.updates(files, progress, &mut notes)?;
                updated = files.iter().map(|(path, _)| path.clone()).collect();
                fates.deleted = &updated;
            }
            Change::Rename { .. } | Change::Move { .. } => {}
            Change::NewFolder { folder, name } => {
                blank = Blank::new()?;
                new = self.new_folder(&blank, folder, name, progress)?;
            }
            Change::Add {
                inputs,
                folder,
                level,
                leave_out,
            } => {
                options.level = *level;
                if !options.hide_names {
                    options.password = self.checked_password(progress)?;
                }
                let me = fs::metadata(&self.path).at(&self.path)?;
                new = collect(
                    inputs,
                    Some((&self.path, &me)),
                    leave_out,
                    progress,
                    &mut notes,
                )?;
                self.place_new(&mut new, folder);
            }
        }
        let folder = work.parent().unwrap_or(Path::new("/"));
        disk::require_space(folder, self.source.length())?;
        let result = match (self.format, self.seven(), self.links()) {
            (_, Some(reader), _) => edit_seven::write(
                self, reader, &fates, new, &options, work, progress, &mut notes,
            ),
            (Format::Tar(packing), _, Some(links)) => {
                let job = edit_tar::Job {
                    archive: self,
                    links,
                    packing,
                    fates: &fates,
                    new: &new,
                    level: options.level,
                };
                edit_tar::write(&job, work, progress, &mut notes)
            }
            _ => unreachable!("can_change says so"),
        };
        // A compressor that was stopped has its own words for that.
        result.map_err(|error| progress.check().err().unwrap_or(error))?;
        Ok(notes)
    }

    fn write_change(
        &self,
        change: &Change,
        mut directory: Directory,
        work: &Path,
        progress: &Progress,
    ) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        let mut new = Vec::new();
        let mut options = Options::default();
        let mut renamed = HashSet::new();
        let blank;
        let remove = |directory: &mut Directory, paths: &[&String]| {
            directory.records.retain(|record| {
                let owner = owner(&record.path);
                let path = owner.as_ref().unwrap_or(&record.path);
                !paths.iter().any(|item| is_in(path, item))
            });
        };
        match change {
            Change::Delete(paths) => remove(&mut directory, &paths.iter().collect::<Vec<_>>()),
            Change::Update { files, level } => {
                options.level = *level;
                options.password = self.checked_password(progress)?;
                new = self.updates(files, progress, &mut notes)?;
                let paths: Vec<_> = files.iter().map(|(path, _)| path).collect();
                remove(&mut directory, &paths);
            }
            Change::NewFolder { folder, name } => {
                blank = Blank::new()?;
                new = self.new_folder(&blank, folder, name, progress)?;
            }
            Change::Rename { .. } | Change::Move { .. } => {
                let fates = Fates {
                    deleted: &[],
                    renamed: self.renames(change)?,
                };
                for (i, record) in directory.records.iter_mut().enumerate() {
                    if let Some(mut new) = moved(&record.path, &fates) {
                        if record.name.ends_with(b"/") {
                            new.push('/');
                        }
                        record.rename(new.into_bytes());
                        renamed.insert(i);
                    }
                }
                if renamed.is_empty() {
                    return Err(Error::Changed);
                }
            }
            Change::Add {
                inputs,
                folder,
                level,
                leave_out,
            } => {
                options.level = *level;
                options.password = self.checked_password(progress)?;
                // Adding the archive to itself could go on forever.
                let me = fs::metadata(&self.path).at(&self.path)?;
                let me = Some((&*self.path, &me));
                new = collect(inputs, me, leave_out, progress, &mut notes)?;
                self.place_new(&mut new, folder);
            }
        }

        let kept: u64 = directory.records.iter().map(|r| r.end - r.offset).sum();
        let added: u64 = new.iter().map(Input::size).sum();
        disk::require_space(work.parent().unwrap_or(Path::new("/")), kept)?;
        progress.begin(kept.saturating_add(added));

        let file = File::create_new(work).at(work)?;
        let mut out = BufWriter::with_capacity(1 << 18, file);
        let mut position = self.copy(0..directory.front, &mut out, work, progress)?;
        let mut central = Vec::new();
        let mut order: Vec<_> = (0..directory.records.len()).collect();
        order.sort_unstable_by_key(|&i| directory.records[i].offset);
        let mut offsets = vec![0; order.len()];
        for i in order {
            let record = &directory.records[i];
            offsets[i] = position;
            let mut from = record.offset;
            if renamed.contains(&i) {
                let (head, length) = self.renamed_head(record)?;
                out.write_all(&head).at(work)?;
                position += head.len() as u64;
                from += length;
            }
            position += self.copy(from..record.end, &mut out, work, progress)?;
        }
        for (record, offset) in directory.records.iter().zip(&offsets) {
            record.write(0, *offset, &mut central).at(work)?;
        }
        let count = directory.records.len() as u64;
        let mut zip = ZipWriter::go_on(out, position, central, count, directory.comment);
        make_zip::add(&mut zip, work, &new, &options, progress, &mut notes)?;
        let out = zip.finish().at(work)?;
        let file = out.into_inner().map_err(io::IntoInnerError::into_error);
        // The old archive is about to go, so the new one must really be on the disk.
        file.and_then(|file| file.sync_all()).at(work)?;

        let expected = directory.records.iter().map(|r| (&r.name[..], r.raw));
        let new = new.iter().map(|input| (&input.name[..], input.size()));
        self.check(work, expected, new, options.password.as_ref(), progress)?;
        Ok(notes)
    }

    fn copy(
        &self,
        range: std::ops::Range<u64>,
        out: &mut impl Write,
        work: &Path,
        progress: &Progress,
    ) -> Result<u64> {
        let length = range.end.saturating_sub(range.start);
        let mut reader = self.source.from(range.start).take(length);
        let mut buffer = vec![0; 1 << 18];
        let mut copied = 0;
        while copied < length {
            progress.check()?;
            let n = reader.read(&mut buffer).at(&self.path)?;
            if n == 0 {
                return Err(Error::Changed);
            }
            out.write_all(&buffer[..n]).at(work)?;
            copied += n as u64;
            progress.add(n as u64);
        }
        Ok(copied)
    }

    /// The start of an item's data with its new name, and how long the old start was.
    fn renamed_head(&self, record: &Record) -> Result<(Vec<u8>, u64)> {
        let mut head = [0; LOCAL];
        self.source
            .read_exact_at(&mut head, record.offset)
            .at(&self.path)?;
        if !head.starts_with(b"PK\x03\x04") {
            return Err(unusual());
        }
        let [name, extra] = [26, 28].map(|at| usize::from(u16_at(&head, at)));
        let length = (LOCAL + name + extra) as u64;
        if record.offset + length > record.end {
            return Err(unusual());
        }
        let mut old = vec![0; extra];
        self.source
            .read_exact_at(&mut old, record.offset + (LOCAL + name) as u64)
            .at(&self.path)?;
        // Some tools fill the rest of this area with zeros.
        let extra = if fields(&old).any(|(id, _)| id == NAME_FIELD) {
            without(&old, NAME_FIELD)
        } else {
            old
        };
        set_name_flag(&mut head[6..8], &record.name);
        for (at, length) in [(26, record.name.len()), (28, extra.len())] {
            let length = u16::try_from(length)
                .map_err(|_| too_long())
                .at(&self.path)?;
            head[at..at + 2].copy_from_slice(&length.to_le_bytes());
        }
        Ok(([&head[..], &record.name, &extra].concat(), length))
    }

    /// New items get the password of the others, after making sure that it is the right one.
    fn checked_password(&self, progress: &Progress) -> Result<Option<Password>> {
        let locked = self.entries.iter().filter(|e| e.locked);
        let Some(smallest) = locked.min_by_key(|e| e.size) else {
            return Ok(None);
        };
        match self.seven() {
            Some(reader) => {
                let is_it = |index| index == smallest.place.index();
                seven::test_some(self, reader, is_it, progress)?;
            }
            None => unzip::test_one(self, smallest, progress)?,
        }
        Ok(self.password())
    }

    /// The new contents of files that are in the archive, under their names there.
    fn updates(
        &self,
        files: &[(String, PathBuf)],
        progress: &Progress,
        notes: &mut Vec<String>,
    ) -> Result<Vec<Input>> {
        let mut new = Vec::new();
        for (path, file) in files {
            // What is there now has to be a file too, because it goes with everything in it.
            let is_file = |e: &Entry| e.path == *path && e.kind == Kind::File;
            let mut there = self.entries.iter().filter(|e| is_in(&e.path, path));
            if !there.all(is_file) || !fs::symlink_metadata(file).at(file)?.is_file() {
                return Err(Error::Changed);
            }
            for mut input in collect(&[file], None, &LeaveOut::default(), progress, notes)? {
                input.name = path.clone().into_bytes();
                new.push(input);
            }
        }
        Ok(new)
    }

    fn new_folder(
        &self,
        blank: &Blank,
        folder: &str,
        name: &str,
        progress: &Progress,
    ) -> Result<Vec<Input>> {
        if let Some(problem) = self.folder_problem(folder, name) {
            return Err(Error::Unsupported(problem));
        }
        let mut new = collect(
            &[&blank.0],
            None,
            &LeaveOut::default(),
            progress,
            &mut Vec::new(),
        )?;
        for input in &mut new {
            input.name = format!("{}/", within(folder, name)).into_bytes();
        }
        Ok(new)
    }

    /// Puts new items into `folder`, with names that nothing there has.
    fn place_new(&self, new: &mut [Input], folder: &str) {
        let folder = within(folder, "");
        let inside = |path: &str| {
            let rest = path.strip_prefix(&folder)?;
            Some(rest.split('/').next().unwrap_or(rest).to_lowercase())
        };
        let mut taken: HashSet<String> = self
            .entries
            .iter()
            .filter_map(|e| inside(&e.path))
            .collect();
        let top = |name: &[u8]| name.split(|b| *b == b'/').next().unwrap_or(name).to_vec();
        let mut names = std::collections::HashMap::new();
        for input in new {
            let old = top(&input.name);
            let new = names.entry(old.clone()).or_insert_with(|| {
                let old = String::from_utf8_lossy(&old).into_owned();
                let mut name = old.clone();
                let mut number = 2;
                while !taken.insert(name.to_lowercase()) {
                    name = name::numbered(&old, number);
                    number += 1;
                }
                name
            });
            let rest = &input.name[old.len()..];
            input.name = [folder.as_bytes(), new.as_bytes(), rest].concat();
        }
    }

    /// Opens the new archive and compares it with what it should be.
    fn check<'a>(
        &self,
        work: &Path,
        kept: impl Iterator<Item = (&'a [u8], u64)>,
        new: impl Iterator<Item = (&'a [u8], u64)>,
        password: Option<&Password>,
        progress: &Progress,
    ) -> Result<()> {
        let wrong = || Error::damaged("the new version is not what it should be. Nothing changed");
        let made = Archive::open(work, password, progress)?;
        let found = Directory::read(&made)?;
        let kept: Vec<_> = kept.collect();
        let new: Vec<_> = new.collect();
        if found.records.len() < kept.len() {
            return Err(wrong());
        }
        let (old_records, new_records) = found.records.split_at(kept.len());
        for (record, (name, raw)) in old_records.iter().zip(&kept) {
            let mut head = [0; LOCAL];
            made.source
                .read_exact_at(&mut head, record.offset)
                .at(work)?;
            if record.name != *name || record.raw != *raw || !head.starts_with(b"PK\x03\x04") {
                return Err(wrong());
            }
        }
        // Some new items have a hidden one with their tags.
        let hidden: HashSet<_> = new.iter().map(|(n, _)| attributes::companion(n)).collect();
        let is_hidden = |r: &&Record| hidden.contains(&r.name);
        let new_records: Vec<_> = new_records.iter().filter(|r| !is_hidden(r)).collect();
        let names: HashSet<_> = new.iter().map(|(name, _)| *name).collect();
        if new_records.len() != new.len()
            || new_records.iter().any(|r| !names.contains(&r.name[..]))
        {
            return Err(wrong());
        }
        let paths: HashSet<_> = new_records.iter().map(|r| &*r.path).collect();
        for entry in made.entries.iter().filter(|e| paths.contains(&*e.path)) {
            unzip::test_one(&made, entry, progress)?;
        }
        Ok(())
    }
}

/// An empty folder on the disk, which a new one in an archive gets its date and permissions from.
struct Blank(PathBuf);

impl Blank {
    fn new() -> Result<Self> {
        let path = disk::work_path(&std::env::temp_dir());
        fs::create_dir(&path).at(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Blank {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// Makes a split ZIP out of the finished one at `work`: `name.z01`, `name.z02` and so on, and
/// `name.zip` at the end. Positions count from the start of the part they are in, and no header
/// may be cut in two. Returns the parts in order.
fn span_zip(
    work: &Path,
    last: &Path,
    folder: &Path,
    size: u64,
    progress: &Progress,
) -> Result<Vec<PathBuf>> {
    let quiet = Progress::new();
    quiet.allow_memory();
    let whole = Archive::open(work, None, &quiet)?;
    let directory = Directory::read(&whole)?;
    let name = last.file_name().unwrap_or_default().to_string_lossy();
    let (stem, ending) = name.rsplit_once('.').unwrap_or((&name, "zip"));
    let z = &ending[..1];
    let mut parts = Parts::new(folder, size, |n| format!("{stem}.{z}{n:02}"));
    parts.write(b"PK\x07\x08")?;

    let mut order: Vec<_> = (0..directory.records.len()).collect();
    order.sort_unstable_by_key(|&i| directory.records[i].offset);
    let mut places = vec![(0, 0); order.len()];
    let mut buffer = vec![0; 1 << 18];
    for i in order {
        let record = &directory.records[i];
        let mut head = [0; LOCAL];
        whole
            .source
            .read_exact_at(&mut head, record.offset)
            .at(work)?;
        let head = LOCAL + usize::from(u16_at(&head, 26)) + usize::from(u16_at(&head, 28));
        parts.keep_together(head as u64)?;
        places[i] = parts.place()?;
        let mut data = whole
            .source
            .from(record.offset)
            .take(record.end - record.offset);
        loop {
            progress.check()?;
            match data.read(&mut buffer).at(work)? {
                0 => break,
                n => parts.write(&buffer[..n])?,
            }
        }
    }

    let mut central = Vec::new();
    let mut start = None;
    let mut length = 0;
    // How many items are listed in the last part.
    let (mut here, mut part) = (0u64, 0);
    for (record, (disk, offset)) in directory.records.iter().zip(places) {
        central.clear();
        record.write(disk, offset, &mut central).at(work)?;
        parts.keep_together(central.len() as u64)?;
        let place = parts.place()?;
        start.get_or_insert(place);
        if place.0 != part {
            (here, part) = (0, place.0);
        }
        here += 1;
        length += central.len() as u64;
        parts.write(&central)?;
    }
    let ending = END + 56 + 20 + directory.comment.len();
    parts.keep_together(ending as u64)?;
    let (disk, position) = parts.place()?;
    let (first_disk, start) = start.unwrap_or((disk, position));
    if disk != part {
        here = 0;
    }
    let count = directory.records.len() as u64;
    let mut end = Vec::new();
    if count >= 0xffff || length >= MAX32 || start >= MAX32 {
        end.extend_from_slice(b"PK\x06\x06");
        end.extend_from_slice(&44u64.to_le_bytes());
        end.extend_from_slice(&[45, 3, 45, 0]);
        for value in [disk, first_disk] {
            end.extend_from_slice(&u32::from(value).to_le_bytes());
        }
        for value in [here, count, length, start] {
            end.extend_from_slice(&value.to_le_bytes());
        }
        end.extend_from_slice(b"PK\x06\x07");
        end.extend_from_slice(&u32::from(disk).to_le_bytes());
        end.extend_from_slice(&position.to_le_bytes());
        end.extend_from_slice(&(u32::from(disk) + 1).to_le_bytes());
    }
    end.extend_from_slice(b"PK\x05\x06");
    for value in [
        disk,
        first_disk,
        here.min(0xffff) as u16,
        count.min(0xffff) as u16,
    ] {
        end.extend_from_slice(&value.to_le_bytes());
    }
    for value in [length, start] {
        end.extend_from_slice(&(value.min(MAX32) as u32).to_le_bytes());
    }
    end.extend_from_slice(&(directory.comment.len() as u16).to_le_bytes());
    end.extend_from_slice(&directory.comment);
    parts.write(&end)?;
    let mut all = parts.finish()?;
    // The last one is what people open.
    let from = all.pop().expect("there is always one");
    let to = folder.join(&*name);
    fs::rename(&from, &to).at(&to)?;
    all.push(to);
    Ok(all)
}

/// Like `is_in`, but for systems that see `A` and `a` as the same name.
fn is_same_or_in(path: &str, item: &str) -> bool {
    is_in(&path.to_lowercase(), &item.to_lowercase())
}
