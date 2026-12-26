//! Makes ZIP files, using every processor core.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::thread;

use crate::create::{CHUNK, Options, Source, What};
use crate::deflate::Deflater;
use crate::error::At;
use crate::lock::{Locker, Password};
use crate::zip_writer::{DEFLATED, Item, STORED, ZipWriter};
use crate::{Error, Progress, Result, attributes, sys};

/// Files are cut into chunks. Workers read and compress chunks on their own, and the calling
/// thread writes the results in order. Chunks don't refer to each other, so a file that changes
/// while it is read can never produce an archive that fails to open.
pub(crate) fn write(
    work: &Path,
    file: File,
    sources: &[Source],
    options: &Options,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let mut zip = ZipWriter::new(BufWriter::with_capacity(1 << 18, file));
    add(&mut zip, work, sources, options, progress, notes)?;
    zip.finish().at(work)?;
    Ok(())
}

pub(crate) fn add(
    zip: &mut ZipWriter<BufWriter<File>>,
    work: &Path,
    sources: &[Source],
    options: &Options,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let chunks: u64 = sources.iter().map(Source::chunks).sum();
    let cores = thread::available_parallelism().map_or(4, |n| n.get());
    let workers = cores.min(usize::try_from(chunks).unwrap_or(cores));
    let queue = Queue::new(sources, options, workers * 3);

    thread::scope(|scope| {
        // Stops the workers however this ends, so the scope can't wait forever.
        let _stop = StopOnDrop(&queue);
        for _ in 0..workers {
            scope.spawn(|| queue.work());
        }
        for source in sources {
            progress.check()?;
            let item = Item {
                name: &source.name,
                mode: source.mode,
                modified: source.modified,
                locked: options.password.is_some() && !matches!(source.what, What::Folder),
            };
            match &source.what {
                What::Folder => {
                    zip.add(item, STORED, 0, 0, b"").at(work)?;
                    let extra = attributes_of(source, options.password.as_ref())?;
                    add_attributes(zip, work, source, extra, notes)?;
                }
                What::Link { target } => {
                    let crc = crc32fast::hash(target);
                    let raw = target.len() as u64;
                    let data = match &options.password {
                        Some(password) => lock_all(password, target.clone()).at(work)?,
                        None => target.clone(),
                    };
                    zip.add(item, STORED, crc, raw, &data).at(work)?;
                }
                What::File { size } => {
                    let mut changed = false;
                    let mut extra = Extra::None;
                    if source.chunks() == 1 {
                        let block = queue.next(progress)?;
                        zip.add(item, block.method, block.crc, block.raw, &block.data)
                            .at(work)?;
                        progress.add(block.raw);
                        changed |= block.changed;
                        extra = block.extra;
                    } else {
                        let open = zip.open(item, DEFLATED, *size).at(work)?;
                        let mut crc = crc32fast::Hasher::new();
                        let mut raw = 0;
                        let mut locker = None;
                        for _ in 0..source.chunks() {
                            let mut block = queue.next(progress)?;
                            if let Some((new, start)) = block.locker.take() {
                                zip.data(&start).at(work)?;
                                locker = Some(new);
                            }
                            if let Some(locker) = &mut locker {
                                locker.lock(&mut block.data);
                            }
                            zip.data(&block.data).at(work)?;
                            crc.combine(&crc32fast::Hasher::new_with_initial_len(
                                block.crc, block.raw,
                            ));
                            raw += block.raw;
                            progress.add(block.raw);
                            changed |= block.changed;
                            if !matches!(block.extra, Extra::None) {
                                extra = block.extra;
                            }
                        }
                        if let Some(locker) = locker {
                            zip.data(&locker.finish()).at(work)?;
                        }
                        zip.close(open, crc.finalize(), raw).at(work)?;
                    }
                    if changed {
                        source.note_change(notes);
                    }
                    add_attributes(zip, work, source, extra, notes)?;
                }
            }
        }
        Ok(())
    })
}

/// The hidden item for a file's tags, comments and other attributes.
enum Extra {
    None,
    Some { crc: u32, raw: u64, data: Vec<u8> },
    TooLarge,
}

fn attributes_of(source: &Source, password: Option<&Password>) -> Result<Extra> {
    // No other system understands these files.
    if !cfg!(target_os = "macos") {
        return Ok(Extra::None);
    }
    let all = attributes::of(&source.path);
    if all.is_empty() {
        return Ok(Extra::None);
    }
    if attributes::size(&all) > attributes::MOST {
        return Ok(Extra::TooLarge);
    }
    let mut data = attributes::to_apple_double(&all);
    let (crc, raw) = (crc32fast::hash(&data), data.len() as u64);
    if let Some(password) = password {
        data = lock_all(password, data).at(&source.path)?;
    }
    Ok(Extra::Some { crc, raw, data })
}

fn add_attributes(
    zip: &mut ZipWriter<BufWriter<File>>,
    work: &Path,
    source: &Source,
    extra: Extra,
    notes: &mut Vec<String>,
) -> Result<()> {
    match extra {
        Extra::None => {}
        Extra::TooLarge => source.note_attributes(notes),
        Extra::Some { crc, raw, data } => {
            let item = Item {
                name: &attributes::companion(&source.name),
                mode: 0o100_644,
                modified: source.modified,
                locked: data.len() as u64 != raw,
            };
            zip.add(item, STORED, crc, raw, &data).at(work)?;
        }
    }
    Ok(())
}

/// One compressed chunk.
struct Block {
    data: Vec<u8>,
    method: u16,
    crc: u32,
    raw: u64,
    changed: bool,
    /// With the first chunk of a file.
    extra: Extra,
    /// Encrypts this chunk and those after it, for a file of several chunks.
    locker: Option<(Locker, Vec<u8>)>,
}

/// Encrypts a whole item.
fn lock_all(password: &Password, mut data: Vec<u8>) -> io::Result<Vec<u8>> {
    let (mut locker, mut out) = Locker::new(password)?;
    locker.lock(&mut data);
    out.append(&mut data);
    out.extend(locker.finish());
    Ok(out)
}

struct Job {
    number: u64,
    source: usize,
    chunk: u64,
}

/// Hands out chunks in order and takes results back in any order.
struct Queue<'a> {
    sources: &'a [Source],
    options: &'a Options,
    /// How many chunks may be in memory at once.
    limit: usize,
    state: Mutex<State>,
    room: Condvar,
    arrived: Condvar,
}

struct State {
    source: usize,
    chunk: u64,
    /// The number of the first chunk in `blocks`.
    first: u64,
    blocks: VecDeque<Option<Result<Block>>>,
    stopped: bool,
}

struct StopOnDrop<'a, 'b>(&'a Queue<'b>);

impl Drop for StopOnDrop<'_, '_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().stopped = true;
        self.0.room.notify_all();
    }
}

impl<'a> Queue<'a> {
    fn new(sources: &'a [Source], options: &'a Options, limit: usize) -> Self {
        Self {
            sources,
            options,
            limit,
            state: Mutex::new(State {
                source: 0,
                chunk: 0,
                first: 0,
                blocks: VecDeque::with_capacity(limit),
                stopped: false,
            }),
            room: Condvar::new(),
            arrived: Condvar::new(),
        }
    }

    fn take(&self) -> Option<Job> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.stopped {
                return None;
            }
            while state.chunk == self.sources.get(state.source)?.chunks() {
                state.source += 1;
                state.chunk = 0;
            }
            if state.blocks.len() < self.limit {
                let job = Job {
                    number: state.first + state.blocks.len() as u64,
                    source: state.source,
                    chunk: state.chunk,
                };
                state.chunk += 1;
                state.blocks.push_back(None);
                return Some(job);
            }
            state = self.room.wait(state).unwrap();
        }
    }

    fn work(&self) {
        let mut packer = Packer::new(self.options);
        while let Some(job) = self.take() {
            let block = packer.pack(&self.sources[job.source], job.chunk);
            let mut state = self.state.lock().unwrap();
            let index = (job.number - state.first) as usize;
            state.blocks[index] = Some(block);
            if index == 0 {
                self.arrived.notify_one();
            }
        }
    }

    /// The next chunk in order.
    fn next(&self, progress: &Progress) -> Result<Block> {
        progress.check()?;
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(Some(_)) = state.blocks.front() {
                state.first += 1;
                let block = state.blocks.pop_front().flatten().expect("checked above");
                self.room.notify_one();
                return block;
            }
            state = self.arrived.wait(state).unwrap();
        }
    }
}

/// One worker's buffers and compressors, reused for every chunk.
struct Packer<'a> {
    input: Vec<u8>,
    deflater: Deflater,
    password: Option<&'a Password>,
    /// The last file read, so a large file is not opened again for each chunk.
    open: Option<(PathBuf, File)>,
}

impl<'a> Packer<'a> {
    fn new(options: &'a Options) -> Self {
        Self {
            input: Vec::new(),
            deflater: Deflater::new(options.level),
            password: options.password.as_ref(),
            open: None,
        }
    }

    fn pack(&mut self, source: &Source, chunk: u64) -> Result<Block> {
        let What::File { size } = source.what else {
            unreachable!("only files have chunks")
        };
        let path = &source.path;
        let (single, last) = (source.chunks() == 1, chunk + 1 == source.chunks());
        let start = chunk * CHUNK;
        let changed = self.read(
            source,
            start,
            size.saturating_sub(start).min(CHUNK) as usize,
        )?;

        let mut block = Block {
            data: Vec::new(),
            method: DEFLATED,
            crc: crc32fast::hash(&self.input),
            raw: self.input.len() as u64,
            changed,
            extra: if chunk == 0 {
                attributes_of(source, self.password)?
            } else {
                Extra::None
            },
            locker: None,
        };
        let compressible = self.deflater.compressible(&self.input);
        if compressible || !single {
            block.data = self
                .deflater
                .chunk(&self.input, last, compressible)
                .at(path)?;
        }
        if single && (!compressible || block.data.len() >= self.input.len()) {
            block.method = STORED;
            block.data = self.input.clone();
        }
        if let Some(password) = self.password {
            if single {
                block.data = lock_all(password, block.data).at(path)?;
            } else if chunk == 0 {
                block.locker = Some(Locker::new(password).at(path)?);
            }
        }
        Ok(block)
    }

    /// Fills `input`. Returns whether the file is no longer the one that was listed.
    fn read(&mut self, source: &Source, start: u64, length: usize) -> Result<bool> {
        let path = &source.path;
        if self.open.as_ref().is_none_or(|(open, _)| open != path) {
            self.open = None;
            // A file that was swapped for a link or a pipe since it was listed must not be used.
            let file = sys::open_read_no_link(path).at(path)?;
            self.open = Some((path.clone(), file));
        }
        let (_, file) = self.open.as_ref().expect("opened above");
        self.input.resize(length, 0);
        let mut filled = 0;
        while filled < length {
            match sys::read_at(file, &mut self.input[filled..], start + filled as u64) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(Error::io(path, e)),
            }
        }
        self.input.truncate(filled);
        Ok(filled != length || source.changed(file).at(path)?)
    }
}
