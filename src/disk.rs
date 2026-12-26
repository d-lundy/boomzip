//! Moving things into place, free space, and the mark on downloads.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::error::At;
use crate::name::numbered;
pub(crate) use crate::sys::{free_space, rename_new};
use crate::{Error, Result, sys};

/// Moves `from` into `folder` as `name`, or `name 2`, `name 3`… if that is taken.
pub(crate) fn move_into(from: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let mut to = folder.join(name);
    for number in 2.. {
        match rename_new(from, &to) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && number < 10_000 => {
                to = folder.join(numbered(name, number));
            }
            result => return result.at(&to).map(|()| to),
        }
    }
    unreachable!()
}

/// A hidden name that nothing else uses, for work in progress.
pub(crate) fn work_path(folder: &Path) -> PathBuf {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    loop {
        let count = COUNT.fetch_add(1, Relaxed);
        let path = folder.join(format!(".boomzip-{}-{count}", std::process::id()));
        if fs::symlink_metadata(&path).is_err() {
            return path;
        }
    }
}

/// Deletes a folder even if folders inside it are read-only.
pub fn remove_tree(path: &Path) {
    fn unlock(path: &Path) {
        sys::unlock(path);
        for item in fs::read_dir(path).into_iter().flatten().flatten() {
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                unlock(&item.path());
            }
        }
    }
    if fs::remove_dir_all(path).is_err() {
        unlock(path);
        let _ = fs::remove_dir_all(path);
    }
}

/// Deletes a file or folder for good. If it can't go as a whole, nothing of it goes.
pub fn remove(path: &Path) -> io::Result<()> {
    let away = work_path(path.parent().unwrap_or(Path::new("/")));
    rename_new(path, &away)?;
    if fs::symlink_metadata(&away)?.is_dir() {
        remove_tree(&away);
        return Ok(());
    }
    // On Windows, a link to a folder is removed like a folder.
    fs::remove_file(&away).or_else(|_| fs::remove_dir(&away))
}

pub(crate) fn require_space(folder: &Path, needed: u64) -> Result<()> {
    let free = free_space(folder).at(folder)?;
    if needed > free {
        return Err(Error::NoSpace { needed, free });
    }
    Ok(())
}

/// The mark macOS and Windows put on downloads. Files from a marked archive must carry it too,
/// or programs that arrive inside an archive would not be checked.
#[derive(Clone, Default)]
pub(crate) struct Quarantine(Option<Vec<u8>>);

impl Quarantine {
    pub(crate) fn of(archive: &File, path: &Path) -> io::Result<Self> {
        sys::download_mark(archive, path).map(Self)
    }

    pub(crate) fn mark(&self, item: &File, path: &Path) -> io::Result<()> {
        match &self.0 {
            Some(mark) => sys::set_download_mark(item, path, mark),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let error = rename_new(&a, &b).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&b).unwrap(), b"b");
        assert_eq!(
            move_into(&a, dir.path(), "b").unwrap(),
            dir.path().join("b 2")
        );
        assert_eq!(fs::read(dir.path().join("b 2")).unwrap(), b"a");
    }

    #[cfg(unix)]
    #[test]
    fn read_only_folders_can_be_removed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("top");
        fs::create_dir_all(top.join("in/ner")).unwrap();
        fs::write(top.join("in/ner/file"), "x").unwrap();
        for p in ["in/ner", "in"] {
            fs::set_permissions(top.join(p), fs::Permissions::from_mode(0o500)).unwrap();
        }
        remove_tree(&top);
        assert!(!top.exists());
    }

    #[test]
    fn free_space_is_known_and_enforced() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).unwrap() > 0);
        assert!(matches!(
            require_space(dir.path(), u64::MAX),
            Err(Error::NoSpace { .. })
        ));
    }
}
