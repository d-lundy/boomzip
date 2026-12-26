use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use crate::error::At;
use crate::extract::{Existing, Extracted, Output};
use crate::lock::Password;
use crate::packing::{MOST_MEMORY, Packing, wants_too_much};
use crate::source::{self, Shared, Source};
use crate::{
    Error, Names, Progress, Result, cab, deb, edit_tar, iso, name, rar, rpm, seven, tarball, unzip,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZip,
    Rar,
    Tar(Option<Packing>),
    /// One compressed file, without a name or folder list of its own.
    Packed(Packing),
    /// The image of a CD or DVD.
    Iso,
    /// The cabinets that Windows and its installers use.
    Cab,
    /// A package of Debian or Ubuntu.
    Deb,
    /// A package of Fedora, Red Hat or openSUSE.
    Rpm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Folder,
    File,
    Link,
}

/// One item in an archive.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Relative and safe: no leading `/`, no `..`, no trailing `/`.
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: Option<i64>,
    /// Unix permissions, if the archive has them.
    pub(crate) mode: Option<u32>,
    /// Its contents need a password.
    pub locked: bool,
    pub(crate) place: Place,
}

/// How to find an item's contents again.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Place {
    /// By reading everything and comparing paths.
    Path,
    Zip(unzip::Location),
    /// By its position in the archive's list.
    Index(usize),
}

impl Place {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Index(index) => index,
            _ => unreachable!("only formats that number their items ask"),
        }
    }
}

/// Some items in an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The path of the folder they are in, or empty for the top level.
    pub folder: String,
    /// Paths from that folder. Everything inside a selected folder is selected too.
    pub names: HashSet<String>,
}

impl Selection {
    /// Where a selected item goes, relative to the destination. `None` if it isn't selected.
    pub(crate) fn place<'a>(&self, path: &'a str) -> Option<&'a str> {
        let inside = if self.folder.is_empty() {
            path
        } else {
            path.strip_prefix(&self.folder)?.strip_prefix('/')?
        };
        let ends = inside.match_indices('/').map(|(end, _)| end);
        ends.chain([inside.len()])
            .any(|end| self.names.contains(&inside[..end]))
            .then_some(inside)
    }
}

pub(crate) fn place<'a>(selection: Option<&Selection>, path: &'a str) -> Option<&'a str> {
    match selection {
        _ if path.is_empty() => None,
        None => Some(path),
        Some(selection) => selection.place(path),
    }
}

/// Names in a ZIP file that aren't UTF-8. Nothing says how they are written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldNames {
    pub read_as: Names,
    /// A few of them, to show what another choice makes of them.
    samples: Vec<Vec<u8>>,
}

impl OldNames {
    pub(crate) fn new(read_as: Names, all: &[Vec<u8>]) -> Self {
        let mut samples: Vec<Vec<u8>> = Vec::new();
        for name in all {
            let mut parts = name.split(|b| *b == b'/').filter(|part| !part.is_ascii());
            let part = parts.next_back().unwrap_or_default();
            if samples.len() < 3 && !samples.iter().any(|s| s == part) {
                samples.push(part.to_vec());
            }
        }
        Self { read_as, samples }
    }

    /// What a few names look like if they are read as `names`.
    pub fn samples(&self, names: Names) -> Vec<String> {
        self.samples.iter().map(|s| names.decode(s)).collect()
    }
}

enum Reader {
    /// With Finder's hidden items.
    Zip(unzip::Reader, Vec<Entry>),
    Seven(Box<seven::Reader>),
    Tar(edit_tar::Links),
    Iso(iso::Reader),
    Cab(cab::Reader),
    Deb(Vec<tarball::Part>),
    Rpm(Box<rpm::Reader>),
    Other,
}

/// An open archive. It keeps the file open, so replacing the file on disk doesn't affect it.
/// Only RAR files are opened again to read them, and then compared to the list.
pub struct Archive {
    pub path: PathBuf,
    pub format: Format,
    pub entries: Vec<Entry>,
    /// How its old names were read. `None` if it has none, or isn't a ZIP file.
    pub names: Option<OldNames>,
    pub(crate) source: Shared,
    reader: Reader,
    password: Mutex<Option<Password>>,
    is_roomy: AtomicBool,
}

impl Archive {
    /// Recognises the format by its contents and lists what is inside.
    ///
    /// Some archives hide even their list. They need a password here, and others when extracting.
    pub fn open(path: &Path, password: Option<&Password>, progress: &Progress) -> Result<Self> {
        Self::read(path, password, progress).map_err(|e| about_memory(e, progress))
    }

    fn read(path: &Path, password: Option<&Password>, progress: &Progress) -> Result<Self> {
        let path = &source::first_part(path);
        let mut source = Source::open(path)?;
        let format = detect(&source, path, progress.most_memory())?;
        let mut reader = Reader::Other;
        let entries = match format {
            Some(Format::SevenZip) => {
                let (seven, entries) = seven::open(&source, path, password)?;
                reader = Reader::Seven(Box::new(seven));
                entries
            }
            Some(Format::Rar) => rar::list(path, password, progress)?,
            Some(Format::Tar(packing)) => {
                let parts = tarball::whole(&source, packing);
                let (entries, links) = tarball::list(&source, path, &parts, progress)?;
                reader = Reader::Tar(links);
                entries
            }
            Some(Format::Packed(packing)) => {
                tarball::list_packed(&source, path, packing, progress)?
            }
            Some(Format::Iso) => {
                let (iso, entries) = iso::open(&source, path, progress)?;
                reader = Reader::Iso(iso);
                entries
            }
            Some(Format::Cab) => {
                let (cab, entries) = cab::open(&source, path, progress)?;
                reader = Reader::Cab(cab);
                entries
            }
            Some(Format::Deb) => {
                let parts = deb::parts(&source, path)?;
                let (entries, _) = tarball::list(&source, path, &parts, progress)?;
                reader = Reader::Deb(parts);
                entries
            }
            Some(Format::Rpm) => {
                let (rpm, entries) = rpm::open(&source, path)?;
                reader = Reader::Rpm(Box::new(rpm));
                entries
            }
            Some(Format::Zip) | None => {
                if let Some(joined) = source::join_split_zip(&source, path)? {
                    source = joined;
                }
                let shared = Arc::new(source);
                let zip = unzip::open(&shared, path, progress)?;
                return Ok(Self {
                    path: path.clone(),
                    format: Format::Zip,
                    entries: zip.entries,
                    names: zip.names,
                    source: shared,
                    reader: Reader::Zip(zip.reader, zip.extras),
                    password: Mutex::new(password.cloned()),
                    is_roomy: AtomicBool::new(progress.is_roomy()),
                });
            }
        };
        Ok(Self {
            path: path.clone(),
            format: format.expect("handled above"),
            entries,
            names: None,
            source: Arc::new(source),
            reader,
            password: Mutex::new(password.cloned()),
            is_roomy: AtomicBool::new(progress.is_roomy()),
        })
    }

    /// Uses this password from now on. It is checked when something is read.
    pub fn unlock(&self, password: Password) {
        *self.password.lock().unwrap() = Some(password);
    }

    /// Everything done with this archive from now on may use as much memory as the computer has.
    pub fn allow_memory(&self) {
        self.is_roomy.store(true, Relaxed);
    }

    /// Does `work` with the memory that is allowed for this archive.
    pub(crate) fn with_memory<T>(
        &self,
        progress: &Progress,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        if self.is_roomy.load(Relaxed) {
            progress.allow_memory();
        }
        // The new version of an archive must not be read in another way.
        if let Some(names) = &self.names {
            progress.read_names_as(names.read_as);
        }
        work().map_err(|error| about_memory(error, progress))
    }

    pub fn password(&self) -> Option<Password> {
        self.password.lock().unwrap().clone()
    }

    /// Extracts into `folder`. If something is there already, `existing` says what to do.
    ///
    /// A single item goes straight into `folder`. Several get a folder named after the archive.
    /// They appear only when complete. On an error or when cancelled, nothing is left.
    pub fn extract(
        &self,
        folder: &Path,
        selection: Option<&Selection>,
        existing: Existing,
        progress: &Progress,
    ) -> Result<Extracted> {
        if let Existing::Fail = existing
            && let Some(there) = self.in_the_way(folder, selection)
        {
            // It would come out at the end as well, but nobody wants to wait for that.
            return Err(Error::Exists(there));
        }
        self.with_memory(progress, || {
            let mut output = Output::new(folder, self.source.first(), &self.path)?;
            self.fill(&mut output, selection, progress)?;
            progress.check()?;
            output.finish(&self.wrapper_name(), existing, &self.path)
        })
    }

    /// The name of the archive without its ending, which the folder for several items gets.
    pub fn wrapper_name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        name::without_extension(&name).to_owned()
    }

    /// What is already where the result would go.
    fn in_the_way(&self, folder: &Path, selection: Option<&Selection>) -> Option<PathBuf> {
        let places = self
            .entries
            .iter()
            .filter_map(|e| place(selection, &e.path));
        let mut tops = places.map(|at| at.split('/').next().unwrap_or(at));
        let first = tops.next()?;
        let there = match tops.all(|top| top == first) {
            true => folder.join(first),
            false => folder.join(self.wrapper_name()),
        };
        std::fs::symlink_metadata(&there).is_ok().then_some(there)
    }

    fn fill(
        &self,
        out: &mut Output,
        selection: Option<&Selection>,
        progress: &Progress,
    ) -> Result<()> {
        match (&self.reader, self.format) {
            (Reader::Zip(zip, extras), _) => {
                unzip::extract(self, zip, extras, selection, out, progress)
            }
            (Reader::Seven(seven), _) => seven::extract(self, seven, selection, out, progress),
            (Reader::Iso(iso), _) => iso::extract(self, iso, selection, out, progress),
            (Reader::Cab(cab), _) => cab::extract(self, cab, selection, out, progress),
            (Reader::Deb(parts), _) => tarball::extract(self, parts, selection, out, progress),
            (Reader::Rpm(rpm), _) => rpm::extract(self, rpm, selection, out, progress),
            (_, Format::Rar) => rar::extract(self, selection, out, progress),
            (_, Format::Packed(packing)) => {
                tarball::extract_packed(self, packing, selection, out, progress)
            }
            (_, Format::Tar(packing)) => {
                let parts = tarball::whole(&self.source, packing);
                tarball::extract(self, &parts, selection, out, progress)
            }
            (_, _) => {
                unreachable!("they have a reader")
            }
        }
    }

    /// Whether reading a file can mean unpacking others that come before it.
    pub fn is_solid(&self) -> bool {
        match (&self.reader, self.format) {
            (Reader::Seven(seven), _) => {
                let files = seven.files.iter().filter(|file| file.has_stream);
                files.count() > seven.blocks.len()
            }
            (_, Format::Zip | Format::Iso | Format::Packed(_) | Format::Tar(None)) => false,
            _ => true,
        }
    }

    pub(crate) fn zip(&self) -> Option<&unzip::Reader> {
        match &self.reader {
            Reader::Zip(zip, _) => Some(zip),
            _ => None,
        }
    }

    pub(crate) fn seven(&self) -> Option<&seven::Reader> {
        match &self.reader {
            Reader::Seven(seven) => Some(seven),
            _ => None,
        }
    }

    pub(crate) fn links(&self) -> Option<&edit_tar::Links> {
        match &self.reader {
            Reader::Tar(links) => Some(links),
            _ => None,
        }
    }

    pub(crate) fn read_as(&self) -> Names {
        self.names
            .as_ref()
            .map_or(Names::Dos, |names| names.read_as)
    }

    pub(crate) fn is_roomy(&self) -> bool {
        self.is_roomy.load(Relaxed)
    }

    /// Like `test`, but goes on after a problem as far as the format allows.
    pub fn find_damage(&self, progress: &Progress) -> Result<Damage> {
        self.with_memory(progress, || self.look_for_damage(progress))
    }

    fn look_for_damage(&self, progress: &Progress) -> Result<Damage> {
        let files = || self.entries.iter().filter(|e| e.kind != Kind::Folder);
        let (items, good) = match (&self.reader, self.format) {
            (Reader::Zip(zip, _), _) => {
                let items = unzip::damaged(self, zip, progress)?;
                return Ok(Damage { items, unknown: 0 });
            }
            (Reader::Iso(iso), _) => {
                let items = iso::damaged(self, iso, progress)?;
                return Ok(Damage { items, unknown: 0 });
            }
            (Reader::Cab(cab), _) => {
                let items = cab::damaged(self, cab, progress)?;
                return Ok(Damage { items, unknown: 0 });
            }
            (Reader::Deb(parts), _) => tarball::damaged(self, parts, progress)?,
            (Reader::Rpm(rpm), _) => rpm::damaged(self, rpm, progress)?,
            (Reader::Seven(seven), _) => seven::damaged(self, seven, progress)?,
            (_, Format::Rar) => rar::damaged(self, progress)?,
            (_, Format::Tar(packing)) => {
                tarball::damaged(self, &tarball::whole(&self.source, packing), progress)?
            }
            _ => match self.test(progress) {
                Ok(()) => return Ok(Damage::default()),
                Err(Error::Damaged(_)) => (files().map(|e| e.path.clone()).collect(), 0),
                Err(error) => return Err(error),
            },
        };
        let unknown = files().count().saturating_sub(items.len() + good);
        Ok(Damage { items, unknown })
    }

    /// Reads everything and checks it against the checksums, without writing anything.
    pub fn test(&self, progress: &Progress) -> Result<()> {
        self.with_memory(progress, || match (&self.reader, self.format) {
            (Reader::Zip(zip, _), _) => unzip::test(self, zip, progress),
            (Reader::Seven(seven), _) => seven::test(self, seven, progress),
            (Reader::Iso(iso), _) => iso::test(self, iso, progress),
            (Reader::Cab(cab), _) => cab::test(self, cab, progress),
            (Reader::Deb(parts), _) => tarball::test(self, parts, progress),
            (Reader::Rpm(rpm), _) => rpm::test(self, rpm, progress),
            (_, Format::Rar) => rar::test(self, progress),
            (_, Format::Packed(packing)) => {
                tarball::list_packed(&self.source, &self.path, packing, progress).map(drop)
            }
            (_, Format::Tar(packing)) => {
                tarball::test(self, &tarball::whole(&self.source, packing), progress)
            }
            (_, _) => {
                unreachable!("they have a reader")
            }
        })
    }
}

/// More memory than the computer has is not worth asking about.
fn about_memory(error: Error, progress: &Progress) -> Error {
    match error {
        Error::TooMuchMemory if progress.is_roomy() => Error::NotEnoughMemory,
        other => other,
    }
}

/// What `Archive::find_damage` found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Damage {
    /// Paths of the items that can't be read.
    pub items: Vec<String>,
    /// How many more may be damaged, because nothing after a problem could be read.
    pub unknown: usize,
}

/// `None` means it may still be a ZIP file, which can start with anything.
fn detect(source: &Source, path: &Path, most_memory: u64) -> Result<Option<Format>> {
    let mut start = vec![0; tarball::BLOCK];
    let mut length = 0;
    while length < start.len() {
        match source
            .read_at(&mut start[length..], length as u64)
            .at(path)?
        {
            0 => break,
            n => length += n,
        }
    }
    start.truncate(length);
    if matches!(&start[..], [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..]) {
        return Ok(Some(Format::Zip));
    }
    if seven::is_start(&start) {
        return Ok(Some(Format::SevenZip));
    }
    if rar::is_start(&start) {
        return Ok(Some(Format::Rar));
    }
    if cab::is_start(&start) {
        return Ok(Some(Format::Cab));
    }
    if deb::is_start(&start) {
        return Ok(Some(Format::Deb));
    }
    if rpm::is_start(&start) {
        return Ok(Some(Format::Rpm));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    let name = name
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches('.');
    // A disc can start with anything as well, but has a mark further on.
    let tar = tarball::detect(source, &start, name, most_memory);
    Ok(tar.or_else(|| iso::is_disc(source).then_some(Format::Iso)))
}

/// A quick look at the first bytes, to tell an archive from a file to compress.
pub fn looks_like_archive(path: &Path) -> bool {
    source::is_later_part(path)
        || Source::open(path)
            .is_ok_and(|source| matches!(detect(&source, path, MOST_MEMORY), Ok(Some(_))))
}

/// Problems reading an archive are the archive's fault, unless the disk says otherwise.
pub(crate) fn reading(path: &Path, what: &str, error: io::Error) -> Error {
    match cause(&error) {
        Some(Cause::Cancelled) => Error::Cancelled,
        Some(Cause::System(code)) => Error::io(path, io::Error::from_raw_os_error(code)),
        None if wants_too_much(&error) => Error::TooMuchMemory,
        None => Error::damaged(what),
    }
}

enum Cause {
    Cancelled,
    System(i32),
}

/// Libraries wrap errors in their own. This finds the one that matters.
fn cause(error: &io::Error) -> Option<Cause> {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = next {
        if let Some(Error::Cancelled) = error.downcast_ref() {
            return Some(Cause::Cancelled);
        }
        next = match error.downcast_ref::<io::Error>() {
            Some(io) => match io.raw_os_error() {
                Some(code) => return Some(Cause::System(code)),
                None => io.get_ref().map(|e| e as _),
            },
            None => error.source(),
        };
    }
    None
}
