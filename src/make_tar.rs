//! Makes TAR files, and compresses them or a single file. The `tar` library writes the headers.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope};
use std::time::{Duration, UNIX_EPOCH};

use crate::attributes::{self, TAR_PREFIX};
use crate::create::{CHUNK, Contents, Level, Source, Troubles, What};
use crate::deflate::Deflater;
use crate::packing::Packing;
use crate::{Progress, Result, edit_tar, sys};

/// What gets compressed.
#[derive(Clone, Copy)]
pub(crate) enum Inside<'a> {
    Tar(&'a [Source]),
    /// The contents of one file, without a TAR around them.
    File(&'a Source),
}

pub(crate) fn write(
    work: &Path,
    file: &File,
    packing: Option<Packing>,
    inside: Inside,
    level: Level,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let troubles = Troubles::default();
    // XZ reads far ahead, so it counts what it has compressed. That includes the TAR headers.
    let is_xz = matches!(packing, Some(Packing::Xz));
    if let Inside::Tar(sources) = inside
        && is_xz
    {
        progress.begin(unpacked_size(sources));
    }
    let add = |out: &mut dyn Write| match inside {
        Inside::Tar(sources) => add_all(out, sources, progress, !is_xz, &troubles),
        Inside::File(source) => {
            let mut contents = contents(source, progress, !is_xz, &troubles);
            // Otherwise it is read in small pieces.
            let mut buffer = vec![0; 1 << 17];
            loop {
                let n = contents.read(&mut buffer)?;
                if n == 0 {
                    return Ok(());
                }
                out.write_all(&buffer[..n])?;
            }
        }
    };
    let counter = is_xz.then(|| progress.counter());
    pack(file, packing, level, counter, progress, add)
        .map_err(|error| troubles.explain(work, error))?;
    notes.append(&mut troubles.notes.lock().unwrap());
    if let Inside::File(source) = inside
        && let Ok(seconds) = u64::try_from(source.modified)
    {
        // There is no room for the date inside. Like `gzip`, the new file keeps it.
        let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds));
    }
    Ok(())
}

fn contents<'a>(
    source: &'a Source,
    progress: &'a Progress,
    counts: bool,
    troubles: &'a Troubles,
) -> Contents<'a> {
    let contents = Contents::new(source, progress, troubles);
    if counts {
        contents
    } else {
        contents.uncounted()
    }
}

/// Compresses everything that `add` writes. `counter` is for XZ only.
pub(crate) fn pack(
    file: &File,
    packing: Option<Packing>,
    level: Level,
    counter: Option<Arc<AtomicU64>>,
    progress: &Progress,
    add: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let mut out = BufWriter::with_capacity(1 << 18, file);
    let cores = thread::available_parallelism().map_or(4, |n| n.get());
    match packing {
        None => {
            add(&mut out)?;
            out.flush()
        }
        Some(Packing::Gz) => thread::scope(|scope| {
            let mut gz = GzWriter::new(out, level, cores, scope)?;
            add(&mut gz)?;
            gz.finish()?.flush()
        }),
        Some(Packing::Zst) => write_zst(out, level, cores, add),
        Some(Packing::Xz) => write_xz(out, level, cores, counter, progress, add),
        Some(Packing::Bz2) => {
            // Smaller blocks are hardly faster, so only "fast" has them.
            let blocks = match level {
                Level::Fast => bzip2::Compression::fast(),
                _ => bzip2::Compression::best(),
            };
            let mut bz2 = bzip2::write::BzEncoder::new(out, blocks);
            add(&mut bz2)?;
            bz2.finish()?.flush()
        }
    }
}

fn write_zst(
    out: impl Write,
    level: Level,
    cores: usize,
    add: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let level = match level {
        Level::Fast => 1,
        Level::Normal => 3,
        Level::Best => 19,
    };
    let mut zst = zstd::stream::write::Encoder::new(out, level)?;
    zst.multithread(cores as u32)?;
    zst.include_checksum(true)?;
    add(&mut zst)?;
    zst.finish()?.flush()
}

/// XZ's own level, and how many threads fit into a sensible amount of memory with it, if each
/// compresses blocks of this size.
pub(crate) fn lzma(level: Level, cores: usize, block: u64) -> (u32, u32) {
    // `most` includes what waits to be compressed. With less, "best" would take far longer.
    let (preset, each, most) = match level {
        Level::Fast => (1, 10 << 20, 1 << 30),
        Level::Normal => (6, 94 << 20, 1 << 30),
        Level::Best => (8, 370 << 20, 3 << 29),
    };
    // One block is being filled, and one waits for the next free thread. Measured, 7z stays below
    // `most`, and XZ takes up to 200 MB more.
    let threads = (most - 2 * block) / (each + block);
    (preset, threads.clamp(1, cores as u64) as u32)
}

fn write_xz(
    out: impl Write,
    level: Level,
    cores: usize,
    counter: Option<Arc<AtomicU64>>,
    progress: &Progress,
    add: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let block = match level {
        Level::Fast => 3 << 20,
        Level::Normal => 32 << 20,
        Level::Best => 64 << 20,
    };
    let (preset, threads) = lzma(level, cores, block);
    let mut options = lzma_rust2::XzOptions::with_preset(preset);
    options.set_block_size(NonZeroU64::new(block));
    let mut xz = lzma_rust2::XzWriterMt::new(out, options, threads)?;
    if let Some(counter) = counter {
        xz.set_progress(counter)?;
    }
    xz.set_cancellation(progress.stop_flag())?;
    add(&mut xz)?;
    xz.finish()?.flush()
}

/// About how large the TAR file is before it gets compressed.
fn unpacked_size(sources: &[Source]) -> u64 {
    let item = |source: &Source| 512 + source.size().next_multiple_of(512);
    sources.iter().map(item).sum::<u64>() + 1024
}

pub(crate) fn add_all(
    out: &mut dyn Write,
    sources: &[Source],
    progress: &Progress,
    counts: bool,
    troubles: &Troubles,
) -> io::Result<()> {
    let mut tar = tar::Builder::new(BufWriter::with_capacity(1 << 17, out));
    // Without the administrator's rights, all of them would go to one account again.
    let mut owners = sys::is_root().then(HashMap::new);
    for source in sources {
        if let Err(error) = progress.check() {
            *troubles.failure.lock().unwrap() = Some(error);
            return Err(io::Error::other("stopped"));
        }
        let mut header = tar::Header::new_gnu();
        header.set_mode(source.mode & 0o7777);
        header.set_mtime(source.modified.try_into().unwrap_or(0));
        header.set_size(0);
        if let Some(names) = &mut owners {
            header.set_uid(source.owner.0.into());
            header.set_gid(source.owner.1.into());
            let [user, group] = names
                .entry(source.owner)
                .or_insert_with(|| sys::owner_names(source.owner));
            // A name that is too long is left out. The number is there too.
            let _ = header.set_username(user.as_deref().unwrap_or_default());
            let _ = header.set_groupname(group.as_deref().unwrap_or_default());
        }
        if !matches!(source.what, What::Link { .. }) {
            let mut all = attributes::of(&source.path);
            if attributes::size(&all) > attributes::MOST_IN_TAR {
                source.note_attributes(&mut troubles.notes.lock().unwrap());
                all.clear();
            }
            let mut records = Vec::new();
            for (name, value) in all.iter().filter(|(name, _)| !name.contains('=')) {
                edit_tar::put_record(
                    &mut records,
                    format!("{TAR_PREFIX}{name}").as_bytes(),
                    value,
                );
            }
            if !records.is_empty() {
                let mut header = tar::Header::new_ustar();
                header.set_path("PaxHeaders/attributes")?;
                header.set_mode(0o644);
                header.set_mtime(0);
                header.set_entry_type(tar::EntryType::XHeader);
                header.set_size(records.len() as u64);
                header.set_cksum();
                tar.append(&header, &records[..])?;
            }
        }
        let name = sys::from_archive(&source.name);
        let added = match &source.what {
            What::Folder => {
                header.set_entry_type(tar::EntryType::Directory);
                tar.append_data(&mut header, name, io::empty())
            }
            What::Link { target } => {
                header.set_entry_type(tar::EntryType::Symlink);
                tar.append_link(&mut header, name, sys::from_archive(target))
            }
            What::File { size } => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(*size);
                let contents = contents(source, progress, counts, troubles);
                tar.append_data(&mut header, name, contents)
            }
        };
        added?;
    }
    tar.into_inner()?.flush()
}

struct Job {
    data: Vec<u8>,
    last: bool,
    result: SyncSender<io::Result<Packed>>,
}

struct Packed {
    data: Vec<u8>,
    crc: crc32fast::Hasher,
    raw: u64,
}

/// Writes one GZ stream, compressing chunks on several threads.
struct GzWriter<W> {
    out: W,
    chunk: Vec<u8>,
    jobs: SyncSender<Job>,
    /// Results in order, some of them not finished yet.
    waiting: VecDeque<Receiver<io::Result<Packed>>>,
    most_waiting: usize,
    crc: crc32fast::Hasher,
    raw: u64,
}

impl<W: Write> GzWriter<W> {
    fn new<'scope>(
        mut out: W,
        level: Level,
        cores: usize,
        scope: &'scope Scope<'scope, '_>,
    ) -> io::Result<Self> {
        // No name and no time: both are in the TAR file inside, or those of the file itself.
        out.write_all(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255])?;
        let most_waiting = cores * 3;
        let (jobs, queue) = sync_channel::<Job>(most_waiting + 1);
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..cores {
            let queue = queue.clone();
            // The threads end when `jobs` is dropped.
            scope.spawn(move || {
                let mut deflater = Deflater::new(level);
                loop {
                    let job = queue.lock().unwrap().recv();
                    let Ok(job) = job else {
                        return;
                    };
                    let compressible = deflater.compressible(&job.data);
                    let packed = deflater.chunk(&job.data, job.last, compressible);
                    let _ = job.result.send(packed.map(|data| {
                        let mut crc = crc32fast::Hasher::new();
                        crc.update(&job.data);
                        Packed {
                            data,
                            crc,
                            raw: job.data.len() as u64,
                        }
                    }));
                }
            });
        }
        Ok(Self {
            out,
            chunk: Vec::with_capacity(CHUNK as usize),
            jobs,
            waiting: VecDeque::new(),
            most_waiting,
            crc: crc32fast::Hasher::new(),
            raw: 0,
        })
    }

    fn send(&mut self, last: bool) -> io::Result<()> {
        if self.waiting.len() == self.most_waiting {
            self.write_next()?;
        }
        let (result, receiver) = sync_channel(1);
        let data = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK as usize));
        self.waiting.push_back(receiver);
        self.jobs
            .send(Job { data, last, result })
            .map_err(|_| io::Error::other("stopped"))
    }

    fn write_next(&mut self) -> io::Result<()> {
        let Some(next) = self.waiting.pop_front() else {
            return Ok(());
        };
        let packed = next.recv().map_err(|_| io::Error::other("stopped"))??;
        self.crc.combine(&packed.crc);
        self.raw += packed.raw;
        self.out.write_all(&packed.data)
    }

    fn finish(mut self) -> io::Result<W> {
        self.send(true)?;
        while !self.waiting.is_empty() {
            self.write_next()?;
        }
        self.out.write_all(&self.crc.finalize().to_le_bytes())?;
        self.out.write_all(&(self.raw as u32).to_le_bytes())?;
        Ok(self.out)
    }
}

impl<W: Write> Write for GzWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // A full chunk is only sent when more follows, because the last one ends differently.
        if self.chunk.len() == CHUNK as usize {
            self.send(false)?;
        }
        let n = data.len().min(CHUNK as usize - self.chunk.len());
        self.chunk.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_cores_dont_take_more_memory() {
        const MB: u64 = 1 << 20;
        for (level, each, block, most) in [
            (Level::Fast, 10, 16, 1024),
            (Level::Normal, 94, 32, 1024),
            (Level::Best, 370, 64, 1536),
        ] {
            let (_, threads) = lzma(level, 256, block * MB);
            let used = u64::from(threads) * (each + block) + 2 * block;
            assert!(threads > 1 && used <= most, "{level:?}: {used} MB");
            assert_eq!(lzma(level, 1, block * MB).1, 1);
            assert!(lzma(level, 2, block * MB).1 == 2, "{level:?}");
        }
        // The library agrees about what a thread takes.
        for (level, each) in [(Level::Fast, 10), (Level::Normal, 94), (Level::Best, 370)] {
            let (preset, _) = lzma(level, 1, MB);
            let options = lzma_rust2::LzmaOptions::with_preset(preset);
            assert!(options.get_memory_usage() <= each << 10, "{level:?}");
        }
    }
}
