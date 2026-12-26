//! Changes 7z files. Blocks that stay whole are copied as they are. A block that loses some of
//! its files is packed again, because its contents depend on each other.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread;

use sevenz_rust2 as sevenz;

use crate::archive::Archive;
use crate::create::{Options, Source as Input, Troubles};
use crate::edit::{Fate, Fates};
use crate::error::At;
use crate::source::Watched;
use crate::{Error, Progress, Result, make_seven, name, seven};

/// Contents that another thread unpacks. An empty piece ends each file.
struct Piped<'a>(&'a Receiver<Vec<u8>>, Vec<u8>, usize, bool);

impl Read for Piped<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Self(pieces, piece, used, has_ended) = self;
        if *has_ended || buffer.is_empty() {
            return Ok(0);
        }
        if *used == piece.len() {
            *piece = pieces.recv().map_err(|_| io::Error::other("stopped"))?;
            *used = 0;
            *has_ended = piece.is_empty();
        }
        let n = buffer.len().min(piece.len() - *used);
        buffer[..n].copy_from_slice(&piece[*used..*used + n]);
        *used += n;
        Ok(n)
    }
}

impl<R: Seek> Seek for Watched<'_, R> {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}

#[expect(clippy::too_many_arguments, reason = "all of them describe the change")]
/// `options` has the password and whether to hide the names.
pub(crate) fn write(
    archive: &Archive,
    reader: &seven::Reader,
    fates: &Fates,
    new: Vec<Input>,
    options: &Options,
    work: &Path,
    progress: &Progress,
    notes: &mut Vec<String>,
) -> Result<()> {
    let troubles = Troubles::default();
    let failed = |e| make_seven::failed(work, &troubles, e);
    let file = File::create_new(work).at(work)?;
    let mut out = make_seven::start(file, options, progress).map_err(failed)?;

    // The new name of each file, or `None` if it goes.
    let mut names = Vec::with_capacity(reader.files.len());
    for file in &reader.files {
        names.push(match fates.of(&name::clean(&file.name)?) {
            Fate::Gone => None,
            Fate::Stays => Some(file.name.clone()),
            Fate::Renamed(new) => Some(new),
        });
    }
    let mut blocks = vec![Vec::new(); reader.blocks.len()];
    for (index, file) in reader.files.iter().enumerate() {
        match seven::block_of(reader, index) {
            Some(block) if file.has_stream => blocks[block].push(index),
            _ => {
                if let Some(name) = &names[index] {
                    let mut entry = file.clone();
                    entry.name.clone_from(name);
                    out.push_archive_entry(entry, None::<&[u8]>)
                        .map_err(failed)?;
                }
            }
        }
    }

    let added: u64 = new.iter().map(Input::size).sum();
    progress.begin(archive.source.length().saturating_add(added));
    // What has to be read again to be sure of it.
    let mut fresh = HashSet::new();
    for (number, files) in blocks.iter().enumerate() {
        progress.check()?;
        let kept: Vec<usize> = files
            .iter()
            .copied()
            .filter(|&i| names[i].is_some())
            .collect();
        if kept.is_empty() {
            continue;
        }
        if kept.len() == files.len() && files.iter().all(|&i| reader.files[i].has_crc) {
            let mut from = Watched {
                inner: archive.source.from(0),
                progress,
            };
            let mut next = kept.iter().map(|&i| names[i].clone().expect("it is kept"));
            let copied = out.push_raw_block(reader, number, &mut from, |_| {
                next.next().unwrap_or_default()
            });
            copied.map_err(|e| progress.check().err().unwrap_or_else(|| failed(e)))?;
            continue;
        }
        let entries: Vec<_> = kept
            .iter()
            .map(|&index| sevenz::ArchiveEntry {
                name: names[index].clone().expect("it is kept"),
                ..reader.files[index].clone()
            })
            .collect();
        fresh.extend(entries.iter().map(|e| e.name.clone()));
        let password = archive.password();
        thread::scope(|scope| {
            let (sender, pieces) = sync_channel::<Vec<u8>>(8);
            let unpacking = scope.spawn(move || {
                let send = |piece| sender.send(piece).map_err(|_| Error::Cancelled);
                seven::one_block(
                    archive,
                    reader,
                    number,
                    &kept,
                    password,
                    progress,
                    &mut |data| {
                        seven::copy(data, |bytes| send(bytes.to_vec())).map_err(|e| {
                            e.into_error(|e| {
                                crate::archive::reading(
                                    &archive.path,
                                    "its contents can’t be read",
                                    e,
                                )
                            })
                        })?;
                        send(Vec::new())
                    },
                )
            });
            let readers = entries
                .iter()
                .map(|_| Piped(&pieces, Vec::new(), 0, false).into());
            let readers = readers.collect();
            let packed = out.push_archive_entries(entries, readers).map(drop);
            drop(pieces);
            let unpacked = unpacking.join().unwrap_or(Err(Error::Changed));
            match (unpacked, packed) {
                // It stopped because nobody listens any more.
                (Err(Error::Cancelled), Err(error)) if progress.check().is_ok() => {
                    Err(failed(error))
                }
                (Err(error), _) => Err(error),
                (Ok(()), packed) => packed.map_err(failed),
            }
        })?;
    }

    let mut expected: Vec<(String, u64)> = Vec::new();
    for (file, name) in reader.files.iter().zip(names) {
        expected.extend(name.map(|name| (name, file.size)));
    }
    for input in &new {
        let name = String::from_utf8_lossy(&input.name);
        let name = name.trim_end_matches('/').to_owned();
        expected.push((name.clone(), input.size()));
        fresh.insert(name);
    }
    make_seven::add(&mut out, new, options, progress, &troubles).map_err(failed)?;
    let file = out.finish().at(work)?;
    file.sync_all().at(work)?;
    drop(file);
    notes.append(&mut troubles.notes.lock().unwrap());
    check(archive, expected, &fresh, options, work)
}

/// Opens the new archive, compares its list and reads everything that was packed.
fn check(
    archive: &Archive,
    mut expected: Vec<(String, u64)>,
    fresh: &HashSet<String>,
    options: &Options,
    work: &Path,
) -> Result<()> {
    let quiet = Progress::new();
    if archive.is_roomy() {
        quiet.allow_memory();
    }
    let made = Archive::open(work, options.password.as_ref(), &quiet)?;
    let reader = made.seven().ok_or(Error::Changed)?;
    let mut found: Vec<_> = reader
        .files
        .iter()
        .map(|f| (f.name.clone(), f.size))
        .collect();
    found.sort_unstable();
    expected.sort_unstable();
    // A link's size is that of its target, which is not known before.
    let is_same = |(a, b): (&(String, u64), &(String, u64))| {
        a.0 == b.0 && (a.1 == b.1 || b.1 == 0 && fresh.contains(&b.0))
    };
    if found.len() != expected.len() || !found.iter().zip(&expected).all(is_same) {
        let reason = "the new version is not what it should be. Nothing changed";
        return Err(Error::damaged(reason));
    }
    seven::test_some(
        &made,
        reader,
        |index| fresh.contains(&reader.files[index].name),
        &quiet,
    )
}
