//! Makes an archive of another kind from one, by way of a hidden folder next to the new one. So
//! whatever can be extracted can be converted.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::create::{Created, IfExists, Options, create};
use crate::disk::{self, Quarantine};
use crate::error::At;
use crate::source::all_parts;
use crate::{Archive, Error, Existing, Kind, Progress, Result, Selection};

/// A hidden folder that goes away with everything in it.
struct Work(PathBuf);

impl Work {
    fn new(folder: &Path) -> Result<Self> {
        let path = disk::work_path(folder);
        #[cfg(not(unix))]
        let maker = fs::DirBuilder::new();
        // It may be where others can look.
        #[cfg(unix)]
        let maker = {
            let mut maker = fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut maker, 0o700);
            maker
        };
        maker.create(&path).at(folder)?;
        Ok(Self(path))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        disk::remove_tree(&self.0);
    }
}

impl Archive {
    /// Packs everything in this archive into a new one at `output`. This one stays as it is.
    ///
    /// The new one has the password of `options`, or none.
    pub fn convert(
        &self,
        output: &Path,
        options: &Options,
        progress: &Progress,
    ) -> Result<Created> {
        if options.if_exists == IfExists::Fail && fs::symlink_metadata(output).is_ok() {
            // It would come out at the end as well, but nobody wants to wait for that.
            return Err(Error::io(output, io::ErrorKind::AlreadyExists.into()));
        }
        let folder = match output.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let mark = Quarantine::of(self.source.first(), &self.path).at(&self.path)?;
        let work = Work::new(folder)?;
        progress.part(0.0, 0.4);
        let extracted = self.extract(&work.0, None, Existing::KeepBoth, progress)?;
        let inputs = match extracted.is_wrapper {
            true => {
                let items = fs::read_dir(&extracted.path).at(&extracted.path)?;
                let items = items.map(|item| item.map(|item| item.path()));
                let mut items = items.collect::<io::Result<Vec<_>>>().at(&extracted.path)?;
                items.sort_unstable();
                items
            }
            false => vec![extracted.path],
        };
        progress.part(0.4, 1.0);
        let mut created = create(output, &inputs, options, progress)?;
        for part in all_parts(&created.path) {
            let file = File::open(&part).at(&part)?;
            mark.mark(&file, &part).at(&part)?;
        }
        created.notes.splice(0..0, extracted.notes);
        Ok(created)
    }

    /// Extracts these files together into a new folder inside `folder`, and says where each one is.
    ///
    /// In a solid archive that takes hardly longer than the last one alone. Files that can't be
    /// told apart with certainty are left out: with the same path twice, or two that the disk
    /// takes for one, such as `a` and `A`.
    pub fn extract_each(
        &self,
        folder: &Path,
        paths: &HashSet<String>,
        progress: &Progress,
    ) -> Result<HashMap<String, PathBuf>> {
        let selection = Selection {
            folder: String::new(),
            names: paths.clone(),
        };
        let extracted = self.extract(folder, Some(&selection), Existing::KeepBoth, progress)?;
        let top = match (extracted.is_wrapper, extracted.path.parent()) {
            (false, Some(parent)) => parent.to_owned(),
            _ => extracted.path,
        };
        let mut sizes = HashMap::new();
        for entry in self.entries.iter().filter(|e| paths.contains(&e.path)) {
            let size = (entry.kind == Kind::File).then_some(entry.size);
            sizes
                .entry(&entry.path)
                .and_modify(|size| *size = None)
                .or_insert(size);
        }
        let mut found = HashMap::<PathBuf, Vec<&String>>::new();
        for (path, size) in sizes {
            let copy = top.join(path);
            if let Ok(meta) = copy.symlink_metadata()
                && meta.is_file()
                && Some(meta.len()) == size
                && let Ok(real) = copy.canonicalize()
            {
                found.entry(real).or_default().push(path);
            }
        }
        let alone = found.into_values().filter(|paths| paths.len() == 1);
        let alone = alone.flatten().map(|path| (path.clone(), top.join(path)));
        Ok(alone.collect())
    }

    /// The SHA-256 of files in this archive, in hexadecimal, and in the same order.
    pub fn checksums(&self, paths: &[String], progress: &Progress) -> Result<Vec<String>> {
        if paths.len() < 2 || !self.is_solid() {
            let sums = paths.iter().map(|path| self.checksum(path, progress));
            return sums.collect();
        }
        let work = Work::new(&std::env::temp_dir())?;
        let all = paths.iter().cloned().collect();
        let found = self.extract_each(&work.0, &all, progress)?;
        let sums = paths.iter().map(|path| match found.get(path) {
            Some(file) => checksum(file, progress),
            None => self.checksum(path, progress),
        });
        sums.collect()
    }

    /// The SHA-256 of a file in this archive, in hexadecimal.
    pub fn checksum(&self, path: &str, progress: &Progress) -> Result<String> {
        let work = Work::new(&std::env::temp_dir())?;
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let selection = Selection {
            folder: folder.to_owned(),
            names: [name.to_owned()].into(),
        };
        progress.part(0.0, 0.8);
        let file = self.extract(&work.0, Some(&selection), Existing::KeepBoth, progress)?;
        progress.part(0.8, 1.0);
        checksum(&file.path, progress)
    }
}

/// The SHA-256 of a file on the disk, in hexadecimal.
pub fn checksum(path: &Path, progress: &Progress) -> Result<String> {
    let mut file = File::open(path).at(path)?;
    let meta = file.metadata().at(path)?;
    if !meta.is_file() {
        return Err(Error::Unsupported("only files have a checksum".into()));
    }
    progress.begin(meta.len());
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 18];
    loop {
        progress.check()?;
        match io::Read::read(&mut file, &mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                hash.update(&buffer[..n]);
                progress.add(n as u64);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(Error::io(path, error)),
        }
    }
    let digits = hash.finalize();
    Ok(digits.iter().map(|byte| format!("{byte:02x}")).collect())
}
