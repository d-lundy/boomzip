//! Reads ZIP files. The `rawzip` library parses the container; this checks and decompresses.

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::thread;

use flate2::{Decompress, FlushDecompress, Status};
use rawzip::extra_fields::ExtraFieldId;
use rawzip::time::ZipDateTimeKind;
use rawzip::{
    CompressionMethod, CreatorSystem, ZipArchive, ZipArchiveEntryWayfinder, ZipFileHeaderRecord,
    ZipLocator,
};

use crate::archive::{Archive, Entry, Kind, OldNames, Place, Selection, place, reading};
use crate::attributes::{self, from_apple_double};
use crate::error::At;
use crate::extract::{NewFile, Output};
use crate::lock::{AesReader, OldReader, Opened, Password, Strength};
use crate::packing::{in_kb, window_log};
use crate::source::Shared;
use crate::time::{LocalTime, from_local};
use crate::{Error, Names, Progress, Result, disk, name};

pub(crate) type Reader = ZipArchive<Shared>;

const BUFFER: usize = 256 << 10;
/// The longest path macOS and Linux accept, which also limits what a link can hold.
const LONGEST_LINK: u64 = 4096;

/// Where an entry's data is and how it is stored.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Location {
    wayfinder: ZipArchiveEntryWayfinder,
    method: CompressionMethod,
    lock: Lock,
    /// `None` if the archive doesn't tell, because encryption has a checksum of its own.
    crc: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
enum Lock {
    Open,
    /// With the byte that tells a wrong password early, if it is known.
    Old(Option<u8>),
    Aes(Strength),
    Unknown,
}

fn location(record: &ZipFileHeaderRecord) -> Location {
    let mut location = Location {
        wayfinder: record.wayfinder(),
        method: record.compression_method(),
        lock: Lock::Open,
        crc: Some(record.crc32()),
    };
    if !record.flags().is_encrypted() {
        return location;
    }
    if location.method != CompressionMethod::AES {
        let check = (record.crc32() >> 24) as u8;
        location.lock = Lock::Old((!record.flags().has_data_descriptor()).then_some(check));
        return location;
    }
    location.lock = Lock::Unknown;
    for (id, data) in record.extra_fields() {
        if id == ExtraFieldId::AES
            && let &[version, _, b'A', b'E', strength, low, high] = data
            && let Some(strength) = Strength::from_code(strength)
        {
            location.lock = Lock::Aes(strength);
            location.method = CompressionMethod::from(u16::from_le_bytes([low, high]));
            // The second version leaves out the checksum, because it says something about the data.
            location.crc = location.crc.filter(|_| version == 1);
        }
    }
    location
}

/// What is in a ZIP file.
pub(crate) struct Contents {
    pub reader: Reader,
    pub entries: Vec<Entry>,
    /// Finder's hidden items.
    pub extras: Vec<Entry>,
    pub names: Option<OldNames>,
}

pub(crate) fn open(source: &Shared, path: &Path, progress: &Progress) -> Result<Contents> {
    let mut buffer = vec![0; rawzip::MAX_CENTRAL_DIRECTORY_RECORD_SIZE.max(BUFFER)];
    let archive = ZipLocator::new()
        .locate_in_reader(source.clone(), &mut buffer, source.length())
        .map_err(|(_, e)| not_zip(path, e))?;

    // How they are written shows best when all are known.
    let mut old = Vec::new();
    let mut records = archive.entries(&mut buffer);
    while let Some(record) = records.next_entry().map_err(|e| unreadable(path, e))? {
        progress.check()?;
        let raw = record.file_path().as_bytes();
        if is_old(
            raw,
            record.flags().is_utf8(),
            own_name(raw, unicode_field(&record)),
        ) {
            old.push(raw.to_vec());
        }
    }
    let names = (!old.is_empty()).then(|| {
        let guess = || Names::guess(old.iter().map(Vec::as_slice));
        OldNames::new(progress.names().unwrap_or_else(guess), &old)
    });
    let read_as = names.as_ref().map_or(Names::Dos, |names| names.read_as);

    let mut entries = Vec::new();
    let mut spans = Vec::new();
    let mut records = archive.entries(&mut buffer);
    while let Some(record) = records.next_entry().map_err(|e| unreadable(path, e))? {
        progress.check()?;
        let system = record.version_made_by().creator_system();
        let (unix, dos) = (
            system == CreatorSystem::UNIX || system == CreatorSystem::MACOS,
            system == CreatorSystem::FAT || system == CreatorSystem::NTFS,
        );
        let raw = record.file_path().as_bytes();
        let own = own_name(raw, unicode_field(&record));
        let raw_name = decode_name(raw, record.flags().is_utf8(), own, read_as, dos);
        let path = name::clean(&raw_name)?;
        let location = location(&record);
        spans.push((
            record.local_header_offset(),
            record.compressed_size_hint(),
            entries.len(),
        ));
        let mode = record.mode();
        let kind = if raw_name.ends_with('/') || mode.value() & 0o170_000 == 0o040_000 {
            Kind::Folder
        } else if mode.is_symlink() {
            Kind::Link
        } else {
            Kind::File
        };
        // Some tools say "Unix" but leave the permissions empty.
        let mode = Some(mode.permissions()).filter(|&m| unix && m != 0);
        entries.push(Entry {
            path,
            kind,
            size: record.uncompressed_size_hint(),
            modified: modified(record.last_modified()),
            mode,
            locked: !matches!(location.lock, Lock::Open),
            place: Place::Zip(location),
        });
    }

    // Entries that share data are how a small file can claim to hold petabytes.
    spans.sort_unstable();
    for pair in spans.windows(2) {
        let ((start, length, index), (next, ..)) = (pair[0], pair[1]);
        if start.saturating_add(30).saturating_add(length) > next {
            return Err(Error::damaged(format!(
                "“{}” overlaps another item",
                entries[index].path
            )));
        }
    }

    entries.retain(|e| !e.path.is_empty());
    let (extras, entries) = entries
        .into_iter()
        .partition(|e| is_finder_extra(&archive, e));
    Ok(Contents {
        reader: archive,
        entries,
        extras,
        names,
    })
}

/// Finder's copies of attributes that only macOS uses. They are never shown.
fn is_finder_extra(archive: &Reader, entry: &Entry) -> bool {
    if entry.path == "__MACOSX" || entry.path.starts_with("__MACOSX/") {
        return true;
    }
    if entry.kind != Kind::File || !name::may_be_apple_double(&entry.path) {
        return false;
    }
    let location = location_of(entry);
    if entry.locked {
        return false;
    }
    let Ok(data) = archive.get_entry(location.wayfinder) else {
        return false;
    };
    let mut start = [0; 4];
    let read = if location.method == CompressionMethod::DEFLATE {
        flate2::read::DeflateDecoder::new(data.reader()).read_exact(&mut start)
    } else {
        data.reader().read_exact(&mut start)
    };
    read.is_ok() && start == name::APPLE_DOUBLE
}

/// The field in which some tools repeat the name in UTF-8.
fn unicode_field<'a>(record: &'a ZipFileHeaderRecord<'a>) -> Option<&'a [u8]> {
    let mut fields = record.extra_fields();
    let field = fields.find(|(id, _)| *id == ExtraFieldId::INFO_ZIP_UNICODE_PATH);
    field.map(|(_, data)| data)
}

/// The name in such a field, unless another tool has changed the first one since.
pub(crate) fn own_name<'a>(raw: &[u8], field: Option<&'a [u8]>) -> Option<&'a str> {
    let (&[1, a, b, c, d], name) = field?.split_first_chunk()? else {
        return None;
    };
    if raw.is_ascii() || u32::from_le_bytes([a, b, c, d]) != crc32fast::hash(raw) {
        return None;
    }
    std::str::from_utf8(name)
        .ok()
        .filter(|name| !name.is_empty())
}

/// Whether nothing says how a name is written.
fn is_old(raw: &[u8], is_utf8: bool, own: Option<&str>) -> bool {
    !is_utf8 && own.is_none() && std::str::from_utf8(raw).is_err()
}

pub(crate) fn decode_name(
    raw: &[u8],
    is_utf8: bool,
    own: Option<&str>,
    old: Names,
    made_by_dos: bool,
) -> String {
    let name = match own {
        Some(name) => name.to_owned(),
        None if is_old(raw, is_utf8, own) => old.decode(raw),
        None => name::decode(raw),
    };
    // Some old Windows tools separate folders with the wrong character.
    if made_by_dos && !name.contains('/') {
        return name.replace('\\', "/");
    }
    name
}

fn modified(time: ZipDateTimeKind) -> Option<i64> {
    match time {
        ZipDateTimeKind::Utc(time) => Some(time.to_unix()),
        ZipDateTimeKind::Local(time) => from_local(LocalTime {
            year: time.year().into(),
            month: time.month(),
            day: time.day(),
            hour: time.hour(),
            minute: time.minute(),
            second: time.second(),
        }),
    }
}

fn not_zip(path: &Path, error: rawzip::Error) -> Error {
    match error.into_kind() {
        rawzip::ErrorKind::IO(e) if e.raw_os_error().is_some() => Error::io(path, e),
        rawzip::ErrorKind::MissingEndOfCentralDirectory => {
            // A ZIP that was cut off still starts like one.
            let mut start = [0; 4];
            let starts_like_zip = File::open(path)
                .and_then(|mut f| f.read_exact(&mut start))
                .is_ok_and(|()| &start == b"PK\x03\x04");
            if starts_like_zip {
                Error::damaged("the end is missing. The download may be incomplete")
            } else {
                Error::NotAnArchive
            }
        }
        _ => Error::damaged("its list of contents can’t be read"),
    }
}

fn unreadable(path: &Path, error: rawzip::Error) -> Error {
    match error.into_kind() {
        rawzip::ErrorKind::IO(e) => reading(path, "its list of contents can’t be read", e),
        _ => Error::damaged("its list of contents can’t be read"),
    }
}

fn location_of(entry: &Entry) -> Location {
    match entry.place {
        Place::Zip(location) => location,
        _ => unreachable!("a ZIP entry has a location"),
    }
}

/// Refuses early, before anything is written, if an entry can't be opened.
fn check_supported(entry: &Entry, password: Option<&Password>) -> Result<Location> {
    use CompressionMethod as M;
    let location = location_of(entry);
    if matches!(location.lock, Lock::Unknown) {
        return Err(Error::Unsupported(format!(
            "“{}” uses a rare kind of encryption",
            entry.path
        )));
    }
    let known = [
        M::STORE,
        M::DEFLATE,
        M::DEFLATE64,
        M::BZIP2,
        M::LZMA,
        M::ZSTD,
        M::ZSTD_DEPRECATED,
        M::XZ,
        M::PPMD,
    ];
    if !known.contains(&location.method) {
        return Err(Error::UnsupportedMethod {
            name: entry.path.clone(),
            method: location.method.as_u16(),
        });
    }
    if entry.locked && password.is_none() {
        return Err(Error::PasswordNeeded);
    }
    Ok(location)
}

/// A reader for the methods other than the two common ones.
fn decoder<'a>(
    method: CompressionMethod,
    packed: impl Read + 'a,
    size: u64,
    most_memory: u64,
) -> std::io::Result<Box<dyn Read + 'a>> {
    use CompressionMethod as M;
    let mut packed = BufReader::with_capacity(BUFFER, packed);
    Ok(match method {
        M::DEFLATE64 => Box::new(deflate64::Deflate64Decoder::with_buffer(packed)),
        M::BZIP2 => Box::new(bzip2::bufread::BzDecoder::new(packed)),
        M::LZMA => {
            // A version, the length of what follows, and what follows: LZMA's settings.
            let mut head = [0; 9];
            packed.read_exact(&mut head)?;
            let [_, _, 5, 0, settings, dictionary @ ..] = head else {
                return Err(std::io::ErrorKind::InvalidData.into());
            };
            let dictionary = u32::from_le_bytes(dictionary);
            if u64::from(dictionary) > most_memory {
                return Err(std::io::ErrorKind::OutOfMemory.into());
            }
            let reader =
                lzma_rust2::LzmaReader::new_with_props(packed, size, settings, dictionary, None)?;
            Box::new(reader)
        }
        M::PPMD => {
            // Four bits for the order, eight for the memory in MB, and four for what happens
            // when that is full.
            let mut head = [0; 2];
            packed.read_exact(&mut head)?;
            let head = u32::from(u16::from_le_bytes(head));
            let memory = ((head >> 4 & 0xff) + 1) << 20;
            let restore = ppmd_rust::RestoreMethod::from(head >> 12);
            let reader = ppmd_rust::Ppmd8Decoder::new(packed, (head & 15) + 1, memory, restore);
            let reader = reader.map_err(|_| std::io::ErrorKind::InvalidData)?;
            // There may be no mark at the end, and then it goes on with nonsense.
            Box::new(reader.take(size))
        }
        M::XZ => Box::new(lzma_rust2::XzReader::new_mem_limit(
            packed,
            true,
            in_kb(most_memory),
        )),
        _ => {
            let mut reader = zstd::stream::read::Decoder::with_buffer(packed)?;
            reader.window_log_max(window_log(most_memory))?;
            Box::new(reader)
        }
    })
}

/// Decompresses entries. Holds buffers that are reused for every entry.
struct Unpacker<'a> {
    archive: &'a Archive,
    zip: &'a Reader,
    input: Vec<u8>,
    output: Vec<u8>,
    inflate: Decompress,
    password: Option<Password>,
}

impl<'a> Unpacker<'a> {
    fn new(archive: &'a Archive, zip: &'a Reader) -> Self {
        Self {
            archive,
            zip,
            input: vec![0; BUFFER],
            output: vec![0; BUFFER],
            inflate: Decompress::new(false),
            password: archive.password(),
        }
    }

    /// Passes an entry's contents to `write` and checks their size and checksum.
    fn unpack(
        &mut self,
        entry: &Entry,
        progress: &Progress,
        mut write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let location = check_supported(entry, self.password.as_ref())?;
        // A wrong password usually shows only by what comes out.
        let damaged = |what: &str| match location.lock {
            Lock::Open => Error::damaged(format!("“{}” {what}", entry.path)),
            _ => Error::WrongPassword,
        };
        let unreadable = || damaged("can’t be read");
        let read_error = |e| match reading(&self.archive.path, "", e) {
            Error::Damaged(_) => damaged("is cut off"),
            other => other,
        };

        let mut crc = crc32fast::Hasher::new();
        let mut size = 0u64;
        let mut accept = |data: &[u8]| {
            progress.check()?;
            size += data.len() as u64;
            // Never write more than promised, so a false size can't fill the disk.
            if size > entry.size {
                return Err(unreadable());
            }
            crc.update(data);
            progress.add(data.len() as u64);
            write(data)
        };

        let data = self
            .zip
            .get_entry(location.wayfinder)
            .map_err(|e| match e.into_kind() {
                rawzip::ErrorKind::IO(e) => read_error(e),
                _ => unreadable(),
            })?;
        let mut open;
        let mut old;
        let mut aes;
        let reader: &mut dyn Read = match (location.lock, &self.password) {
            (Lock::Old(check), Some(password)) => {
                match OldReader::open(data.reader(), password, check).map_err(read_error)? {
                    Opened::WrongPassword => return Err(Error::WrongPassword),
                    Opened::Reader(reader) => old = reader,
                }
                &mut old
            }
            (Lock::Aes(strength), Some(password)) => {
                let length = location.wayfinder.compressed_size_hint();
                match AesReader::open(data.reader(), length, strength, password)
                    .map_err(read_error)?
                {
                    Opened::WrongPassword => return Err(Error::WrongPassword),
                    Opened::Reader(reader) => aes = reader,
                }
                &mut aes
            }
            _ => {
                open = data.reader();
                &mut open
            }
        };

        if location.method == CompressionMethod::STORE {
            loop {
                let n = reader.read(&mut self.input).map_err(read_error)?;
                if n == 0 {
                    break;
                }
                accept(&self.input[..n])?;
            }
        } else if location.method != CompressionMethod::DEFLATE {
            if entry.size > 0 {
                let mut decoder = decoder(
                    location.method,
                    &mut *reader,
                    entry.size,
                    progress.most_memory(),
                )
                .map_err(read_error)?;
                loop {
                    let n = decoder.read(&mut self.output).map_err(read_error)?;
                    if n == 0 {
                        break;
                    }
                    accept(&self.output[..n])?;
                }
            }
        } else if location.wayfinder.compressed_size_hint() > 0 {
            self.inflate.reset(false);
            let (mut start, mut end, mut filled) = (0, 0, 0);
            loop {
                if start == end {
                    start = 0;
                    end = reader.read(&mut self.input).map_err(read_error)?;
                }
                let (before_in, before_out) = (self.inflate.total_in(), self.inflate.total_out());
                let status = self
                    .inflate
                    .decompress(
                        &self.input[start..end],
                        &mut self.output[filled..],
                        FlushDecompress::None,
                    )
                    .map_err(|_| unreadable())?;
                let used = (self.inflate.total_in() - before_in) as usize;
                let made = (self.inflate.total_out() - before_out) as usize;
                start += used;
                filled += made;
                let ended = status == Status::StreamEnd;
                if ended || filled == self.output.len() {
                    accept(&self.output[..filled])?;
                    filled = 0;
                }
                if ended {
                    break;
                }
                // No input left and nothing more came out: the data stops too early.
                if start == end && end == 0 && made == 0 {
                    return Err(unreadable());
                }
            }
        }

        // Encryption has its own checksum at the very end.
        if matches!(location.lock, Lock::Aes(_)) {
            std::io::copy(reader, &mut std::io::sink()).map_err(read_error)?;
        }
        if size != entry.size || location.crc.is_some_and(|c| crc.finalize() != c) {
            return Err(damaged("doesn’t match its checksum"));
        }
        Ok(())
    }
}

/// Runs `each` for every item on several threads. The first error stops all of them.
fn in_parallel<'a, T: Sync>(
    archive: &'a Archive,
    zip: &'a Reader,
    items: &[T],
    each: impl Fn(&mut Unpacker<'a>, &T) -> Result<()> + Sync,
) -> Result<()> {
    let cores = thread::available_parallelism().map_or(4, |n| n.get());
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failure = Mutex::new(None);
    let work = || {
        let mut unpacker = Unpacker::new(archive, zip);
        while !stop.load(Relaxed) {
            let Some(item) = items.get(next.fetch_add(1, Relaxed)) else {
                return;
            };
            if let Err(error) = each(&mut unpacker, item) {
                stop.store(true, Relaxed);
                failure.lock().unwrap().get_or_insert(error);
            }
        }
    };
    thread::scope(|scope| {
        for _ in 1..cores.min(MOST_THREADS).min(items.len()) {
            scope.spawn(work);
        }
        work();
    });
    failure.into_inner().unwrap().map_or(Ok(()), Err)
}

/// The file system does the rest of the work, and it doesn't get faster with more.
const MOST_THREADS: usize = 8;

pub(crate) fn extract(
    archive: &Archive,
    zip: &Reader,
    extras: &[Entry],
    selection: Option<&Selection>,
    output: &mut Output,
    progress: &Progress,
) -> Result<()> {
    let password = archive.password();
    let mut files = Vec::new();
    let mut total = 0u64;
    for entry in &archive.entries {
        let Some(path) = place(selection, &entry.path) else {
            continue;
        };
        if entry.kind != Kind::Folder {
            check_supported(entry, password.as_ref())?;
            total = total.saturating_add(entry.size);
        }
        files.push((path, entry));
    }
    let mut hidden = Vec::new();
    for entry in extras.iter().filter(|_| cfg!(target_os = "macos")) {
        if let Some(owner) = attributes::owner(&entry.path)
            && let Some(at) = place(selection, &owner)
            && entry.kind == Kind::File
            && entry.size <= attributes::MOST as u64
        {
            total = total.saturating_add(entry.size);
            hidden.push((at.to_owned(), entry));
        }
    }
    disk::require_space(output.destination(), total)?;
    progress.begin(total);

    let mut unpacker = Unpacker::new(archive, zip);
    for (path, entry) in &files {
        progress.check()?;
        match entry.kind {
            Kind::Folder => output.folder(path, entry.mode, entry.modified)?,
            Kind::File => output.parent_of(path)?,
            Kind::Link => {
                if entry.size > LONGEST_LINK {
                    return Err(Error::damaged(format!("the link “{path}” is too long")));
                }
                let mut target = Vec::new();
                unpacker.unpack(entry, progress, |data| {
                    target.extend_from_slice(data);
                    Ok(())
                })?;
                output.link(path, &target)?;
            }
        }
    }
    for (at, entry) in hidden {
        let mut data = Vec::new();
        let result = check_supported(entry, password.as_ref()).and_then(|_| {
            unpacker.unpack(entry, progress, |bytes| {
                data.extend_from_slice(bytes);
                Ok(())
            })
        });
        progress.check()?;
        match result.ok().and_then(|()| from_apple_double(&data)) {
            Some(all) => output.attributes(&at, all),
            // The file itself is worth more than its tags.
            None => output.note(format!("The tags and attributes of “{at}” can’t be read.")),
        }
    }
    drop(unpacker);

    files.retain(|(_, entry)| entry.kind == Kind::File);
    let output = &*output;
    in_parallel(archive, zip, &files, |unpacker, (path, entry)| {
        let mut new = output.file(path, entry.mode)?;
        let NewFile { file, path: full } = &mut new;
        unpacker.unpack(entry, progress, |data| file.write_all(data).at(full))?;
        output.seal(new, entry.modified)
    })
}

/// Reads one item and checks it.
pub(crate) fn test_one(archive: &Archive, entry: &Entry, progress: &Progress) -> Result<()> {
    let zip = archive.zip().expect("only for ZIP files");
    if entry.kind == Kind::Folder {
        return Ok(());
    }
    Unpacker::new(archive, zip).unpack(entry, progress, |_| Ok(()))
}

/// Which items can't be read. Goes on after each problem.
pub(crate) fn damaged(archive: &Archive, zip: &Reader, progress: &Progress) -> Result<Vec<String>> {
    let files = archive.entries.iter().filter(|e| e.kind != Kind::Folder);
    let files: Vec<_> = files.enumerate().collect();
    progress.begin(
        files
            .iter()
            .fold(0, |sum, (_, e)| e.size.saturating_add(sum)),
    );
    let found = Mutex::new(Vec::new());
    in_parallel(archive, zip, &files, |unpacker, (i, entry)| {
        match unpacker.unpack(entry, progress, |_| Ok(())) {
            // A damaged item and a wrong password look the same.
            Err(Error::Damaged(_) | Error::WrongPassword) => {
                found.lock().unwrap().push((*i, entry.path.clone()));
                Ok(())
            }
            result => result,
        }
    })?;
    let mut found = found.into_inner().unwrap();
    let locked = files.iter().filter(|(_, e)| e.locked).count();
    if locked > 0 && found.len() >= locked {
        let bad = |i: usize| found.iter().any(|(bad, _)| *bad == i);
        if files.iter().all(|(i, e)| !e.locked || bad(*i)) {
            return Err(Error::WrongPassword);
        }
    }
    found.sort_unstable();
    Ok(found.into_iter().map(|(_, path)| path).collect())
}

pub(crate) fn test(archive: &Archive, zip: &Reader, progress: &Progress) -> Result<()> {
    let files: Vec<_> = archive
        .entries
        .iter()
        .filter(|e| e.kind != Kind::Folder)
        .collect();
    progress.begin(files.iter().fold(0, |sum, e| e.size.saturating_add(sum)));
    in_parallel(archive, zip, &files, |unpacker, entry| {
        unpacker.unpack(entry, progress, |_| Ok(()))
    })
}
