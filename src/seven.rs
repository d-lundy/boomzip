//! Reads 7z files. The `sevenz-rust2` library parses and decompresses; this decides what goes
//! where, and how many threads fit into memory.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::thread;

use sevenz::{ArchiveEntry, BlockDecoder, EncoderMethod};
use sevenz_rust2 as sevenz;

use crate::archive::{Archive, Entry, Kind, Place, Selection, place, reading};
use crate::error::At;
use crate::extract::Output;
use crate::lock::Password;
use crate::packing::MOST_MEMORY;
use crate::source::{Source, Watched};
use crate::{Error, Progress, Result, disk, name};

const SIGNATURE: [u8; 6] = [b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c];
const MOST_KB: usize = (MOST_MEMORY >> 10) as usize;
const NO_LIMIT: usize = usize::MAX >> 10;
const LONGEST_LINK: u64 = 4096;
const BUFFER: usize = 256 << 10;

/// The upper half of the attributes holds the Unix mode if this is set.
const HAS_MODE: u32 = 0x8000;
/// Between 1601 and 1970, in the 100-nanosecond steps Windows counts in.
const TO_1970: i64 = 116_444_736_000_000_000;

pub(crate) use sevenz::Archive as Reader;

pub(crate) fn is_start(start: &[u8]) -> bool {
    start.starts_with(&SIGNATURE)
}

fn sevenz_password(password: Option<&Password>) -> sevenz::Password {
    password.map_or_else(sevenz::Password::empty, |p| sevenz::Password::new(p.text()))
}

/// `locked` says whether the part that failed was opened with a password.
fn failed(path: &Path, what: &str, locked: bool, error: sevenz::Error) -> Error {
    use sevenz::Error as E;
    match error {
        E::PasswordRequired => Error::PasswordNeeded,
        E::MaxMemLimited { .. } => Error::TooMuchMemory,
        E::Io(e, _) | E::FileOpen(e, _) | E::MaybeBadPassword(e) => match reading(path, what, e) {
            Error::Damaged(_) if locked => Error::WrongPassword,
            other => other,
        },
        E::UnsupportedCompressionMethod(method) => Error::Unsupported(format!(
            "it uses {method} compression, which boomzip can’t open"
        )),
        E::Unsupported(_) | E::ExternalUnsupported | E::UnsupportedVersion { .. } => {
            Error::Unsupported("it uses a rare kind of 7z that boomzip can’t open".into())
        }
        _ if locked => Error::WrongPassword,
        _ => Error::damaged(what),
    }
}

pub(crate) fn open(
    source: &Source,
    path: &Path,
    password: Option<&Password>,
) -> Result<(Reader, Vec<Entry>)> {
    let what = "its list of contents can’t be read";
    let archive = Reader::read_with_memory_limit(
        &mut source.from(0),
        &sevenz_password(password),
        MOST_KB / 4,
    )
    .map_err(|e| failed(path, what, password.is_some(), e))?;

    let mut entries = Vec::with_capacity(archive.files.len());
    for (index, file) in archive.files.iter().enumerate() {
        if file.is_anti_item {
            continue;
        }
        let path = name::clean(&file.name)?;
        if path.is_empty() {
            continue;
        }
        let attributes = if file.has_windows_attributes {
            file.windows_attributes
        } else {
            0
        };
        let mode = (attributes & HAS_MODE != 0).then_some(attributes >> 16);
        let kind = if file.is_directory {
            Kind::Folder
        } else if mode.is_some_and(|m| m & 0o170_000 == 0o120_000) {
            Kind::Link
        } else {
            Kind::File
        };
        let modified = file.has_last_modified_date.then(|| {
            let ticks = u64::from(file.last_modified_date);
            i64::try_from(ticks).map(|t| (t - TO_1970).div_euclid(10_000_000))
        });
        entries.push(Entry {
            path,
            kind,
            size: file.size,
            modified: modified.and_then(|m| m.ok()),
            mode: mode.map(|m| m & 0o7777).filter(|&m| m != 0),
            locked: archive.is_file_encrypted(index),
            place: Place::Index(index),
        });
    }
    Ok((archive, entries))
}

/// How much memory a block's decoders ask for.
fn memory_of(archive: &Reader, block: usize) -> u64 {
    let word = |p: &[u8], at: usize| {
        p.get(at..at + 4).map_or(0, |b| {
            u32::from_le_bytes(b.try_into().expect("four bytes")).into()
        })
    };
    let coders = &archive.blocks[block].coders;
    let each = coders.iter().map(|coder| match coder.encoder_method_id() {
        EncoderMethod::ID_LZMA | EncoderMethod::ID_PPMD => word(coder.properties(), 1),
        EncoderMethod::ID_LZMA2 => coder.properties().first().map_or(0, |&b| dictionary(b)),
        _ => 16 << 20,
    });
    each.fold(1 << 20, u64::saturating_add)
}

/// LZMA2 stores its dictionary size in one byte.
fn dictionary(code: u8) -> u64 {
    match code {
        0..=39 => u64::from(2 | code & 1) << (code / 2 + 11),
        _ => u32::MAX.into(),
    }
}

/// How many threads can share one LZMA2 block without using too much memory.
///
/// The library decompresses independent pieces side by side, but holds each one in memory whole.
/// Some archives are a single piece of any size, so this looks at the pieces first.
fn threads_inside(source: &Source, archive: &Reader, block: usize, cores: usize) -> u32 {
    let [coder] = &archive.blocks[block].coders[..] else {
        return 1;
    };
    if coder.encoder_method_id() != EncoderMethod::ID_LZMA2 || cores < 2 {
        return 1;
    }
    let dictionary = coder.properties().first().map_or(0, |&b| dictionary(b));
    let stream = archive.stream_map.block_first_pack_stream_index()[block];
    let start = archive.stream_map.pack_stream_offsets().get(stream);
    let Some(start) = start.and_then(|s| s.checked_add(32 + archive.pack_pos())) else {
        return 1;
    };
    let end = start.saturating_add(archive.pack_sizes()[stream]);

    let (mut at, mut pieces) = (start, 0u64);
    let (mut piece, mut largest) = (0u64, 0u64);
    let mut head = [0; 5];
    while at < end {
        if source.read_exact_at(&mut head, at).is_err() {
            return 1;
        }
        let control = head[0];
        // 0 ends the data. 1 and 0xe0 and up don't refer to anything before them.
        if control == 0 {
            break;
        }
        if control == 1 || control >= 0xe0 {
            pieces += 1;
            piece = 0;
        }
        let low = u64::from(u16::from_be_bytes([head[1], head[2]])) + 1;
        let packed = u64::from(u16::from_be_bytes([head[3], head[4]])) + 1;
        if control >= 0x80 {
            piece += (u64::from(control & 0x1f) << 16) + low;
            at += 5 + u64::from(control >= 0xc0) + packed;
        } else {
            piece += low;
            at += 3 + low;
        }
        largest = largest.max(piece);
        // Every thread can hold one piece packed, one unpacked, and a dictionary.
        if (largest * 2 + dictionary) * 2 > MOST_MEMORY {
            return 1;
        }
    }
    let fit = MOST_MEMORY / (largest * 2 + dictionary).max(1);
    fit.min(cores as u64).min(pieces.max(1)) as u32
}

/// Decompresses one block and passes each wanted file to `each`, in the order of the archive.
///
/// `wanted` holds file indexes, sorted.
#[allow(clippy::too_many_arguments)]
fn block(
    source: &Source,
    path: &Path,
    archive: &Reader,
    block: usize,
    wanted: &[usize],
    password: &sevenz::Password,
    progress: &Progress,
    threads: u32,
    each: &mut dyn FnMut(usize, &ArchiveEntry, &mut dyn std::io::Read) -> Result<()>,
) -> Result<()> {
    let mut input = std::io::BufReader::with_capacity(BUFFER, source.from(0));
    let locked = archive.blocks[block]
        .coders
        .iter()
        .any(|c| c.encoder_method_id() == EncoderMethod::ID_AES256_SHA256);
    if locked && password.is_empty() {
        return Err(Error::PasswordNeeded);
    }
    let limit = match threads {
        1 => usize::try_from(progress.most_memory() >> 10).unwrap_or(NO_LIMIT),
        _ => NO_LIMIT,
    };
    let decoder =
        BlockDecoder::new_with_memory_limit(threads, limit, block, archive, password, &mut input);
    let mut index = archive.stream_map.block_first_file_index[block];
    let mut wanted = wanted.iter().copied().peekable();
    let mut failure = None;
    let result = decoder.for_each_entries(&mut |file, reader| {
        let this = index;
        index += 1;
        let mut reader = Watched {
            inner: reader,
            progress,
        };
        let done = if wanted.peek() == Some(&this) {
            wanted.next();
            each(this, file, &mut reader)
        } else {
            // What comes after depends on it, so it has to be read.
            std::io::copy(&mut reader, &mut std::io::sink())
                .map(drop)
                .map_err(|e| reading(path, "its contents can’t be read", e))
        };
        match done {
            Ok(()) => Ok(wanted.peek().is_some()),
            Err(error) => {
                failure = Some(error);
                Err(sevenz::Error::Other("stopped".into()))
            }
        }
    });
    match (failure, result) {
        (Some(Error::Damaged(_)), _) if locked => Err(Error::WrongPassword),
        (Some(error), _) => Err(error),
        (None, Err(e)) => Err(failed(path, "its contents can’t be read", locked, e)),
        (None, Ok(_)) if wanted.peek().is_some() => {
            Err(Error::damaged("its contents can’t be read"))
        }
        (None, Ok(_)) => Ok(()),
    }
}

/// Runs `each` for the wanted files of all blocks, several blocks at a time.
fn blocks(
    archive: &Archive,
    reader: &Reader,
    wanted: &[usize],
    progress: &Progress,
    each: &(dyn Fn(usize, &ArchiveEntry, &mut dyn std::io::Read) -> Result<()> + Sync),
) -> Result<()> {
    let password = archive.password();
    let password = sevenz_password(password.as_ref());
    let mut jobs: Vec<(usize, &[usize])> = Vec::new();
    let mut total = 0u64;
    for group in wanted.chunk_by(|&a, &b| block_of(reader, a) == block_of(reader, b)) {
        let Some(block) = block_of(reader, group[0]) else {
            continue;
        };
        let first = reader.stream_map.block_first_file_index[block];
        let last = *group.last().expect("groups are not empty");
        let sizes = reader.files[first..=last].iter().map(|f| f.size);
        total = sizes.fold(total, u64::saturating_add);
        jobs.push((block, group));
    }
    progress.begin(total);

    let cores = thread::available_parallelism().map_or(4, |n| n.get());
    let most = jobs
        .iter()
        .map(|&(block, _)| memory_of(reader, block))
        .max();
    let fit = (MOST_MEMORY / most.unwrap_or(1)).clamp(1, cores as u64) as usize;
    let workers = fit.min(jobs.len());

    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failure = Mutex::new(None);
    let work = || {
        while !stop.load(Relaxed) {
            let Some(&(number, wanted)) = jobs.get(next.fetch_add(1, Relaxed)) else {
                return;
            };
            let threads = if workers == 1 {
                threads_inside(&archive.source, reader, number, cores)
            } else {
                1
            };
            let mut each = |index, file: &ArchiveEntry, data: &mut dyn std::io::Read| {
                if stop.load(Relaxed) {
                    return Err(Error::Cancelled);
                }
                each(index, file, data)
            };
            if let Err(error) = block(
                &archive.source,
                &archive.path,
                reader,
                number,
                wanted,
                &password,
                progress,
                threads,
                &mut each,
            ) {
                let mut failure = failure.lock().unwrap();
                if !stop.swap(true, Relaxed) {
                    *failure = Some(error);
                }
            }
        }
    };
    thread::scope(|scope| {
        for _ in 1..workers {
            scope.spawn(work);
        }
        work();
    });
    failure.into_inner().unwrap().map_or(Ok(()), Err)
}

pub(crate) fn block_of(reader: &Reader, file: usize) -> Option<usize> {
    reader.stream_map.file_block_index.get(file).copied()?
}

/// Unpacks some files of one block. `wanted` holds file indexes, sorted.
pub(crate) fn one_block(
    archive: &Archive,
    reader: &Reader,
    number: usize,
    wanted: &[usize],
    password: Option<Password>,
    progress: &Progress,
    each: &mut dyn FnMut(&mut dyn std::io::Read) -> Result<()>,
) -> Result<()> {
    let password = sevenz_password(password.as_ref());
    let mut each = |_, _: &ArchiveEntry, data: &mut dyn std::io::Read| each(data);
    let (source, path) = (&archive.source, &archive.path);
    block(
        source, path, reader, number, wanted, &password, progress, 1, &mut each,
    )
}

/// Whether even the list of contents needs the password.
pub(crate) fn hides_names(source: &Source) -> bool {
    let list = Reader::read_with_memory_limit(
        &mut source.from(0),
        &sevenz::Password::empty(),
        MOST_KB / 4,
    );
    matches!(list, Err(sevenz::Error::PasswordRequired))
}

pub(crate) fn extract(
    archive: &Archive,
    reader: &Reader,
    selection: Option<&Selection>,
    output: &mut Output,
    progress: &Progress,
) -> Result<()> {
    let mut places = std::collections::HashMap::new();
    let mut total = 0u64;
    for entry in &archive.entries {
        let Some(at) = place(selection, &entry.path) else {
            continue;
        };
        if entry.locked && archive.password().is_none() {
            return Err(Error::PasswordNeeded);
        }
        if entry.kind == Kind::Folder {
            output.folder(at, entry.mode, entry.modified)?;
            continue;
        }
        output.parent_of(at)?;
        total = total.saturating_add(entry.size);
        let index = entry.place.index();
        if reader.files[index].has_stream {
            places.insert(index, (at, entry));
        } else {
            let new = output.file(at, entry.mode)?;
            output.seal(new, entry.modified)?;
        }
    }
    disk::require_space(output.destination(), total)?;
    let mut wanted: Vec<usize> = places.keys().copied().collect();
    wanted.sort_unstable();

    let links = Mutex::new(Vec::new());
    let shared = &*output;
    blocks(archive, reader, &wanted, progress, &|index, _, data| {
        let (at, entry) = places[&index];
        let read = |e| reading(&archive.path, &format!("“{}” can’t be read", entry.path), e);
        if entry.kind == Kind::Link {
            if entry.size > LONGEST_LINK {
                return Err(Error::damaged(format!("the link “{at}” is too long")));
            }
            let mut target = Vec::new();
            data.read_to_end(&mut target).map_err(read)?;
            links.lock().unwrap().push((index, target));
            return Ok(());
        }
        let mut new = shared.file(at, entry.mode)?;
        copy(data, |bytes| {
            std::io::Write::write_all(&mut new.file, bytes).at(&new.path)
        })
        .map_err(|e| e.into_error(read))?;
        shared.seal(new, entry.modified)
    })?;
    let mut links = links.into_inner().unwrap();
    links.sort_unstable();
    for (index, target) in links {
        output.link(places[&index].0, &target)?;
    }
    Ok(())
}

pub(crate) fn test(archive: &Archive, reader: &Reader, progress: &Progress) -> Result<()> {
    test_some(archive, reader, |_| true, progress)
}

/// Reads the files whose indexes are wanted.
pub(crate) fn test_some(
    archive: &Archive,
    reader: &Reader,
    is_wanted: impl Fn(usize) -> bool,
    progress: &Progress,
) -> Result<()> {
    let mut wanted: Vec<usize> = archive.entries.iter().map(|e| e.place.index()).collect();
    wanted.retain(|&index| reader.files[index].has_stream && is_wanted(index));
    blocks(archive, reader, &wanted, progress, &|_, file, data| {
        let read = |e| reading(&archive.path, &format!("“{}” can’t be read", file.name), e);
        copy(data, |_| Ok(()))
            .map(drop)
            .map_err(|e| e.into_error(read))
    })
}

/// The damaged items, and how many others are good.
pub(crate) fn damaged(
    archive: &Archive,
    reader: &Reader,
    progress: &Progress,
) -> Result<(Vec<String>, usize)> {
    let mut files: Vec<_> = archive.entries.iter().collect();
    files.retain(|e| e.kind != Kind::Folder);
    let mut wanted: Vec<usize> = files.iter().map(|e| e.place.index()).collect();
    wanted.retain(|&index| reader.files[index].has_stream);
    // The library stops at the first wrong checksum, so this compares them itself.
    let mut unchecked = reader.clone();
    for file in &mut unchecked.files {
        file.has_crc = false;
    }
    // Which files were read, and whether they are good.
    let read_files = Mutex::new(std::collections::HashMap::new());
    let run = |wanted: &[usize]| {
        let result = blocks(archive, &unchecked, wanted, progress, &|index, _, data| {
            let read = |e| reading(&archive.path, "", e);
            let mut crc = crc32fast::Hasher::new();
            let result = copy(data, |bytes| {
                crc.update(bytes);
                Ok(())
            });
            let file = &reader.files[index];
            let is_good = match result.map_err(|e| e.into_error(read)) {
                Ok(_) => !file.has_crc || u64::from(crc.finalize()) == file.crc,
                Err(Error::Damaged(_)) => false,
                Err(error) => return Err(error),
            };
            read_files.lock().unwrap().insert(index, is_good);
            Ok(())
        });
        match result {
            Ok(()) => Ok(true),
            Err(Error::Damaged(_)) => Ok(false),
            Err(error) => Err(error),
        }
    };
    if !run(&wanted)? {
        // A whole block is unreadable, which stopped the others too.
        wanted.retain(|index| !read_files.lock().unwrap().contains_key(index));
        for group in wanted.chunk_by(|&a, &b| block_of(reader, a) == block_of(reader, b)) {
            if !run(group)? {
                for index in group {
                    read_files.lock().unwrap().entry(*index).or_insert(false);
                }
            }
        }
    }
    let read_files = read_files.into_inner().unwrap();
    let is_bad = |e: &&&Entry| read_files.get(&e.place.index()) == Some(&false);
    let bad: Vec<_> = files
        .iter()
        .filter(is_bad)
        .map(|e| e.path.clone())
        .collect();
    let good = files.len() - bad.len();
    Ok((bad, good))
}

pub(crate) use crate::tarball::copy;
