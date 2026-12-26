//! Cuts a finished archive into parts: `name.zip.001`, `name.zip.002` and so on. 7-Zip and
//! boomzip read them as one file, and so does everything after joining them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::At;
use crate::name::numbered;
use crate::{Error, Progress, Result, disk};

/// Smaller parts make no sense, and boomzip opens at most 10,000.
pub const SMALLEST_PART: u64 = 1_000_000;
const MOST_PARTS: u64 = 9_999;

fn part(path: &Path, number: u64) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{number:03}"));
    path.with_file_name(name)
}

/// Moves `work` to parts named after `output`, or after `output 2` and so on if any of those
/// names is taken. Returns the first part. Leaves nothing behind on an error.
pub(crate) fn place(work: &Path, output: &Path, size: u64, progress: &Progress) -> Result<PathBuf> {
    let length = fs::metadata(work).at(work)?.len();
    let count = length.div_ceil(size.max(SMALLEST_PART));
    let size = size.max(SMALLEST_PART);
    if count > MOST_PARTS {
        return Err(too_many());
    }
    let mut parts = vec![work.to_path_buf()];
    let result = cut(work, length, size, &mut parts, progress).and_then(|()| {
        let folder = output.parent().unwrap_or(Path::new("/"));
        let name = output.file_name().unwrap_or_default().to_string_lossy();
        for number in 1..10_000 {
            let base = match number {
                1 => output.to_path_buf(),
                _ => folder.join(numbered(&name, number)),
            };
            // One more, because a stranger's part after ours would count as ours.
            let is_free = |n| fs::symlink_metadata(part(&base, n)).is_err();
            if (1..=count + 1).all(is_free) && move_all(&parts, &base)? {
                return Ok(part(&base, 1));
            }
        }
        Err(Error::io(output, io::ErrorKind::AlreadyExists.into()))
    });
    if result.is_err() {
        for part in &parts {
            let _ = fs::remove_file(part);
        }
    }
    result
}

/// From the end, so that this needs space for only one part more.
fn cut(
    work: &Path,
    length: u64,
    size: u64,
    parts: &mut Vec<PathBuf>,
    progress: &Progress,
) -> Result<()> {
    let count = length.div_ceil(size);
    let mut whole = OpenOptions::new()
        .read(true)
        .write(true)
        .open(work)
        .at(work)?;
    let mut buffer = vec![0; 1 << 20];
    let mut later = Vec::new();
    for number in (1..count).rev() {
        let path = disk::work_path(work.parent().unwrap_or(Path::new("/")));
        let mut new = File::create_new(&path).at(&path)?;
        // Known at once, so that it is removed after an error.
        parts.push(path.clone());
        later.push(path.clone());
        let start = number * size;
        whole.seek(SeekFrom::Start(start)).at(work)?;
        let mut left = size.min(length - start);
        while left > 0 {
            progress.check()?;
            let most = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            whole.read_exact(&mut buffer[..most]).at(work)?;
            new.write_all(&buffer[..most]).at(&path)?;
            left -= most as u64;
        }
        whole.set_len(start).at(work)?;
    }
    parts.truncate(1);
    parts.extend(later.into_iter().rev());
    Ok(())
}

/// Returns false, with everything back where it was, if a name was taken in the meantime.
fn move_all(parts: &[PathBuf], base: &Path) -> Result<bool> {
    for (i, from) in parts.iter().enumerate() {
        let to = part(base, i as u64 + 1);
        let Err(error) = disk::rename_new(from, &to) else {
            continue;
        };
        for (j, from) in parts[..i].iter().enumerate() {
            let _ = disk::rename_new(&part(base, j as u64 + 1), from);
        }
        return match error.kind() {
            io::ErrorKind::AlreadyExists => Ok(false),
            _ => Err(Error::io(&to, error)),
        };
    }
    Ok(true)
}

/// Files of at most `size` bytes that are filled one after the other.
pub(crate) struct Parts<'a, F> {
    folder: &'a Path,
    size: u64,
    /// The name of each part. The first is 1.
    name: F,
    paths: Vec<PathBuf>,
    file: Option<io::BufWriter<File>>,
    used: u64,
}

impl<'a, F: Fn(usize) -> String> Parts<'a, F> {
    pub(crate) fn new(folder: &'a Path, size: u64, name: F) -> Self {
        Self {
            folder,
            size,
            name,
            paths: Vec::new(),
            file: None,
            used: 0,
        }
    }

    fn next(&mut self) -> Result<()> {
        self.close()?;
        if self.paths.len() as u64 == MOST_PARTS {
            return Err(too_many());
        }
        let path = self.folder.join((self.name)(self.paths.len() + 1));
        let file = File::create_new(&path).at(&path)?;
        self.file = Some(io::BufWriter::with_capacity(1 << 18, file));
        self.paths.push(path);
        self.used = 0;
        Ok(())
    }

    fn close(&mut self) -> Result<()> {
        if let (Some(file), Some(path)) = (self.file.take(), self.paths.last()) {
            let file = file.into_inner().map_err(io::IntoInnerError::into_error);
            file.and_then(|file| file.sync_all()).at(path)?;
        }
        Ok(())
    }

    /// Makes sure that the next `length` bytes go into the same part.
    pub(crate) fn keep_together(&mut self, length: u64) -> Result<()> {
        if self.file.is_none() || self.used > 0 && self.used + length > self.size {
            self.next()?;
        }
        Ok(())
    }

    /// The number of the current part, counted from 0, and the position in it.
    pub(crate) fn place(&self) -> Result<(u16, u64)> {
        let number = u16::try_from(self.paths.len().saturating_sub(1)).map_err(|_| too_many())?;
        Ok((number, self.used))
    }

    pub(crate) fn write(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            if self.file.is_none() || self.used >= self.size {
                self.next()?;
            }
            let left = usize::try_from(self.size - self.used).unwrap_or(usize::MAX);
            let (now, later) = data.split_at(data.len().min(left));
            let file = self.file.as_mut().expect("just opened");
            file.write_all(now).at(&self.paths[self.paths.len() - 1])?;
            self.used += now.len() as u64;
            data = later;
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Vec<PathBuf>> {
        if self.paths.is_empty() {
            self.next()?;
        }
        self.close()?;
        Ok(self.paths)
    }
}

/// Cuts `work` into parts in `folder`, named like `first`, which ends with `.001`.
pub(crate) fn cut_again(
    work: &Path,
    first: &Path,
    folder: &Path,
    size: u64,
    progress: &Progress,
) -> Result<Vec<PathBuf>> {
    let name = first.file_name().unwrap_or_default().to_string_lossy();
    let (stem, number) = name.rsplit_once('.').unwrap_or((&name, "001"));
    let width = number.len();
    let mut parts = Parts::new(folder, size, |n| format!("{stem}.{n:0width$}"));
    let mut whole = File::open(work).at(work)?;
    let mut buffer = vec![0; 1 << 18];
    loop {
        progress.check()?;
        match whole.read(&mut buffer).at(work)? {
            0 => return parts.finish(),
            n => parts.write(&buffer[..n])?,
        }
    }
}

/// Puts the new parts where the old ones are. If anything goes wrong, all old ones are back.
pub(crate) fn swap(old: &[PathBuf], new: &[PathBuf], folder: &Path) -> Result<()> {
    let to = |part: &PathBuf| folder.join(part.file_name().unwrap_or_default());
    let mut undo: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut go = || -> Result<Vec<PathBuf>> {
        let mut gone = Vec::new();
        for part in old {
            let away = disk::work_path(part.parent().unwrap_or(Path::new("/")));
            disk::rename_new(part, &away).at(part)?;
            undo.push((away.clone(), part.clone()));
            gone.push(away);
        }
        for part in new {
            let place = to(part);
            disk::rename_new(part, &place).at(&place)?;
            undo.push((place, part.clone()));
        }
        Ok(gone)
    };
    match go() {
        Ok(gone) => {
            for part in gone {
                let _ = fs::remove_file(part);
            }
            Ok(())
        }
        Err(error) => {
            for (from, to) in undo.iter().rev() {
                let _ = disk::rename_new(from, to);
            }
            Err(error)
        }
    }
}

fn too_many() -> Error {
    let reason = "the archive would need more than 9,999 parts. Choose larger ones";
    Error::Unsupported(reason.into())
}
