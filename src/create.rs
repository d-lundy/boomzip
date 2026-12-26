//! Makes archives. This decides what goes in; one module for each format writes it.

use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::error::At;
use crate::lock::Password;
use crate::make_tar::Inside;
use crate::name::numbered;
use crate::packing::Packing;
use crate::{Error, Progress, Result, disk, make_seven, make_tar, make_zip, split, sys};

pub(crate) const CHUNK: u64 = 1 << 20;

/// The kinds of archive boomzip makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MakeFormat {
    #[default]
    Zip,
    SevenZip,
    TarGz,
    TarXz,
    TarZst,
    TarBz2,
    Tar,
    /// This one and the ones below hold a single file and nothing about it but its date.
    Gz,
    Xz,
    Zst,
    Bz2,
}

impl MakeFormat {
    /// Those that hold any number of files and folders.
    pub const ALL: [Self; 7] = [
        Self::Zip,
        Self::SevenZip,
        Self::TarGz,
        Self::TarXz,
        Self::TarZst,
        Self::TarBz2,
        Self::Tar,
    ];

    /// Those for a single file.
    pub const SINGLE: [Self; 4] = [Self::Gz, Self::Xz, Self::Zst, Self::Bz2];

    pub fn ending(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::SevenZip => ".7z",
            Self::TarGz => ".tar.gz",
            Self::TarXz => ".tar.xz",
            Self::TarZst => ".tar.zst",
            Self::TarBz2 => ".tar.bz2",
            Self::Tar => ".tar",
            Self::Gz => ".gz",
            Self::Xz => ".xz",
            Self::Zst => ".zst",
            Self::Bz2 => ".bz2",
        }
    }

    /// The format a file name asks for.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_lowercase();
        let short = [
            (".tgz", Self::TarGz),
            (".txz", Self::TarXz),
            (".tzst", Self::TarZst),
            (".tbz2", Self::TarBz2),
            (".tbz", Self::TarBz2),
        ];
        // `.tar.gz` has to come before `.gz`.
        let long = Self::ALL.into_iter().chain(Self::SINGLE);
        let long = long.map(|format| (format.ending(), format));
        let mut all = long.chain(short);
        all.find(|(ending, _)| name.ends_with(ending))
            .map(|(_, format)| format)
    }

    pub fn is_single(self) -> bool {
        Self::SINGLE.contains(&self)
    }

    pub fn can_have_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip)
    }

    pub fn can_hide_names(self) -> bool {
        self == Self::SevenZip
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Level {
    Fast,
    #[default]
    Normal,
    Best,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub format: MakeFormat,
    pub level: Level,
    /// Only for formats that can have one.
    pub password: Option<Password>,
    /// Encrypts the names as well. Only for formats that can.
    pub hide_names: bool,
    pub leave_out: LeaveOut,
    pub if_exists: IfExists,
    /// Cuts the archive into files of at most this many bytes. They never replace anything.
    pub split: Option<u64>,
}

/// What to leave out of the folders that are compressed. What was chosen itself always stays.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LeaveOut {
    /// Folders that tools create again, such as `node_modules`.
    pub junk: bool,
    /// Names, where `*` stands for anything and `?` for one character. Case doesn't matter.
    pub names: Vec<String>,
}

impl LeaveOut {
    /// The names in a text such as `*.log, temp`.
    pub fn names_in(text: &str) -> Vec<String> {
        let names = text
            .split(',')
            .map(|name| name.trim().trim_end_matches('/'));
        let names = names.filter(|name| !name.is_empty());
        names.map(str::to_owned).collect()
    }

    fn has(&self, name: &std::ffi::OsStr) -> bool {
        if self.junk && is_junk(name) {
            return true;
        }
        if self.names.is_empty() {
            return false;
        }
        let name: Vec<char> = name.to_string_lossy().to_lowercase().chars().collect();
        let mut patterns = self.names.iter().map(|pattern| pattern.to_lowercase());
        patterns.any(|pattern| fits(&pattern.chars().collect::<Vec<_>>(), &name))
    }
}

/// Goes back only to the last `*`, so a long name with many of them doesn't take forever.
fn fits(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(c) if *c == '?' || *c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match &mut star {
                Some((at, taken)) => {
                    *taken += 1;
                    (p, n) = (*at + 1, *taken);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum IfExists {
    #[default]
    Fail,
    Replace,
    /// Adds a number to the new name.
    Number,
}

#[derive(Debug)]
pub struct Created {
    pub path: PathBuf,
    /// Things the user should know, such as items that were left out.
    pub notes: Vec<String>,
}

pub(crate) enum What {
    Folder,
    File { size: u64 },
    Link { target: Vec<u8> },
}

pub(crate) struct Source {
    pub path: PathBuf,
    /// The name in the archive. Ends with `/` for a folder.
    pub name: Vec<u8>,
    pub mode: u32,
    pub modified: i64,
    pub owner: (u32, u32),
    pub what: What,
}

impl Source {
    fn is_file(&self) -> bool {
        matches!(self.what, What::File { .. })
    }

    pub(crate) fn chunks(&self) -> u64 {
        match self.what {
            What::File { size } => size.div_ceil(CHUNK).max(1),
            _ => 0,
        }
    }

    pub(crate) fn size(&self) -> u64 {
        match self.what {
            What::File { size } => size,
            _ => 0,
        }
    }

    /// Whether the open file is no longer the one that was listed.
    pub(crate) fn changed(&self, file: &File) -> io::Result<bool> {
        let meta = file.metadata()?;
        Ok(meta.len() != self.size() || sys::modified(&meta) != self.modified)
    }

    pub(crate) fn note_attributes(&self, notes: &mut Vec<String>) {
        notes.push(format!(
            "The tags and attributes of “{}” were left out: they are too large.",
            self.path.display()
        ));
    }

    pub(crate) fn note_change(&self, notes: &mut Vec<String>) {
        notes.push(format!(
            "“{}” changed while it was being compressed.",
            self.path.display()
        ));
    }
}

/// Reads one file for a writer that takes readers. It opens the file when it is needed and
/// returns exactly as many bytes as were listed, with zeros for what is missing.
pub(crate) struct Contents<'a> {
    source: &'a Source,
    progress: &'a Progress,
    /// Problems go here, because the writer would hide which file they belong to.
    troubles: &'a Troubles,
    file: Option<File>,
    left: u64,
    /// Whether reading is what the progress shows. Otherwise, the compressor counts.
    counts: bool,
}

#[derive(Default)]
pub(crate) struct Troubles {
    pub failure: Mutex<Option<Error>>,
    pub notes: Mutex<Vec<String>>,
}

impl Troubles {
    /// The real reason a writer failed, or its own words for it.
    pub(crate) fn explain(&self, work: &Path, error: io::Error) -> Error {
        let failure = self.failure.lock().unwrap().take();
        failure.unwrap_or_else(|| Error::io(work, error))
    }
}

impl<'a> Contents<'a> {
    pub(crate) fn new(source: &'a Source, progress: &'a Progress, troubles: &'a Troubles) -> Self {
        Self {
            source,
            progress,
            troubles,
            file: None,
            left: source.size(),
            counts: true,
        }
    }

    /// For a compressor that reads far ahead, and counts what it has done by itself.
    pub(crate) fn uncounted(self) -> Self {
        Self {
            counts: false,
            ..self
        }
    }

    fn try_read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.progress.check()?;
        let path = &self.source.path;
        if self.left == 0 || buffer.is_empty() {
            return Ok(0);
        }
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(sys::open_read_no_link(path).at(path)?),
        };
        let most = buffer
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let mut n = file.read(&mut buffer[..most]).at(path)?;
        let cut_off = n == 0;
        if cut_off {
            buffer[..most].fill(0);
            n = most;
        }
        self.left -= n as u64;
        if self.counts {
            self.progress.add(n as u64);
        }
        if self.left == 0 {
            if cut_off || self.source.changed(file).at(path)? {
                self.source
                    .note_change(&mut self.troubles.notes.lock().unwrap());
            }
            self.file = None;
        }
        Ok(n)
    }
}

impl Read for Contents<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.try_read(buffer).map_err(|error| {
            self.troubles.failure.lock().unwrap().get_or_insert(error);
            io::Error::other("stopped")
        })
    }
}

/// Compresses `inputs` into a new archive at `output`.
///
/// The file appears only when it is complete. On an error or when cancelled, nothing is left.
pub fn create(
    output: &Path,
    inputs: &[impl AsRef<Path>],
    options: &Options,
    progress: &Progress,
) -> Result<Created> {
    let folder = match output.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Path::new("."),
        Some(parent) => parent,
        None => return Err(Error::io(output, io::ErrorKind::InvalidInput.into())),
    };
    let existing = match options.if_exists {
        IfExists::Number => None,
        _ => fs::symlink_metadata(output).ok(),
    };
    if let Some(existing) = &existing {
        if options.if_exists == IfExists::Fail {
            return Err(Error::io(output, io::ErrorKind::AlreadyExists.into()));
        }
        if existing.is_dir() {
            return Err(Error::io(output, io::ErrorKind::IsADirectory.into()));
        }
    }

    let mut notes = Vec::new();
    let sources = collect(
        inputs,
        existing.as_ref().map(|m| (output, m)),
        &options.leave_out,
        progress,
        &mut notes,
    )?;
    if options.format.is_single() && !matches!(&sources[..], [only] if only.is_file()) {
        return Err(Error::OnlyOneFile);
    }
    progress.begin(sources.iter().map(Source::size).sum());

    let work = disk::work_path(folder);
    let result = write(&work, sources, options, progress, &mut notes);
    // A compressor that was stopped has its own words for that.
    let result = result.map_err(|error| progress.check().err().unwrap_or(error));
    let result = result.and_then(|()| {
        progress.check()?;
        if let Some(size) = options.split
            && fs::metadata(&work).at(&work)?.len() > size.max(split::SMALLEST_PART)
        {
            return split::place(&work, output, size, progress);
        }
        match options.if_exists {
            IfExists::Fail => disk::rename_new(&work, output).at(output)?,
            IfExists::Replace => fs::rename(&work, output).at(output)?,
            IfExists::Number => {
                let name = output.file_name().unwrap_or_default().to_string_lossy();
                return disk::move_into(&work, folder, &name);
            }
        }
        Ok(output.to_path_buf())
    });
    match result {
        Ok(path) => Ok(Created { path, notes }),
        Err(error) => {
            let _ = fs::remove_file(&work);
            Err(error)
        }
    }
}

fn write(
    work: &Path,
    sources: Vec<Source>,
    options: &Options,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let file = File::create_new(work).at(work)?;
    let packed = |packing, what, notes: &mut Vec<String>| {
        make_tar::write(work, &file, packing, what, options.level, progress, notes)
    };
    match options.format {
        MakeFormat::Zip => make_zip::write(work, file, &sources, options, progress, notes),
        MakeFormat::SevenZip => make_seven::write(work, file, sources, options, progress, notes),
        MakeFormat::TarGz => packed(Some(Packing::Gz), Inside::Tar(&sources), notes),
        MakeFormat::TarXz => packed(Some(Packing::Xz), Inside::Tar(&sources), notes),
        MakeFormat::TarZst => packed(Some(Packing::Zst), Inside::Tar(&sources), notes),
        MakeFormat::TarBz2 => packed(Some(Packing::Bz2), Inside::Tar(&sources), notes),
        MakeFormat::Tar => packed(None, Inside::Tar(&sources), notes),
        MakeFormat::Gz => packed(Some(Packing::Gz), Inside::File(&sources[0]), notes),
        MakeFormat::Xz => packed(Some(Packing::Xz), Inside::File(&sources[0]), notes),
        MakeFormat::Zst => packed(Some(Packing::Zst), Inside::File(&sources[0]), notes),
        MakeFormat::Bz2 => packed(Some(Packing::Bz2), Inside::File(&sources[0]), notes),
    }
}

/// Things that tools make again or that only matter on one computer.
fn is_junk(name: &std::ffi::OsStr) -> bool {
    const JUNK: [&str; 9] = [
        ".git",
        ".svn",
        ".hg",
        "node_modules",
        "__pycache__",
        ".pytest_cache",
        ".mypy_cache",
        "Thumbs.db",
        "desktop.ini",
    ];
    JUNK.iter().any(|junk| name == *junk)
}

/// Lists everything to add, folders before their contents.
pub(crate) fn collect(
    inputs: &[impl AsRef<Path>],
    output: Option<(&Path, &Metadata)>,
    leave_out: &LeaveOut,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<Vec<Source>> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    let mut left_out: Option<(String, usize)> = None;
    let output = output.and_then(|(path, meta)| sys::file_id(path, meta));

    for input in inputs {
        let mut path = input.as_ref().to_path_buf();
        // `.` and `..` have no name of their own.
        if path.file_name().is_none() {
            path = fs::canonicalize(&path).at(&path)?;
        }
        let Some(name) = path.file_name() else {
            return Err(Error::io(&path, io::ErrorKind::InvalidInput.into()));
        };
        let name = name.to_string_lossy().into_owned();
        // `folder/` must not follow a link named `folder`, nor list it twice.
        let path = path.with_file_name(path.file_name().expect("checked above"));
        let id = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => fs::canonicalize(p).at(&path)?,
            _ => fs::canonicalize(".").at(&path)?,
        };
        if !seen.insert(id.join(&name)) {
            continue;
        }
        // Files from different folders can have the same name. macOS ignores upper and lower case.
        let mut unique = name.clone();
        let mut number = 2;
        while !names.insert(unique.to_lowercase()) {
            unique = numbered(&name, number);
            number += 1;
        }

        let mut waiting = vec![(path, unique.into_bytes())];
        while let Some((path, name)) = waiting.pop() {
            progress.check()?;
            let meta = fs::symlink_metadata(&path).at(&path)?;
            let kind = meta.file_type();
            let (name, what) = if kind.is_dir() {
                let mut children = Vec::new();
                for child in fs::read_dir(&path).at(&path)? {
                    let child = child.at(&path)?.file_name();
                    if leave_out.has(&child) {
                        let name = || (child.to_string_lossy().into_owned(), 0);
                        left_out.get_or_insert_with(name).1 += 1;
                        continue;
                    }
                    // Finder's window settings mean nothing on another computer.
                    if child != ".DS_Store" {
                        children.push(child);
                    }
                }
                children.sort_unstable_by(|a, b| b.cmp(a));
                let folder = [&name, b"/".as_slice()].concat();
                for child in children {
                    let child_name = [folder.as_slice(), &sys::to_archive(&child)].concat();
                    waiting.push((path.join(child), child_name));
                }
                (folder, What::Folder)
            } else if kind.is_file() {
                if output.is_some() && output == sys::file_id(&path, &meta) {
                    continue;
                }
                (name, What::File { size: meta.len() })
            } else if kind.is_symlink() {
                let target = fs::read_link(&path).at(&path)?;
                let target = sys::to_archive(target.as_os_str());
                (name, What::Link { target })
            } else {
                notes.push(format!(
                    "“{}” was left out: it is not a file or folder.",
                    path.display()
                ));
                continue;
            };
            sources.push(Source {
                path,
                name,
                mode: sys::mode(&meta),
                modified: sys::modified(&meta),
                owner: sys::owner(&meta),
                what,
            });
        }
    }
    match left_out {
        Some((name, 1)) => notes.push(format!("Left out “{name}”.")),
        Some((name, n)) => notes.push(format!("Left out {n} items, such as “{name}”.")),
        None => {}
    }
    if sources.is_empty() {
        return Err(Error::NothingToAdd);
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_to_leave_out() {
        let fits = |pattern: &str, name: &str| {
            let names = LeaveOut::names_in(pattern);
            LeaveOut { junk: false, names }.has(name.as_ref())
        };
        for (pattern, name) in [
            ("*.log", "a.log"),
            ("*.log", ".LOG"),
            ("temp, *.LOG", "a.b.log"),
            ("temp/", "Temp"),
            ("a*b*c", "aXbXbc"),
            ("?.txt", "ü.txt"),
            ("*", "x"),
            ("~$*", "~$letter.docx"),
        ] {
            assert!(fits(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in [
            ("*.log", "a.log.txt"),
            ("temp", "temp2"),
            ("a*b*c", "abcd"),
            ("?.txt", ".txt"),
            ("[a]", "a"),
            (" , ,", ""),
            ("", "a"),
        ] {
            assert!(!fits(pattern, name), "{pattern} {name}");
        }
        assert!(!fits(&"a*".repeat(50), &"a".repeat(49)), "and it is quick");
    }
}
