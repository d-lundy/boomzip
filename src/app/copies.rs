//! Private temporary copies of archived files, for looking at them and dragging them out.
//!
//! Each running app has its own folder and keeps a file in it locked. Other apps may still use a
//! copy after this one ends, so the next start removes what is no longer locked. What was dragged
//! out can be large, so the end removes it too, unless something may still be reading it.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use boomzip::remove_tree;

pub struct Copies {
    base: PathBuf,
    mine: Mutex<Option<(PathBuf, File)>>,
    count: AtomicU32,
    /// Folders whose contents were given to other programs, and when that was last.
    dragged: Mutex<HashMap<PathBuf, Instant>>,
}

impl Copies {
    pub fn new(base: PathBuf) -> Self {
        Self {
            base,
            mine: Mutex::new(None),
            count: AtomicU32::new(0),
            dragged: Mutex::default(),
        }
    }

    /// A folder that only this user can read.
    pub fn standard() -> Self {
        let from = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        let cache = if cfg!(target_os = "linux") {
            // Other people can use /tmp too.
            let home = || Some(PathBuf::from(from("HOME")?).join(".cache"));
            from("XDG_CACHE_HOME").map(PathBuf::from).or_else(home)
        } else {
            None
        };
        Self::new(cache.unwrap_or_else(std::env::temp_dir).join("boomzip"))
    }

    /// Makes a new, empty folder.
    pub fn folder(&self) -> io::Result<PathBuf> {
        let mut mine = self.mine.lock().unwrap();
        if mine.is_none() {
            *mine = Some(self.claim()?);
        }
        let (folder, _) = mine.as_ref().expect("just set");
        let folder = folder.join(self.count.fetch_add(1, Relaxed).to_string());
        fs::create_dir(&folder)?;
        Ok(folder)
    }

    /// Other programs get this copy now.
    pub fn dragged(&self, copy: &Path) {
        if let Some(folder) = self.folder_of(copy) {
            self.dragged.lock().unwrap().insert(folder, Instant::now());
        }
    }

    /// The folder made for this copy.
    fn folder_of(&self, copy: &Path) -> Option<PathBuf> {
        let mine = self.mine.lock().unwrap();
        let (mine, _) = mine.as_ref()?;
        let inside = copy.strip_prefix(mine).ok()?;
        Some(mine.join(inside.components().next()?))
    }

    /// Removes what was dragged out, if the last time is at least this long ago.
    pub fn remove_dragged(&self, age: Duration) {
        self.dragged.lock().unwrap().retain(|folder, last| {
            let is_recent = last.elapsed() < age;
            if !is_recent {
                remove_tree(folder);
            }
            is_recent
        });
    }

    #[cfg(test)]
    pub fn was_dragged(&self, copy: &Path) -> bool {
        let folder = self.folder_of(copy);
        folder.is_some_and(|folder| self.dragged.lock().unwrap().contains_key(&folder))
    }

    fn claim(&self) -> io::Result<(PathBuf, File)> {
        let _alone = self.alone()?;
        for number in 0..1000 {
            let folder = self.base.join(format!("{}-{number}", std::process::id()));
            match fs::create_dir(&folder) {
                Ok(()) => {
                    let lock = File::create(folder.join("lock"))?;
                    lock.lock()?;
                    return Ok((folder, lock));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// Nobody else makes or removes folders while this is held.
    fn alone(&self) -> io::Result<File> {
        fs::create_dir_all(&self.base)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.base, fs::Permissions::from_mode(0o700))?;
        }
        let lock = File::create(self.base.join("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Removes the copies of apps that have ended.
    pub fn clean(&self) -> io::Result<()> {
        if !self.base.is_dir() {
            return Ok(());
        }
        let _alone = self.alone()?;
        for item in fs::read_dir(&self.base)? {
            let folder = item?.path();
            let is_folder = fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir());
            if is_folder && !in_use(&folder) {
                remove_tree(&folder);
            }
        }
        Ok(())
    }
}

fn in_use(folder: &Path) -> bool {
    match File::open(folder.join("lock")) {
        Ok(lock) => lock.try_lock().is_err(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_copies_go_away_at_the_end_when_they_are_old() {
        let dir = tempfile::tempdir().unwrap();
        let copies = Copies::new(dir.path().join("boomzip"));
        let [dragged, opened] = [(); 2].map(|()| {
            let file = copies.folder().unwrap().join("s/a");
            fs::create_dir(file.parent().unwrap()).unwrap();
            fs::write(&file, "a").unwrap();
            file
        });
        copies.dragged(&dragged);
        copies.dragged(&dir.path().join("not ours"));
        copies.remove_dragged(Duration::from_secs(3600));
        assert!(dragged.exists(), "something may still read it");
        copies.remove_dragged(Duration::ZERO);
        assert!(!dragged.exists() && !copies.was_dragged(&dragged));
        assert!(opened.exists(), "it was never dragged");
        assert!(dir.path().exists());
    }

    #[test]
    fn copies_go_away_after_the_app_ended() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("boomzip");
        let count = || fs::read_dir(&base).unwrap().count();
        let (old, new) = (Copies::new(base.clone()), Copies::new(base.clone()));
        new.clean().unwrap();
        assert!(!base.exists(), "nothing is made without need");
        fs::write(old.folder().unwrap().join("a"), "a").unwrap();
        let kept = new.folder().unwrap();
        assert_ne!(kept, new.folder().unwrap());
        new.clean().unwrap();
        assert_eq!(count(), 3, "two in use, and the lock");
        drop(old);
        new.clean().unwrap();
        assert_eq!(count(), 2);
        assert!(kept.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&base).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}
