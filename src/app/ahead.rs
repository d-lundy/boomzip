//! Reads the files around the previewed one ahead of time. In a solid archive, each file alone takes
//! as long as everything before it, but all of them together take only a little longer than the last.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use boomzip::{Kind, Progress};

use super::browser::Browser;
use super::files::copies;

/// Reading that takes less than this is quick enough as it is.
pub const SLOW: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 250 });
/// Larger files are not worth it. They have no preview.
const MOST: u64 = 64 << 20;
/// All of them together.
const MOST_TOGETHER: u64 = 256 << 20;
const MOST_FILES: usize = 1000;

struct Work {
    paths: HashSet<String>,
    /// The copies, as soon as all of them are there.
    found: Mutex<Option<HashMap<String, PathBuf>>>,
    changed: Condvar,
    progress: Progress,
}

/// Stops the work when it is dropped.
pub struct Ahead(Arc<Work>);

impl Drop for Ahead {
    fn drop(&mut self) {
        self.0.progress.cancel();
    }
}

/// A file that is among those that are read now.
pub struct Coming(Arc<Work>, String);

/// The files closest to the cursor, in the order of the list.
fn around(browser: &Browser) -> HashSet<String> {
    let at = browser.cursor().unwrap_or(0);
    let (before, after) = browser.rows.split_at(at.min(browser.rows.len()));
    // Most people go down.
    let mut before = before.iter().rev();
    let mut after = after.iter();
    let mut paths = HashSet::new();
    let mut size = 0;
    loop {
        let next = [after.next(), after.next(), before.next()];
        if next.iter().all(Option::is_none) {
            return paths;
        }
        for row in next.into_iter().flatten() {
            if row.kind != Kind::File || row.size > MOST {
                continue;
            }
            size += row.size;
            if size > MOST_TOGETHER || paths.len() == MOST_FILES {
                return paths;
            }
            paths.insert(browser.full_path(row));
        }
    }
}

impl Ahead {
    pub fn start(browser: &Browser) -> Option<Self> {
        let paths = around(browser);
        if paths.len() < 2 || !browser.archive.is_solid() {
            return None;
        }
        let work = Arc::new(Work {
            paths,
            found: Mutex::default(),
            changed: Condvar::new(),
            progress: Progress::new(),
        });
        let archive = browser.archive.clone();
        let own = work.clone();
        let started = thread::Builder::new().spawn(move || {
            // What isn't found is read alone when it is wanted.
            let folder = copies().folder().ok();
            let found = folder.and_then(|folder| {
                let found = archive.extract_each(&folder, &own.paths, &own.progress);
                found.ok()
            });
            let found = found.unwrap_or_default();
            *own.found.lock().unwrap() = Some(found);
            own.changed.notify_all();
        });
        started.ok().map(|_| Self(work))
    }

    pub fn has(&self, path: &str) -> Option<Coming> {
        let is_in = self.0.paths.contains(path);
        is_in.then(|| Coming(self.0.clone(), path.to_owned()))
    }
}

impl Coming {
    /// Waits for the copy. `None` if it has to be read alone after all.
    pub fn wait(&self, progress: &Progress) -> boomzip::Result<Option<PathBuf>> {
        let mut found = self.0.found.lock().unwrap();
        loop {
            progress.check()?;
            if let Some(found) = &*found {
                let copy = found.get(&self.1).filter(|copy| copy.exists());
                return Ok(copy.cloned());
            }
            let pause = Duration::from_millis(50);
            found = self.0.changed.wait_timeout(found, pause).unwrap().0;
        }
    }
}
