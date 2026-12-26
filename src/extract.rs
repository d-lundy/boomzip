//! Puts extracted items on disk.
//!
//! Everything is built in a new hidden folder and moved into place at the end. Links are made
//! last, so nothing is ever written through one.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, FileTimes};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crate::attributes::{self, Attributes};
use crate::disk::{self, Quarantine};
use crate::error::At;
use crate::name::{link_stays_inside, numbered};
use crate::source::all_parts;
use crate::{Error, Result, sys};

/// What to do if something is already where the result should go.
#[derive(Clone, Copy)]
pub enum Existing {
    /// Report `Error::Exists`.
    Fail,
    /// Add a number to the new name.
    KeepBoth,
    /// Get rid of the old one with this, right before the new one takes its place.
    Replace(fn(&Path) -> io::Result<()>),
}

#[derive(Debug)]
pub struct Extracted {
    /// The file or folder that was made.
    pub path: PathBuf,
    /// Whether that is a folder boomzip added, because there were several items.
    pub is_wrapper: bool,
    /// Things the user should know, such as links that were left out.
    pub notes: Vec<String>,
}

struct Folder {
    path: String,
    mode: Option<u32>,
    modified: Option<i64>,
}

/// Who a file belongs to, as TAR files say it. Names count more than numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Owner {
    pub numbers: (u32, u32),
    pub user: String,
    pub group: String,
}

pub(crate) struct Output {
    destination: PathBuf,
    root: PathBuf,
    /// The permissions a new folder gets here. Everything extracted is limited to these.
    allowed: u32,
    quarantine: Quarantine,
    made: HashSet<String>,
    folders: Vec<Folder>,
    links: Vec<(String, String)>,
    attributes: Vec<(String, Attributes)>,
    /// Only filled if it is allowed to give files away.
    owners: Vec<(String, Owner)>,
    may_give: bool,
    /// Repeated files: the new path, the original, and whether both must be the same file.
    copies: Vec<(String, String, bool)>,
    notes: Mutex<Vec<String>>,
}

impl Drop for Output {
    fn drop(&mut self) {
        // After a success the folder is gone or empty.
        if fs::symlink_metadata(&self.root).is_ok() {
            disk::remove_tree(&self.root);
        }
    }
}

/// A new file that is being filled.
pub(crate) struct NewFile {
    pub file: File,
    pub path: PathBuf,
}

impl Output {
    pub(crate) fn new(destination: &Path, archive: &File, archive_path: &Path) -> Result<Self> {
        let quarantine = Quarantine::of(archive, archive_path).at(archive_path)?;
        let root = disk::work_path(destination);
        fs::create_dir(&root).at(destination)?;
        let mut output = Self {
            destination: destination.to_path_buf(),
            root,
            allowed: 0o755,
            quarantine,
            made: HashSet::new(),
            folders: Vec::new(),
            links: Vec::new(),
            attributes: Vec::new(),
            owners: Vec::new(),
            may_give: sys::is_root(),
            copies: Vec::new(),
            notes: Mutex::new(Vec::new()),
        };
        let meta = fs::metadata(&output.root).at(&output.root)?;
        output.allowed = sys::mode(&meta) & 0o777;
        Ok(output)
    }

    pub(crate) fn destination(&self) -> &Path {
        &self.destination
    }

    pub(crate) fn note(&self, note: String) {
        self.notes.lock().unwrap().push(note);
    }

    /// Makes the folder an item is in, and those above it.
    pub(crate) fn parent_of(&mut self, path: &str) -> Result<()> {
        match path.rfind('/') {
            Some(end) => self.make(&path[..end]),
            None => Ok(()),
        }
    }

    fn make(&mut self, path: &str) -> Result<()> {
        if self.made.contains(path) {
            return Ok(());
        }
        self.parent_of(path)?;
        let full = self.root.join(path);
        match sys::create_folder(&full) {
            Ok(()) => {}
            // On macOS, `Docs` and `docs` are the same folder.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
                    return Err(Error::Conflict(path.to_owned()));
                }
            }
            Err(e) => return Err(Error::io(&self.destination.join(path), e)),
        }
        self.made.insert(path.to_owned());
        Ok(())
    }

    pub(crate) fn folder(
        &mut self,
        path: &str,
        mode: Option<u32>,
        modified: Option<i64>,
    ) -> Result<()> {
        self.make(path)?;
        // Set at the end: adding files changes the time, and read-only folders can't be filled.
        self.folders.push(Folder {
            path: path.to_owned(),
            mode,
            modified,
        });
        Ok(())
    }

    /// Creates a file whose parent folder exists. Safe to call from several threads.
    pub(crate) fn file(&self, path: &str, mode: Option<u32>) -> Result<NewFile> {
        let mode = mode.unwrap_or(0o666) & 0o777;
        let (parent, name) = match path.rsplit_once('/') {
            Some((parent, name)) => (self.root.join(parent), name),
            None => (self.root.clone(), path),
        };
        let mut full = parent.join(name);
        for number in 2.. {
            match sys::create_file(&full, mode) {
                Ok(file) => {
                    if number > 2 {
                        self.note(format!(
                            "The archive has two items named “{name}”. One is now “{}”.",
                            full.file_name().unwrap_or_default().to_string_lossy()
                        ));
                    }
                    return Ok(NewFile { file, path: full });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && number < 10_000 => {
                    if fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
                        return Err(Error::Conflict(path.to_owned()));
                    }
                    full = parent.join(numbered(name, number));
                }
                Err(e) => return Err(Error::io(&self.destination.join(path), e)),
            }
        }
        unreachable!()
    }

    /// Forgets an item that a later one with the same path replaces, as TAR archives allow.
    pub(crate) fn forget(&mut self, path: &str) -> Result<()> {
        self.links.retain(|(link, _)| link != path);
        self.copies.retain(|(copy, ..)| copy != path);
        self.attributes.retain(|(item, _)| item != path);
        self.owners.retain(|(item, _)| item != path);
        let full = self.root.join(path);
        match fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_file() => fs::remove_file(&full).at(&self.destination.join(path)),
            _ => Ok(()),
        }
    }

    /// Sets a finished file's time and download mark.
    pub(crate) fn seal(&self, new: NewFile, modified: Option<i64>) -> Result<()> {
        self.quarantine.mark(&new.file, &new.path).at(&new.path)?;
        set_modified(&new.file, modified).at(&new.path)
    }

    /// Tags, comments and the like for a file or folder. They are set at the end.
    pub(crate) fn attributes(&mut self, path: &str, all: Attributes) {
        let all = attributes::allowed(all);
        if !all.is_empty() {
            self.attributes.push((path.to_owned(), all));
        }
    }

    pub(crate) fn owner(&mut self, path: &str, owner: Owner) {
        if self.may_give {
            self.owners.push((path.to_owned(), owner));
        }
    }

    /// Runs before links are made, so none can be followed.
    fn set_attributes(&mut self) {
        let mut failed = None;
        for (path, all) in std::mem::take(&mut self.attributes) {
            let Ok(file) = sys::open_read_no_link(&self.root.join(&path)) else {
                // A link, or something that was left out.
                continue;
            };
            let before = file.metadata().and_then(|m| m.modified());
            for (name, value) in all {
                if sys::set_attribute(&file, &name, &value).is_err() {
                    failed.get_or_insert_with(|| path.clone());
                }
            }
            if let Ok(before) = before
                && file.metadata().and_then(|m| m.modified()).ok() != Some(before)
            {
                let _ = file.set_times(FileTimes::new().set_modified(before));
            }
        }
        if let Some(path) = failed {
            self.note(format!(
                "Some tags or other attributes can’t be saved on this disk, such as those of “{path}”."
            ));
        }
    }

    /// Runs after links are made. All folders are older than those, so none leads elsewhere.
    fn set_owners(&mut self) -> Result<()> {
        let mut known = HashMap::new();
        for (path, owner) in std::mem::take(&mut self.owners) {
            let full = self.root.join(&path);
            if fs::symlink_metadata(&full).is_err() {
                continue;
            }
            let Owner {
                numbers,
                user,
                group,
            } = owner;
            let found = known
                .entry((user, group))
                .or_insert_with_key(|(user, group)| sys::owner_numbers(user, group));
            let both = (found[0].unwrap_or(numbers.0), found[1].unwrap_or(numbers.1));
            sys::set_owner(&full, both).at(&self.destination.join(&path))?;
        }
        Ok(())
    }

    pub(crate) fn link(&mut self, path: &str, target: &[u8]) -> Result<()> {
        self.parent_of(path)?;
        let target = String::from_utf8_lossy(target).into_owned();
        self.links.push((path.to_owned(), target));
        Ok(())
    }

    /// A second name for a file that is also being extracted.
    pub(crate) fn hard_link(&mut self, path: &str, original: &str) -> Result<()> {
        self.parent_of(path)?;
        self.copies
            .push((path.to_owned(), original.to_owned(), true));
        Ok(())
    }

    /// A file with the same contents as one that is also being extracted.
    pub(crate) fn copy_of(&mut self, path: &str, original: &str) -> Result<()> {
        self.parent_of(path)?;
        self.copies
            .push((path.to_owned(), original.to_owned(), false));
        Ok(())
    }

    pub(crate) fn leave_out_copy(&self, path: &str, original: &str) {
        self.note(format!(
            "“{path}” was left out: it is a copy of “{original}”, which was not extracted."
        ));
    }

    fn make_links(&mut self) -> Result<()> {
        for (path, original, same) in std::mem::take(&mut self.copies) {
            let (from, to) = (self.root.join(&original), self.root.join(&path));
            if !fs::symlink_metadata(&from).is_ok_and(|m| m.is_file()) {
                self.leave_out_copy(&path, &original);
                continue;
            }
            if fs::symlink_metadata(&to).is_ok() {
                return Err(Error::Conflict(path));
            }
            let linked = if same {
                fs::hard_link(&from, &to)
            } else {
                Err(io::ErrorKind::Unsupported.into())
            };
            match linked {
                Ok(()) => {}
                // Not every file system has hard links. A copy has the same contents.
                Err(_) => {
                    fs::copy(&from, &to).at(&self.destination.join(&path))?;
                }
            }
        }

        let mut made = Vec::new();
        let links = std::mem::take(&mut self.links);
        let all = links.iter().map(|(p, t)| (p.to_lowercase(), t.clone()));
        let all: HashMap<_, _> = all.collect();
        for (path, target) in links {
            if !link_stays_inside(&path, &target) || leads_outside(&path, &all) {
                self.note(outside(&path, &target));
                continue;
            }
            let full = self.root.join(&path);
            match sys::symlink(&target, &full) {
                Ok(true) => made.push((path, target, full)),
                Ok(false) => self.note(format!(
                    "The link “{path}” was left out: Windows needs Developer Mode to make links."
                )),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(Error::Conflict(path));
                }
                Err(e) => return Err(Error::io(&self.destination.join(&path), e)),
            }
        }
        // The system may see something in the names that the check above doesn't.
        let root = fs::canonicalize(&self.root).at(&self.root)?;
        for (path, target, full) in made {
            if fs::canonicalize(&full).is_ok_and(|real| !real.starts_with(&root)) {
                // On Windows, a link to a folder is removed like a folder.
                fs::remove_file(&full)
                    .or_else(|_| fs::remove_dir(&full))
                    .at(&full)?;
                self.note(outside(&path, &target));
            }
        }
        Ok(())
    }

    /// Applies folder times and permissions. `top` chooses the outermost folders or the rest.
    fn seal_folders(&self, folders: &[Folder], root: &Path, top: bool) -> Result<()> {
        // Innermost first, because a read-only folder can block access to what's inside.
        for folder in folders.iter().rev() {
            if folder.path.contains('/') == top {
                continue;
            }
            let full = if top {
                root.to_path_buf()
            } else {
                root.join(&folder.path)
            };
            let dir = sys::open_folder(&full).at(&full)?;
            set_modified(&dir, folder.modified).at(&full)?;
            if let Some(mode) = folder.mode {
                sys::set_mode(&dir, mode & self.allowed).at(&full)?;
            }
        }
        Ok(())
    }

    /// Moves `from` to its final place as `name`.
    fn place(
        &self,
        from: &Path,
        name: &str,
        existing: Existing,
        archive: &Path,
    ) -> Result<PathBuf> {
        let to = self.destination.join(name);
        match existing {
            Existing::KeepBoth => return disk::move_into(from, &self.destination, name),
            Existing::Replace(remove) if fs::symlink_metadata(&to).is_ok() => {
                // The archive itself, or a folder it is in, must not go.
                let old = fs::canonicalize(&to).ok();
                let is_in_old = |part: &PathBuf| {
                    let part = fs::canonicalize(part).ok();
                    part.zip(old.as_ref())
                        .is_some_and(|(part, old)| part.starts_with(old))
                };
                if all_parts(archive).iter().any(is_in_old) {
                    return disk::move_into(from, &self.destination, name);
                }
                remove(&to).at(&to)?;
            }
            Existing::Replace(_) | Existing::Fail => {}
        }
        match disk::rename_new(from, &to) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(Error::Exists(to)),
            result => result.at(&to).map(|()| to),
        }
    }

    /// Moves everything into place.
    pub(crate) fn finish(
        mut self,
        name: &str,
        existing: Existing,
        archive: &Path,
    ) -> Result<Extracted> {
        self.set_attributes();
        self.make_links()?;
        self.set_owners()?;
        for path in &self.made {
            let full = self.root.join(path);
            let dir = sys::open_folder(&full).at(&full)?;
            self.quarantine.mark(&dir, &full).at(&full)?;
        }
        let mut folders = std::mem::take(&mut self.folders);
        folders.sort_by_key(|f| f.path.matches('/').count());
        self.seal_folders(&folders, &self.root, false)?;

        // Windows can't move a folder while it is being listed, so the list ends here.
        let only = {
            let mut items = fs::read_dir(&self.root).at(&self.root)?;
            match (items.next(), items.next()) {
                (Some(only), None) => Some(only.at(&self.root)?),
                _ => None,
            }
        };
        let is_wrapper = only.is_none();
        let path = if let Some(only) = only {
            let name = only.file_name().to_string_lossy().into_owned();
            let path = self.place(&only.path(), &name, existing, archive)?;
            // A read-only folder can't be moved, so its permissions come after the move.
            self.seal_folders(&folders, &path, true)?;
            path
        } else {
            for folder in folders.iter().filter(|f| !f.path.contains('/')) {
                let full = self.root.join(&folder.path);
                self.seal_folders(std::slice::from_ref(folder), &full, true)?;
            }
            let dir = sys::open_folder(&self.root).at(&self.root)?;
            self.quarantine.mark(&dir, &self.root).at(&self.root)?;
            drop(dir);
            self.place(&self.root, name, existing, archive)?
        };
        let notes = std::mem::take(&mut *self.notes.lock().unwrap());
        Ok(Extracted {
            path,
            is_wrapper,
            notes,
        })
    }
}

/// Whether following a link ends up outside, going through all other links on the way. Works
/// for targets that don't exist, and in the same way on every system.
fn leads_outside(link: &str, links: &HashMap<String, String>) -> bool {
    /// Systems give up after about as many. A circle leads nowhere.
    const MOST_STEPS: usize = 64;
    let mut place: Vec<String> = Vec::new();
    // What is still to be walked, the next part last.
    let mut parts: Vec<String> = link.split('/').rev().map(str::to_lowercase).collect();
    let mut steps = 0;
    while let Some(part) = parts.pop() {
        match part.as_str() {
            "" | "." => continue,
            ".." => {
                if place.pop().is_none() {
                    return true;
                }
                continue;
            }
            _ => place.push(part),
        }
        let Some(target) = links.get(&place.join("/")) else {
            continue;
        };
        steps += 1;
        if steps > MOST_STEPS {
            return false;
        }
        if target.starts_with(['/', '\\']) {
            return true;
        }
        place.pop();
        let target = target.replace('\\', "/");
        parts.extend(target.split('/').rev().map(str::to_lowercase));
    }
    false
}

fn outside(path: &str, target: &str) -> String {
    format!("The link “{path}” was left out: it points outside the archive, to “{target}”.")
}

fn set_modified(file: &File, modified: Option<i64>) -> io::Result<()> {
    let Some(seconds) = modified else {
        return Ok(());
    };
    let span = Duration::from_secs(seconds.unsigned_abs());
    let time = if seconds < 0 {
        SystemTime::UNIX_EPOCH.checked_sub(span)
    } else {
        SystemTime::UNIX_EPOCH.checked_add(span)
    };
    match time {
        Some(time) => file.set_times(FileTimes::new().set_modified(time)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_followed_through_other_links() {
        let links = [
            ("d/root", ".."),
            ("d/sneaky", "root/.."),
            ("d/missing", "Root/../not/there"),
            ("d/fine", "root/d/file"),
            ("a", "b"),
            ("b", "a"),
            ("top", "d/sneaky"),
            ("d/deep", "./x/../root/d"),
        ];
        let links: HashMap<_, _> = links
            .iter()
            .map(|(path, target)| (path.to_string(), target.to_string()))
            .collect();
        for path in ["d/sneaky", "d/missing", "top"] {
            assert!(leads_outside(path, &links), "{path}");
        }
        for path in ["d/root", "d/fine", "a", "b", "d/deep", "d/file"] {
            assert!(!leads_outside(path, &links), "{path}");
        }
    }

    /// Only the administrator can give files away, but everyone can keep them.
    #[cfg(unix)]
    #[test]
    fn owners_are_set() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("archive");
        fs::write(&archive, "").unwrap();
        let meta = fs::metadata(&archive).unwrap();
        let numbers = sys::owner(&meta);
        let [user, group] = sys::owner_names(numbers).map(Option::unwrap_or_default);
        assert_eq!(sys::owner_numbers(&user, &group)[0], Some(numbers.0));
        let mut output = Output::new(dir.path(), &File::open(&archive).unwrap(), &archive).unwrap();
        output.may_give = true;
        let new = output.file("file", None).unwrap();
        output.seal(new, None).unwrap();
        output.link("link", b"nowhere").unwrap();
        let named = Owner {
            numbers: (u32::MAX - 5, u32::MAX - 5),
            user,
            group,
        };
        let numbered = Owner {
            numbers,
            user: "no such account".into(),
            group: String::new(),
        };
        output.owner("file", named);
        output.owner("link", numbered);
        output.owner("missing", Owner::default());
        let made = output.finish("new", Existing::Fail, &archive).unwrap();
        for name in ["file", "link"] {
            let meta = fs::symlink_metadata(made.path.join(name)).unwrap();
            assert_eq!((meta.uid(), meta.gid()), numbers);
        }
    }
}
