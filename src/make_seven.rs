//! Makes 7z files, using every processor core.
//!
//! Files with the same ending are packed together in blocks, which makes them smaller. Blocks are
//! compressed side by side and can also be opened side by side. A large file gets its own block.

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::thread;

use sevenz::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, NtTime, PreparedBlock};
use sevenz_rust2 as sevenz;

use crate::create::{Contents, Level, Options, Source, Troubles, What};
use crate::error::At;
use crate::make_tar::lzma;
use crate::{Error, Progress, Result};

const HAS_MODE: u32 = 0x8000;
const IS_FOLDER: u32 = 0x10;
const IS_FILE: u32 = 0x20;
const READ_ONLY: u32 = 1;
const TO_1970: i64 = 116_444_736_000_000_000;

fn entry(source: &Source) -> ArchiveEntry {
    let name = String::from_utf8_lossy(&source.name);
    let mut entry = ArchiveEntry::new_file(name.trim_end_matches('/'));
    entry.is_directory = matches!(source.what, What::Folder);
    entry.has_stream = match &source.what {
        What::Folder => false,
        What::File { size } => *size > 0,
        What::Link { target } => !target.is_empty(),
    };
    let ticks = source.modified.checked_mul(10_000_000);
    let ticks = ticks.and_then(|t| u64::try_from(t.checked_add(TO_1970)?).ok());
    if let Some(ticks) = ticks {
        entry.has_last_modified_date = true;
        entry.last_modified_date = NtTime::new(ticks);
    }
    let kind = if entry.is_directory {
        IS_FOLDER
    } else {
        IS_FILE
    };
    let read_only = if source.mode & 0o200 == 0 {
        READ_ONLY
    } else {
        0
    };
    entry.has_windows_attributes = true;
    entry.windows_attributes = source.mode << 16 | HAS_MODE | kind | read_only;
    entry
}

/// What a file or link holds.
enum Data<'a> {
    File(Contents<'a>),
    Link(&'a [u8]),
}

impl<'a> Data<'a> {
    fn of(source: &'a Source, progress: &'a Progress, troubles: &'a Troubles) -> Self {
        match &source.what {
            What::Link { target } => Self::Link(target),
            _ => Self::File(Contents::new(source, progress, troubles).uncounted()),
        }
    }
}

impl io::Read for Data<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buffer),
            Self::Link(target) => target.read(buffer),
        }
    }
}

fn ending(source: &Source) -> &[u8] {
    let name = source
        .name
        .rsplit(|&b| b == b'/')
        .next()
        .unwrap_or_default();
    match name.iter().rposition(|&b| b == b'.') {
        Some(dot) if dot > 0 => &name[dot..],
        _ => b"",
    }
}

pub(crate) fn failed(work: &Path, troubles: &Troubles, error: sevenz::Error) -> Error {
    let error = match error {
        sevenz::Error::Io(error, _) => error,
        other => io::Error::other(other.to_string()),
    };
    troubles.explain(work, error)
}

pub(crate) fn write(
    work: &Path,
    file: File,
    sources: Vec<Source>,
    options: &Options,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let troubles = Troubles::default();
    let result = start(file, options, progress).and_then(|mut seven| {
        add(&mut seven, sources, options, progress, &troubles)?;
        Ok(seven)
    });
    let seven = result.map_err(|e| failed(work, &troubles, e))?;
    seven.finish().at(work)?;
    notes.append(&mut troubles.notes.lock().unwrap());
    Ok(())
}

/// How to compress one block, and how to compress a large file or the list of contents.
struct Methods {
    one: Vec<EncoderConfiguration>,
    large: Vec<EncoderConfiguration>,
    block_size: u64,
    threads: u32,
}

fn methods(options: &Options, progress: &Progress) -> Methods {
    let cores = thread::available_parallelism().map_or(4, |n| n.get());
    // Smaller blocks open faster, larger ones save more space.
    let block_size: u64 = match options.level {
        Level::Fast => 16 << 20,
        Level::Normal => 32 << 20,
        Level::Best => 64 << 20,
    };
    let (preset, threads) = lzma(options.level, cores, block_size);
    let lock = options.password.as_ref().map(|password| {
        let password = sevenz::Password::new(password.text());
        EncoderConfiguration::from(sevenz::encoder_options::AesEncoderOptions::new(password))
    });
    let methods = |lzma: sevenz::encoder_options::Lzma2Options| -> Vec<EncoderConfiguration> {
        lock.iter().cloned().chain([lzma.into()]).collect()
    };
    // It reads far ahead, so it counts what it has compressed, not what was read.
    let watched = |mut lzma: sevenz::encoder_options::Lzma2Options| {
        lzma.set_progress(progress.counter());
        lzma.set_cancellation(progress.stop_flag());
        methods(lzma)
    };
    Methods {
        one: watched(sevenz::encoder_options::Lzma2Options::from_level(preset)),
        large: watched(sevenz::encoder_options::Lzma2Options::from_level_mt(
            preset, threads, block_size,
        )),
        block_size,
        threads,
    }
}

type Outcome<T> = std::result::Result<T, sevenz::Error>;

/// Begins a new archive.
pub(crate) fn start(
    file: File,
    options: &Options,
    progress: &Progress,
) -> Outcome<ArchiveWriter<File>> {
    let mut seven = ArchiveWriter::new(file)?;
    seven.set_encrypt_header(options.hide_names && options.password.is_some());
    seven.set_content_methods(methods(options, progress).large);
    Ok(seven)
}

pub(crate) fn add(
    seven: &mut ArchiveWriter<File>,
    sources: Vec<Source>,
    options: &Options,
    progress: &Progress,
    troubles: &Troubles,
) -> Outcome<()> {
    let Methods {
        one,
        block_size,
        threads,
        ..
    } = methods(options, progress);
    let one = Arc::new(one);

    // Folders and empty files have no data and come first.
    let (mut full, empty): (Vec<_>, Vec<_>) = sources.iter().partition(|s| entry(s).has_stream);
    full.sort_by(|a, b| (ending(a), &a.name).cmp(&(ending(b), &b.name)));
    for source in empty {
        seven.push_archive_entry(entry(source), None::<&[u8]>)?;
    }

    let mut blocks: Vec<&[&Source]> = Vec::new();
    let mut rest = &full[..];
    while !rest.is_empty() {
        let (mut count, mut size) = (0, 0u64);
        while let Some(source) = rest.get(count)
            && (count == 0 || size + source.size() <= block_size)
        {
            size += source.size();
            count += 1;
        }
        let (block, later) = rest.split_at(count);
        blocks.push(block);
        rest = later;
    }

    thread::scope(|scope| -> Outcome<()> {
        let mut waiting: VecDeque<_> = VecDeque::new();
        type Finished = Outcome<PreparedBlock>;
        for block in blocks {
            if let [large] = block
                && large.size() > block_size
            {
                for next in waiting.drain(..) {
                    seven.push_prepared_block(finished(next)?)?;
                }
                seven
                    .push_archive_entry(entry(large), Some(Data::of(large, progress, troubles)))?;
                continue;
            }
            if waiting.len() == threads as usize {
                let next = waiting.pop_front().expect("not empty");
                seven.push_prepared_block(finished(next)?)?;
            }
            let (sender, receiver) = sync_channel::<Finished>(1);
            let one = one.clone();
            scope.spawn(move || {
                let entries = block.iter().map(|s| entry(s)).collect();
                let data = block.iter().map(|s| Data::of(s, progress, troubles).into());
                let data = data.collect();
                let _ = sender.send(sevenz::prepare_block(one, entries, data));
            });
            waiting.push_back(receiver);
        }
        for next in waiting {
            seven.push_prepared_block(finished(next)?)?;
        }
        Ok(())
    })
}

fn finished(block: std::sync::mpsc::Receiver<Outcome<PreparedBlock>>) -> Outcome<PreparedBlock> {
    block
        .recv()
        .unwrap_or_else(|_| Err(sevenz::Error::Other("stopped".into())))
}
