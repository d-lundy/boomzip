//! Changes TAR files. Everything that stays is copied as it is, with owners, dates and whatever
//! else boomzip doesn't know, and then compressed again.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::rc::Rc;

use tar::{EntryType, Header};

use crate::archive::{Archive, reading};
use crate::create::{Level, Source as Input, Troubles};
use crate::edit::{Fate, Fates};
use crate::error::At;
use crate::packing::Packing;
use crate::source::{Source, Watched};
use crate::tarball::{BLOCK, Limited, MOST_HEADER_BYTES, copy, decompressed};
use crate::{Error, Progress, Result, make_tar, name, sys, tarball};

/// A hard link and the file it repeats, in the order of the archive.
pub(crate) type Links = Vec<(String, String)>;

/// Sees all bytes that the TAR library reads.
struct Tap<'a> {
    /// Copies them here while this is set. Collects them otherwise, if `collects` is.
    is_kept: bool,
    collects: bool,
    collected: Vec<u8>,
    position: u64,
    out: &'a mut dyn Write,
    /// Why writing failed, so that it isn't taken for a problem with reading.
    failure: Option<io::Error>,
}

struct Tapped<'t, 'a, R> {
    inner: R,
    tap: &'t RefCell<Tap<'a>>,
}

impl<R: Read> Read for Tapped<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        let tap = &mut *self.tap.borrow_mut();
        tap.position += n as u64;
        if tap.collects {
            tap.collected.extend_from_slice(&buffer[..n]);
        } else if tap.is_kept
            && let Err(error) = tap.out.write_all(&buffer[..n])
        {
            tap.failure = Some(error);
            return Err(io::Error::other("stopped"));
        }
        Ok(n)
    }
}

/// Where the contents of a hard link are after the change.
struct Moves {
    /// For each file that goes although a link to it stays: that link, which takes its place.
    heirs: HashMap<String, String>,
    originals: HashMap<String, String>,
}

impl Moves {
    fn new(links: &Links, fates: &Fates) -> Self {
        let mut moves = Self {
            heirs: HashMap::new(),
            originals: links.iter().cloned().collect(),
        };
        for (link, original) in links {
            if !matches!(fates.of(link), Fate::Gone) {
                let file = moves.file(original, fates).to_owned();
                if matches!(fates.of(&file), Fate::Gone) {
                    moves.heirs.entry(file).or_insert_with(|| link.clone());
                }
            }
        }
        moves
    }

    /// Follows links that go, to a link that stays or to the file itself.
    fn file<'a>(&'a self, mut path: &'a str, fates: &Fates) -> &'a str {
        let mut seen = HashSet::new();
        while matches!(fates.of(path), Fate::Gone)
            && let Some(original) = self.originals.get(path)
            && seen.insert(path)
        {
            path = original;
        }
        path
    }

    /// What a link has to point to now. `None` if that is still the same.
    fn target(&self, original: &str, fates: &Fates) -> Option<String> {
        let file = self.file(original, fates);
        match fates.of(file) {
            Fate::Renamed(new) => Some(new),
            Fate::Gone => self.heirs.get(file).cloned(),
            Fate::Stays => (file != original).then(|| file.to_owned()),
        }
    }
}

/// A path as the list shows it, or that of the file whose attributes macOS keeps in this one.
fn owner(path: &str, shown: &HashSet<&str>) -> Option<String> {
    let (folder, name) = path.rsplit_once('/').map_or(("", path), |(f, n)| (f, n));
    let name = name.strip_prefix("._")?;
    let slash = if folder.is_empty() { "" } else { "/" };
    (!shown.contains(path)).then(|| format!("{folder}{slash}{name}"))
}

fn fate(path: &str, shown: &HashSet<&str>, fates: &Fates) -> Fate {
    let Some(owner) = owner(path, shown) else {
        return fates.of(path);
    };
    match fates.of(&owner) {
        Fate::Renamed(new) => {
            let (folder, name) = new.rsplit_once('/').map_or(("", &*new), |(f, n)| (f, n));
            let slash = if folder.is_empty() { "" } else { "/" };
            Fate::Renamed(format!("{folder}{slash}._{name}"))
        }
        other => other,
    }
}

pub(crate) struct Job<'a> {
    pub archive: &'a Archive,
    pub links: &'a Links,
    pub packing: Option<Packing>,
    pub fates: &'a Fates<'a>,
    pub new: &'a [Input],
    pub level: Level,
}

pub(crate) fn write(
    job: &Job,
    work: &Path,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let source = &job.archive.source;
    progress.begin(source.length() + job.new.iter().map(Input::size).sum::<u64>());
    let file = File::create_new(work).at(work)?;
    let troubles = Troubles::default();
    let keep = |out: &mut dyn Write| {
        let result = match job.packing {
            Some(packing) => decompressed(source.from(0), packing, progress, |reader| {
                rewrite(job, reader, out, work, progress)
            }),
            None => {
                let inner = io::BufReader::with_capacity(1 << 18, source.from(0));
                rewrite(job, Watched { inner, progress }, out, work, progress)
            }
        };
        result.map_err(|error| {
            *troubles.failure.lock().unwrap() = Some(error);
            io::Error::other("stopped")
        })?;
        make_tar::add_all(out, job.new, progress, true, &troubles)
    };
    make_tar::pack(&file, job.packing, job.level, None, progress, keep)
        .map_err(|error| troubles.explain(work, error))?;
    file.sync_all().at(work)?;
    notes.append(&mut troubles.notes.lock().unwrap());
    check(job, work)
}

/// Copies everything up to the end mark.
fn rewrite(
    job: &Job,
    reader: impl Read,
    out: &mut dyn Write,
    work: &Path,
    progress: &Progress,
) -> Result<()> {
    let path = &job.archive.path;
    let tap = RefCell::new(Tap {
        is_kept: false,
        collects: true,
        collected: Vec::new(),
        position: 0,
        out,
        failure: None,
    });
    let shown: HashSet<&str> = job.archive.entries.iter().map(|e| &*e.path).collect();
    let moves = Moves::new(job.links, job.fates);
    let mut promoted = HashSet::new();
    let unreadable = |e| reading(path, "its contents can’t be read", e);

    let left = Rc::new(Cell::new(u64::MAX));
    let mut archive = tar::Archive::new(Tapped {
        inner: Limited {
            head: None,
            inner: reader,
            left: left.clone(),
        },
        tap: &tap,
    });
    let write = |bytes: &[u8]| {
        let result = tap.borrow_mut().out.write_all(bytes);
        result.map_err(|e| Error::io(work, e))
    };
    let mut entries = archive.entries().map_err(unreadable)?;
    // How much of what comes next only fills up the block of the last item.
    let mut padding = 0;
    loop {
        progress.check()?;
        left.set(MOST_HEADER_BYTES);
        tap.borrow_mut().collects = true;
        let start = tap.borrow().position + padding as u64;
        let Some(entry) = entries.next() else { break };
        let mut entry = entry.map_err(unreadable)?;
        left.set(u64::MAX);
        let head = std::mem::take(&mut tap.borrow_mut().collected);
        let head = head.get(padding..).ok_or(Error::Changed)?;
        let main = usize::try_from(entry.raw_header_position() - start).unwrap_or(usize::MAX);

        let kind = entry.header().entry_type();
        let item = name::clean(&name::decode(&entry.path_bytes()))?;
        let mut target = None;
        let fate = if kind == EntryType::XGlobalHeader {
            Fate::Stays
        } else if kind == EntryType::Link {
            let original = entry.link_name_bytes().unwrap_or_default();
            let original = name::clean(&name::decode(&original))?;
            target = moves.target(&original, job.fates);
            match promoted.contains(&item) {
                // Its contents are here already, under its own name.
                true => Fate::Gone,
                false => fate(&item, &shown, job.fates),
            }
        } else {
            match (fate(&item, &shown, job.fates), moves.heirs.get(&item)) {
                (Fate::Gone, Some(heir)) => {
                    promoted.insert(heir.clone());
                    Fate::Renamed(heir.clone())
                }
                (fate, _) => fate,
            }
        };
        let is_kept = match &fate {
            Fate::Gone => false,
            Fate::Stays if target.is_none() => {
                write(head)?;
                true
            }
            fate => {
                let mut new = match fate {
                    Fate::Renamed(new) => Some(new.clone()),
                    _ => None,
                };
                if let Some(new) = &mut new
                    && kind == EntryType::Directory
                {
                    new.push('/');
                }
                write(&renamed(head, main, new.as_deref(), target.as_deref())?)?;
                true
            }
        };

        // A sparse file is larger than what is stored of it.
        let stored = match kind.is_gnu_sparse() {
            true => entry.header().entry_size().map_err(unreadable)?,
            false => entry.size(),
        };
        let end = {
            let mut tap = tap.borrow_mut();
            (tap.collects, tap.is_kept) = (false, is_kept);
            tap.position.saturating_add(stored)
        };
        let copied = copy(&mut entry, |_| progress.check());
        if let Some(error) = tap.borrow_mut().failure.take() {
            return Err(Error::io(work, error));
        }
        copied.map_err(|e| e.into_error(unreadable))?;
        if tap.borrow().position != end {
            return Err(Error::damaged(format!("“{item}” is cut off")));
        }
        padding = (end.next_multiple_of(BLOCK as u64) - end) as usize;
        if is_kept {
            write(&[0; BLOCK][..padding])?;
        }
    }
    // The checksum of the packed file comes after the last item.
    left.set(u64::MAX);
    tap.borrow_mut().collects = false;
    tap.borrow_mut().is_kept = false;
    io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(unreadable)?;
    Ok(())
}

fn unusual() -> Error {
    Error::Unsupported("this TAR file is built in an unusual way, so it can’t be changed".into())
}

/// The records `(key, value)` of a PAX header.
pub(crate) fn records(mut data: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut all = Vec::new();
    while !data.is_empty() && data[0] != 0 {
        let space = data.iter().position(|&b| b == b' ')?;
        let length: usize = std::str::from_utf8(&data[..space]).ok()?.parse().ok()?;
        let record = data.get(space + 1..length)?.strip_suffix(b"\n")?;
        let equals = record.iter().position(|&b| b == b'=')?;
        all.push((&record[..equals], &record[equals + 1..]));
        data = &data[length..];
    }
    Some(all)
}

/// Each record starts with its own length, which includes the digits of that length.
pub(crate) fn put_record(out: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    out.extend_from_slice(format!("{length} ").as_bytes());
    for part in [key, b"=", value, b"\n"] {
        out.extend_from_slice(part);
    }
}

fn put_block(out: &mut Vec<u8>, header: &mut Header, data: &[u8]) {
    header.set_size(data.len() as u64);
    header.set_cksum();
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(BLOCK), 0);
}

/// The headers of an item with a new path, a new link target, or both. `main` says where its own
/// header is. Before it come others, which hold what doesn't fit.
fn renamed(head: &[u8], main: usize, path: Option<&str>, target: Option<&str>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let (mut before, rest) = head.split_at_checked(main).ok_or_else(unusual)?;
    let (own, after) = rest.split_at_checked(BLOCK).ok_or_else(unusual)?;
    let (mut path_is_set, mut target_is_set) = (path.is_none(), target.is_none());
    while !before.is_empty() {
        let block = before.get(..BLOCK).ok_or_else(unusual)?;
        let mut header = Header::from_byte_slice(block).clone();
        let size = header.entry_size().map_err(|_| unusual())?;
        let size = usize::try_from(size).map_err(|_| unusual())?;
        let whole = BLOCK + size.checked_next_multiple_of(BLOCK).ok_or_else(unusual)?;
        let data = before.get(BLOCK..BLOCK + size).ok_or_else(unusual)?;
        match header.entry_type() {
            EntryType::GNULongName if path.is_some() => {}
            EntryType::GNULongLink if target.is_some() => {}
            EntryType::XHeader => {
                let mut new = Vec::new();
                for (key, value) in records(data).ok_or_else(unusual)? {
                    let value = match (key, path, target) {
                        (b"path" | b"GNU.sparse.name", Some(path), _) => {
                            path_is_set = true;
                            path.as_bytes()
                        }
                        (b"linkpath", _, Some(target)) => {
                            target_is_set = true;
                            target.as_bytes()
                        }
                        _ => value,
                    };
                    put_record(&mut new, key, value);
                }
                put_block(&mut out, &mut header, &new);
            }
            _ => out.extend_from_slice(before.get(..whole).ok_or_else(unusual)?),
        }
        before = before.get(whole..).ok_or_else(unusual)?;
    }

    let mut header = Header::from_byte_slice(own).clone();
    let mut long = |kind, text: &str| {
        let mut long = Header::new_gnu();
        long.as_gnu_mut().expect("just made").name[..13].copy_from_slice(b"././@LongLink");
        long.set_mode(0o644);
        long.set_uid(0);
        long.set_gid(0);
        long.set_mtime(0);
        long.set_entry_type(kind);
        put_block(&mut out, &mut long, &[text.as_bytes(), b"\0"].concat());
    };
    if let Some(path) = path
        && header.set_path(sys::from_archive(path.as_bytes())).is_err()
        && !path_is_set
    {
        long(EntryType::GNULongName, path);
    }
    if let Some(target) = target
        && header
            .set_link_name(sys::from_archive(target.as_bytes()))
            .is_err()
        && !target_is_set
    {
        long(EntryType::GNULongLink, target);
    }
    header.set_cksum();
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(after);
    Ok(out)
}

/// Reads the new archive from start to end and compares it with what it should hold.
fn check(job: &Job, work: &Path) -> Result<()> {
    let wrong = || Error::damaged("the new version is not what it should be. Nothing changed");
    let quiet = Progress::new();
    if job.archive.is_roomy() {
        quiet.allow_memory();
    }
    let made = Source::open(work)?;
    let (found, _) = tarball::list(&made, work, &tarball::whole(&made, job.packing), &quiet)?;
    let linked: HashSet<&str> = job.links.iter().map(|(link, _)| &**link).collect();
    let mut expected = HashMap::new();
    for entry in &job.archive.entries {
        let path = match job.fates.of(&entry.path) {
            Fate::Gone => continue,
            Fate::Stays => entry.path.clone(),
            Fate::Renamed(new) => new,
        };
        // A link that took the place of its file has a size now.
        let size = (!linked.contains(&*entry.path)).then_some(entry.size);
        expected.insert(path, size);
    }
    for input in job.new {
        let path = name::clean(&name::decode(&input.name))?;
        expected.insert(path, Some(input.size()));
    }
    let is_right = |entry: &crate::Entry| match expected.get(&entry.path) {
        Some(size) => size.is_none_or(|size| size == entry.size),
        None => false,
    };
    if found.len() != expected.len() || !found.iter().all(is_right) {
        return Err(wrong());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_know_their_length() {
        for length in [1, 85, 86, 87, 88, 89, 90, 91, 92, 93, 985, 990, 995] {
            let value = vec![b'x'; length];
            let mut out = Vec::new();
            put_record(&mut out, b"path", &value);
            put_record(&mut out, b"mtime", b"1.5");
            let all = records(&out).unwrap();
            assert_eq!(all, [(&b"path"[..], &value[..]), (b"mtime", b"1.5")]);
        }
        for bad in ["", "5", "99 path=x\n", "9 path=xx", "0 a=b\n", "x a=b\n"] {
            assert!(bad.is_empty() || records(bad.as_bytes()).is_none(), "{bad}");
        }
    }
}
