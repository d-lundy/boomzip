//! Reads RAR files with UnRAR, the official code.
//!
//! UnRAR is C++ that reads files from strangers, so it runs in a second process: this program
//! again, started with `HELPER_FLAG`. That process only reads and sends what it finds through a
//! pipe. If it crashes, the archive counts as damaged and nothing else is harmed.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsString, c_int, c_uint};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use unrar_sys as sys_rar;

use crate::archive::{Archive, Entry, Kind, Place, Selection, place};
use crate::error::At;
use crate::extract::Output;
use crate::lock::Password;
use crate::tarball::copy;
use crate::{Error, Progress, Result, disk, name, sys};

/// The first argument of the process that reads RAR files.
pub const HELPER_FLAG: &str = "--read-rar";

/// Names and links longer than this are cut off, which makes them fail later checks.
const LONGEST_NAME: usize = 0x10000;
/// Between 1601 and 1970, in the 100-nanosecond steps Windows counts in.
const TO_1970: i64 = 116_444_736_000_000_000;
const HOST_UNIX: u32 = 3;

pub(crate) fn is_start(start: &[u8]) -> bool {
    start.starts_with(b"Rar!\x1a\x07\x00") || start.starts_with(b"Rar!\x1a\x07\x01\x00")
}

// UnRAR also contains code for the registry and for permissions.
#[cfg(windows)]
#[link(name = "advapi32")]
unsafe extern "C" {}

static HELPER: OnceLock<PathBuf> = OnceLock::new();

/// Tests are not boomzip themselves, so they say where it is.
#[doc(hidden)]
pub fn use_rar_helper(path: impl Into<PathBuf>) {
    let _ = HELPER.set(path.into());
}

// What the two processes send each other.
const LIST: u8 = b'l';
const READ: u8 = b'r';

const HEADER: u8 = b'H';
const DATA: u8 = b'D';
/// Data nobody asked for. It shows that work goes on.
const SKIPPED: u8 = b'S';
const ITEM_END: u8 = b'I';
const DONE: u8 = b'Z';
const FAILED: u8 = b'X';

const FOLDER: u32 = 1;
const LOCKED: u32 = 2;

#[derive(Default)]
struct Header {
    flags: u32,
    attributes: u32,
    host: u32,
    dictionary_kb: u32,
    link_kind: u32,
    size: u64,
    /// In the 100-nanosecond steps since 1601 that Windows counts in. 0 if unknown.
    modified: u64,
    name: String,
    target: String,
}

impl Header {
    fn write(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for value in [
            self.flags,
            self.attributes,
            self.host,
            self.dictionary_kb,
            self.link_kind,
            self.name.len() as u32,
        ] {
            out.extend(value.to_le_bytes());
        }
        out.extend(self.size.to_le_bytes());
        out.extend(self.modified.to_le_bytes());
        out.extend(self.name.as_bytes());
        out.extend(self.target.as_bytes());
        out
    }

    fn read(data: &[u8]) -> Option<Self> {
        let (fixed, text) = data.split_at_checked(40)?;
        let word = |i: usize| u32::from_le_bytes(fixed[i * 4..i * 4 + 4].try_into().expect("4"));
        let long = |at: usize| u64::from_le_bytes(fixed[at..at + 8].try_into().expect("8"));
        let (name, target) = text.split_at_checked(word(5) as usize)?;
        Some(Self {
            flags: word(0),
            attributes: word(1),
            host: word(2),
            dictionary_kb: word(3),
            link_kind: word(4),
            size: long(24),
            modified: long(32),
            name: String::from_utf8_lossy(name).into_owned(),
            target: String::from_utf8_lossy(target).into_owned(),
        })
    }
}

// The process that uses UnRAR.

fn send(out: &mut impl Write, tag: u8, data: &[u8]) -> io::Result<()> {
    out.write_all(&[tag])?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)
}

fn receive(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let mut data = Vec::new();
    let length = u32::from_le_bytes(length).into();
    if input.take(length).read_to_end(&mut data)? as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(data)
}

type Wide = sys_rar::WCHAR;

// UnRAR packs these without gaps. The `unrar_sys` crate doesn't, so its own versions are wrong.
#[repr(C, packed)]
struct OpenData {
    name: *mut std::ffi::c_char,
    name_wide: *mut Wide,
    mode: c_uint,
    result: c_uint,
    comment: *mut std::ffi::c_char,
    comment_size: c_uint,
    comment_length: c_uint,
    comment_state: c_uint,
    flags: c_uint,
    callback: Option<sys_rar::Callback>,
    user_data: sys_rar::LPARAM,
    open_flags: c_uint,
    comment_wide: *mut Wide,
    reserved: [c_uint; 25],
}

#[repr(C, packed)]
struct HeaderData {
    archive: [std::ffi::c_char; 1024],
    archive_wide: [Wide; 1024],
    short_name: [std::ffi::c_char; 1024],
    short_name_wide: [Wide; 1024],
    flags: c_uint,
    packed: c_uint,
    packed_high: c_uint,
    size: c_uint,
    size_high: c_uint,
    host: c_uint,
    crc: c_uint,
    dos_time: c_uint,
    version: c_uint,
    method: c_uint,
    attributes: c_uint,
    comment: *mut std::ffi::c_char,
    comment_size: c_uint,
    comment_length: c_uint,
    comment_state: c_uint,
    dictionary_kb: c_uint,
    hash_kind: c_uint,
    hash: [std::ffi::c_char; 32],
    link_kind: c_uint,
    link: *mut Wide,
    link_size: c_uint,
    link_to_folder: c_uint,
    modified: c_uint,
    modified_high: c_uint,
    created: [c_uint; 2],
    opened: [c_uint; 2],
    long_archive: *mut Wide,
    long_archive_size: c_uint,
    name: *mut Wide,
    name_size: c_uint,
    reserved: [c_uint; 982],
}

/// What the callback needs while UnRAR runs.
struct Serving<W> {
    out: W,
    password: Option<Vec<Wide>>,
    wanted: bool,
    needed_password: bool,
    missing_part: Option<String>,
    most_memory: u64,
}

fn to_wide(text: &str) -> Vec<Wide> {
    #[cfg(windows)]
    let wide = text.encode_utf16().map(|c| c as Wide);
    #[cfg(not(windows))]
    let wide = text.chars().map(|c| c as u32 as Wide);
    wide.chain([0 as Wide]).collect()
}

fn from_wide(text: &[Wide]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    #[cfg(windows)]
    return String::from_utf16_lossy(&text[..end]);
    #[cfg(not(windows))]
    return text[..end]
        .iter()
        .map(|&c| char::from_u32(c as u32).unwrap_or('\u{fffd}'))
        .collect();
}

/// UnRAR calls this with data, and when it needs something.
extern "C" fn callback<W: Write>(
    message: sys_rar::UINT,
    user_data: sys_rar::LPARAM,
    first: sys_rar::LPARAM,
    second: sys_rar::LPARAM,
) -> c_int {
    const LARGE_DICTIONARY: c_uint = 5;
    const STOP: c_int = -1;
    // SAFETY: `serve` passes a pointer to a `Serving` that outlives every call, and UnRAR calls
    // this only from inside the functions `serve` calls.
    let serving = unsafe { &mut *(user_data as *mut Serving<W>) };
    match message {
        sys_rar::UCM_PROCESSDATA => {
            let (tag, length) = if serving.wanted {
                (DATA, second as usize)
            } else {
                (SKIPPED, 0)
            };
            let start = first as *const u8;
            let data = match length {
                // UnRAR also reports nothing at all, at address 0. No slice may start there.
                0 => &[],
                _ if start.is_null() || length > isize::MAX as usize => return STOP,
                // SAFETY: UnRAR passes a buffer and its length.
                _ => unsafe { std::slice::from_raw_parts(start, length) },
            };
            if send(&mut serving.out, tag, data).is_err() {
                return STOP;
            }
            1
        }
        sys_rar::UCM_NEEDPASSWORDW => {
            let Some(password) = &serving.password else {
                serving.needed_password = true;
                return STOP;
            };
            let length = password.len().min(second as usize);
            if first == 0 {
                return STOP;
            }
            // SAFETY: UnRAR passes a buffer and how many characters fit.
            let to = unsafe { std::slice::from_raw_parts_mut(first as *mut Wide, length) };
            to.copy_from_slice(&password[..length]);
            if let Some(last) = to.last_mut() {
                *last = 0;
            }
            1
        }
        sys_rar::UCM_NEEDPASSWORD => {
            serving.needed_password |= serving.password.is_none();
            STOP
        }
        // The next part is not where it should be.
        sys_rar::UCM_CHANGEVOLUMEW if second == sys_rar::RAR_VOL_ASK => {
            let start = first as *const Wide;
            // SAFETY: UnRAR passes a text that ends with 0.
            let length = (0..LONGEST_NAME).find(|&i| unsafe { *start.add(i) } == 0);
            // SAFETY: as above.
            let text = unsafe { std::slice::from_raw_parts(start, length.unwrap_or(0)) };
            serving.missing_part = Some(from_wide(text));
            STOP
        }
        sys_rar::UCM_CHANGEVOLUME if second == sys_rar::RAR_VOL_ASK => STOP,
        // The size is in KB.
        LARGE_DICTIONARY if (first as u64) <= serving.most_memory >> 10 => 1,
        LARGE_DICTIONARY => STOP,
        _ => 0,
    }
}

/// The whole life of the process that uses UnRAR. Returns its exit code.
pub fn serve_rar() -> u8 {
    crate::sys::limit_helper();
    let mut input = io::stdin().lock();
    let out = io::BufWriter::with_capacity(1 << 18, io::stdout().lock());
    match serve(&mut input, out) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn serve(input: &mut impl Read, out: impl Write) -> io::Result<()> {
    let mut task = [0];
    input.read_exact(&mut task)?;
    let path = receive(input)?;
    let password = receive(input)?;
    let wanted = receive(input)?;
    let most_memory = receive(input)?;
    let most_memory = most_memory.try_into().map_or(0, u64::from_le_bytes);
    let password = (!password.is_empty()).then(|| to_wide(&String::from_utf8_lossy(&password)));

    let mut serving = Serving {
        out,
        password,
        wanted: false,
        needed_password: false,
        missing_part: None,
        most_memory,
    };
    let code = read_archive(&mut serving, task[0], path, &wanted);
    let Serving {
        mut out,
        needed_password,
        missing_part,
        ..
    } = serving;
    let code = if needed_password {
        sys_rar::ERAR_MISSING_PASSWORD
    } else {
        code?
    };
    if code == sys_rar::ERAR_SUCCESS {
        send(&mut out, DONE, b"")?;
    } else {
        let mut message = code.to_le_bytes().to_vec();
        message.extend(missing_part.unwrap_or_default().as_bytes());
        send(&mut out, FAILED, &message)?;
    }
    out.flush()
}

struct Handle(*const sys_rar::Handle);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from `RAROpenArchiveEx` and is closed once.
        unsafe { sys_rar::RARCloseArchive(self.0) };
    }
}

/// Returns UnRAR's error code.
fn read_archive<W: Write>(
    serving: &mut Serving<W>,
    task: u8,
    mut path: Vec<u8>,
    wanted: &[u8],
) -> io::Result<c_int> {
    // SAFETY: zeros are valid for these: numbers, null pointers and `None`.
    let mut open: OpenData = unsafe { std::mem::zeroed() };
    path.push(0);
    #[cfg(windows)]
    let mut wide_path = to_wide(&String::from_utf8_lossy(&path[..path.len() - 1]));
    #[cfg(windows)]
    {
        open.name_wide = wide_path.as_mut_ptr();
    }
    #[cfg(not(windows))]
    {
        open.name = path.as_mut_ptr().cast();
    }
    open.mode = if task == LIST {
        sys_rar::RAR_OM_LIST
    } else {
        sys_rar::RAR_OM_EXTRACT
    };
    open.callback = Some(callback::<W>);
    open.user_data = std::ptr::from_mut(serving) as sys_rar::LPARAM;

    // SAFETY: `open` has the layout UnRAR expects and everything in it outlives the call. It keeps
    // only the callback and its data, which outlive the handle.
    let handle = unsafe { sys_rar::RAROpenArchiveEx((&raw const open).cast()) };
    let result = open.result as c_int;
    if handle.is_null() {
        return Ok(result.max(sys_rar::ERAR_BAD_ARCHIVE));
    }
    let handle = Handle(handle);
    if result != sys_rar::ERAR_SUCCESS {
        return Ok(result);
    }
    let solid = open.flags & sys_rar::ROADF_SOLID != 0;

    let mut name = vec![0 as Wide; LONGEST_NAME];
    let mut link = vec![0 as Wide; LONGEST_NAME];
    for index in 0.. {
        if task == READ && wanted.len() * 8 <= index {
            break;
        }
        // SAFETY: as above.
        let mut header: Box<HeaderData> = Box::new(unsafe { std::mem::zeroed() });
        name[0] = 0;
        link[0] = 0;
        header.name = name.as_mut_ptr();
        header.name_size = name.len() as c_uint;
        header.link = link.as_mut_ptr();
        header.link_size = link.len() as c_uint;
        // SAFETY: `header` has the layout UnRAR expects, and its buffers have the sizes it says.
        let code = unsafe { sys_rar::RARReadHeaderEx(handle.0, (&raw const *header).cast()) };
        match code {
            sys_rar::ERAR_SUCCESS => {}
            sys_rar::ERAR_END_ARCHIVE => break,
            code => return Ok(code),
        }
        let flag = |theirs, ours| if header.flags & theirs != 0 { ours } else { 0 };
        let found = Header {
            flags: flag(sys_rar::RHDF_DIRECTORY, FOLDER) | flag(sys_rar::RHDF_ENCRYPTED, LOCKED),
            attributes: header.attributes,
            host: header.host,
            dictionary_kb: header.dictionary_kb,
            link_kind: header.link_kind,
            size: u64::from(header.size_high) << 32 | u64::from(header.size),
            modified: u64::from(header.modified_high) << 32 | u64::from(header.modified),
            name: from_wide(&name),
            target: from_wide(&link),
        };
        send(&mut serving.out, HEADER, &found.write())?;

        serving.wanted = task == READ
            && wanted
                .get(index / 8)
                .is_some_and(|b| b >> (index % 8) & 1 == 1);
        let too_large = u64::from(found.dictionary_kb) > serving.most_memory >> 10;
        if task == READ && too_large && (serving.wanted || solid) {
            return Ok(sys_rar::ERAR_NO_MEMORY);
        }
        // Data that later items depend on has to be read. Testing also reports that it goes on.
        let operation = if serving.wanted || task == READ && solid {
            sys_rar::RAR_TEST
        } else {
            sys_rar::RAR_SKIP
        };
        // SAFETY: the handle is open. No paths are given, because nothing is written.
        let code = unsafe {
            sys_rar::RARProcessFileW(handle.0, operation, std::ptr::null(), std::ptr::null())
        };
        if code != sys_rar::ERAR_SUCCESS {
            return Ok(code);
        }
        send(&mut serving.out, ITEM_END, b"")?;
    }
    Ok(sys_rar::ERAR_SUCCESS)
}

// The process that shows the window or runs the command.

/// A running helper. It is stopped when this is dropped.
struct Helper {
    child: Child,
    output: BufReader<ChildStdout>,
    /// The part of the current message that has not been read yet.
    left: usize,
    item_ended: bool,
}

impl Drop for Helper {
    fn drop(&mut self) {
        // Users only see a damaged archive. While developing, it's a bug.
        #[cfg(all(unix, debug_assertions))]
        if let Ok(Some(status)) = self.child.try_wait() {
            use std::os::unix::process::ExitStatusExt;
            assert_ne!(
                status.signal(),
                Some(libc::SIGABRT),
                "the RAR helper aborted"
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Helper {
    fn start(
        archive: &Path,
        password: Option<&Password>,
        task: u8,
        wanted: &[u8],
        progress: &Progress,
    ) -> Result<Self> {
        let program = match HELPER.get() {
            Some(path) => path.clone(),
            None => std::env::current_exe().at(Path::new("boomzip"))?,
        };
        let mut command = Command::new(&program);
        command
            .arg(HELPER_FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        sys::hide_console(&mut command);
        let mut child = command.spawn().at(&program)?;
        let input = child.stdin.take().expect("piped above");
        let output = child.stdout.take().expect("piped above");
        let helper = Self {
            child,
            output: BufReader::with_capacity(1 << 18, output),
            left: 0,
            item_ended: false,
        };
        // If the helper is gone already, reading from it will tell.
        let _ = ask(
            input,
            archive,
            password,
            task,
            wanted,
            progress.most_memory(),
        );
        Ok(helper)
    }

    /// The next message's kind. Its contents are the next `left` bytes.
    fn next(&mut self) -> io::Result<u8> {
        let mut head = [0; 5];
        self.output.read_exact(&mut head)?;
        self.left = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        Ok(head[0])
    }

    fn body(&mut self) -> io::Result<Vec<u8>> {
        const MOST: usize = LONGEST_NAME * 8 + 64;
        if self.left > MOST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut body = vec![0; std::mem::take(&mut self.left)];
        self.output.read_exact(&mut body)?;
        Ok(body)
    }

    /// The next item, or `None` after the last.
    fn header(&mut self, locked: bool) -> Result<Option<Header>> {
        let crashed = |_| Error::damaged("its contents can’t be read");
        self.item_ended = false;
        match self.next().map_err(crashed)? {
            HEADER => {
                let body = self.body().map_err(crashed)?;
                Header::read(&body)
                    .map(Some)
                    .ok_or_else(|| Error::damaged("its list of contents can’t be read"))
            }
            DONE => Ok(None),
            FAILED => Err(failure(&self.body().map_err(crashed)?, locked)),
            _ => Err(Error::damaged("its contents can’t be read")),
        }
    }

    /// Reads up to the end of an item.
    fn finish_item(&mut self, progress: &Progress, locked: bool) -> Result<()> {
        let mut rest = ItemData {
            helper: self,
            progress,
            locked,
        };
        io::copy(&mut rest, &mut io::sink()).map_err(item_error)?;
        Ok(())
    }
}

fn ask(
    mut input: ChildStdin,
    archive: &Path,
    password: Option<&Password>,
    task: u8,
    wanted: &[u8],
    most_memory: u64,
) -> io::Result<()> {
    let mut message = vec![task];
    let path = sys::path_bytes(archive);
    let password = password.map_or("", |p| p.text());
    for part in [
        &path[..],
        password.as_bytes(),
        wanted,
        &most_memory.to_le_bytes(),
    ] {
        message.extend((part.len() as u32).to_le_bytes());
        message.extend(part);
    }
    input.write_all(&message)
}

fn failure(message: &[u8], locked: bool) -> Error {
    let (code, part) = message.split_at(message.len().min(4));
    let code = code.try_into().map_or(0, c_int::from_le_bytes);
    if !part.is_empty() {
        return crate::source::missing(Path::new(&*String::from_utf8_lossy(part)));
    }
    match code {
        sys_rar::ERAR_MISSING_PASSWORD => Error::PasswordNeeded,
        sys_rar::ERAR_BAD_PASSWORD => Error::WrongPassword,
        sys_rar::ERAR_NO_MEMORY | 25 => Error::TooMuchMemory,
        sys_rar::ERAR_UNKNOWN_FORMAT => {
            Error::Unsupported("it uses a kind of RAR that boomzip can’t open".into())
        }
        _ if locked => Error::WrongPassword,
        _ => Error::damaged("its contents can’t be read"),
    }
}

/// The contents of the current item.
struct ItemData<'a> {
    helper: &'a mut Helper,
    progress: &'a Progress,
    locked: bool,
}

impl Read for ItemData<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.progress.check().map_err(io::Error::other)?;
        while self.helper.left == 0 {
            if self.helper.item_ended {
                return Ok(0);
            }
            match self.helper.next()? {
                DATA => {}
                SKIPPED => self.progress.check().map_err(io::Error::other)?,
                ITEM_END => self.helper.item_ended = true,
                FAILED => {
                    let body = self.helper.body()?;
                    return Err(io::Error::other(failure(&body, self.locked)));
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        let most = buffer.len().min(self.helper.left);
        let n = self.helper.output.read(&mut buffer[..most])?;
        if n == 0 && most > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.helper.left -= n;
        self.progress.add(n as u64);
        Ok(n)
    }
}

/// Our own errors travel inside I/O errors. This takes them out again.
fn item_error(error: io::Error) -> Error {
    match error.downcast::<Error>() {
        Ok(error) => error,
        Err(_) => Error::damaged("its contents can’t be read"),
    }
}

const SYMBOLIC: std::ops::RangeInclusive<u32> = 1..=3;
const HARD_LINK: u32 = 4;
const FILE_COPY: u32 = 5;

fn entry(header: &Header, index: usize) -> Result<Option<Entry>> {
    let path = name::clean(&native(&header.name))?;
    if path.is_empty() {
        return Ok(None);
    }
    let unix = header.host == HOST_UNIX;
    let modified = i64::try_from(header.modified).ok().filter(|&m| m > 0);
    Ok(Some(Entry {
        path,
        kind: if header.flags & FOLDER != 0 {
            Kind::Folder
        } else if SYMBOLIC.contains(&header.link_kind) {
            Kind::Link
        } else {
            Kind::File
        },
        size: header.size,
        modified: modified.map(|m| (m - TO_1970).div_euclid(10_000_000)),
        mode: Some(header.attributes & 0o7777).filter(|&m| unix && m != 0),
        locked: header.flags & LOCKED != 0,
        place: Place::Index(index),
    }))
}

/// UnRAR uses the system's own separator.
fn native(name: &str) -> String {
    if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.to_owned()
    }
}

pub(crate) fn list(
    path: &Path,
    password: Option<&Password>,
    progress: &Progress,
) -> Result<Vec<Entry>> {
    let mut helper = Helper::start(path, password, LIST, b"", progress)?;
    let mut entries = Vec::new();
    for index in 0.. {
        progress.check()?;
        let Some(header) = helper.header(password.is_some())? else {
            break;
        };
        entries.extend(entry(&header, index)?);
        helper.finish_item(progress, password.is_some())?;
    }
    Ok(entries)
}

/// Passes every wanted item to `each`, in the order of the archive.
fn read(
    archive: &Archive,
    wanted: &HashMap<usize, &Entry>,
    progress: &Progress,
    each: &mut dyn FnMut(&Entry, &Header, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let Some(last) = wanted.keys().max() else {
        return Ok(());
    };
    let mut bits = vec![0u8; last / 8 + 1];
    for index in wanted.keys() {
        bits[index / 8] |= 1 << (index % 8);
    }
    let password = archive.password();
    let mut helper = Helper::start(&archive.path, password.as_ref(), READ, &bits, progress)?;
    let mut done = 0;
    for index in 0.. {
        progress.check()?;
        if done == wanted.len() {
            break;
        }
        let locked = password.is_some();
        let Some(header) = helper.header(locked)? else {
            return Err(Error::Changed);
        };
        let locked = header.flags & LOCKED != 0;
        if let Some(expected) = wanted.get(&index) {
            // The helper opens the file by its name, so it may have been replaced.
            let found = entry(&header, index)?;
            if found.is_none_or(|e| e.path != expected.path || e.size != expected.size) {
                return Err(Error::Changed);
            }
            let mut data = ItemData {
                helper: &mut helper,
                progress,
                locked,
            };
            each(expected, &header, &mut data)?;
            done += 1;
        }
        helper.finish_item(progress, locked)?;
    }
    Ok(())
}

/// Where links in RAR 4 files point to, by the position of the item. These files keep that as an
/// item's contents, which UnRAR doesn't pass on.
fn old_links_of(path: &Path) -> HashMap<usize, Vec<u8>> {
    let mut links = HashMap::new();
    let mut index = 0;
    for part in crate::all_parts(path) {
        let Ok(mut file) = sys::open_read(&part) else {
            break;
        };
        // Whatever can't be read has no target, which is noted.
        if old_links_in(&mut file, &mut index, &mut links).is_none() {
            break;
        }
    }
    links
}

fn old_links_in(
    file: &mut (impl Read + Seek),
    index: &mut usize,
    links: &mut HashMap<usize, Vec<u8>>,
) -> Option<()> {
    const MAIN: u8 = 0x73;
    const FILE: u8 = 0x74;
    const END: u8 = 0x7b;
    const UNIX: u8 = 3;
    const STORED: u8 = 0x30;
    let mut mark = [0; 7];
    file.read_exact(&mut mark).ok()?;
    if &mark != b"Rar!\x1a\x07\0" {
        return None;
    }
    let mut at = mark.len() as u64;
    loop {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut start = [0; 7];
        if file.read_exact(&mut start).is_err() {
            // Not every file has an end mark.
            return Some(());
        }
        let word = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let long =
            |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let (kind, flags, size) = (start[2], word(&start, 3), word(&start, 5));
        let mut head = start.to_vec();
        head.resize(usize::from(size).max(start.len()), 0);
        file.read_exact(&mut head[start.len()..]).ok()?;
        if usize::from(size) < start.len() || crc32fast::hash(&head[2..]) as u16 != word(&head, 0) {
            return None;
        }
        // Everything after this is encrypted.
        if kind == END || kind == MAIN && flags & 0x80 != 0 {
            return Some(());
        }
        let mut packed = 0;
        if kind == FILE || flags & 0x8000 != 0 {
            packed = u64::from(long(head.get(..11)?, 7));
        }
        if kind == FILE {
            let head = head.get(..32)?;
            let is_link = head[15] == UNIX && long(head, 28) & 0o170_000 == 0o120_000;
            // Neither cut into parts nor encrypted.
            let is_whole = flags & 7 == 0;
            if is_link && is_whole && head[25] == STORED && packed <= LONGEST_NAME as u64 {
                let mut target = vec![0; packed as usize];
                file.read_exact(&mut target).ok()?;
                if crc32fast::hash(&target) == long(head, 16) {
                    links.insert(*index, target);
                }
            }
            // The rest of an item from the part before is not another one.
            *index += usize::from(flags & 1 == 0);
        }
        if kind == FILE && flags & 0x100 != 0 {
            packed |= u64::from(long(head.get(..36)?, 32)) << 32;
        }
        at = at.checked_add(u64::from(size))?.checked_add(packed)?;
    }
}

pub(crate) fn extract(
    archive: &Archive,
    selection: Option<&Selection>,
    output: &mut Output,
    progress: &Progress,
) -> Result<()> {
    let mut wanted = HashMap::new();
    let mut total = 0u64;
    let mut chosen = Vec::new();
    for entry in &archive.entries {
        let Some(at) = place(selection, &entry.path) else {
            continue;
        };
        if entry.locked && archive.password().is_none() {
            return Err(Error::PasswordNeeded);
        }
        chosen.push((at, entry));
        if entry.kind == Kind::Folder {
            output.folder(at, entry.mode, entry.modified)?;
        } else {
            output.parent_of(at)?;
            total = total.saturating_add(entry.size);
            wanted.insert(entry.place.index(), entry);
        }
    }
    disk::require_space(output.destination(), total)?;
    progress.begin(total);
    let mut old_links = None;
    read(archive, &wanted, progress, &mut |entry, header, data| {
        let at = place(selection, &entry.path).expect("only wanted items arrive");
        match header.link_kind {
            0 => {}
            kind if SYMBOLIC.contains(&kind) => {
                if header.target.is_empty() {
                    let links = old_links.get_or_insert_with(|| old_links_of(&archive.path));
                    if let Some(target) = links.get(&entry.place.index()) {
                        return output.link(at, target);
                    }
                    output.note(format!(
                        "The link “{at}” was left out: it is locked or can’t be read."
                    ));
                    return Ok(());
                }
                return output.link(at, native(&header.target).as_bytes());
            }
            HARD_LINK | FILE_COPY => {
                let original = name::clean(&native(&header.target))?;
                return match place(selection, &original) {
                    Some(original) if header.link_kind == HARD_LINK => {
                        output.hard_link(at, original)
                    }
                    Some(original) => output.copy_of(at, original),
                    None => {
                        output.leave_out_copy(at, &original);
                        Ok(())
                    }
                };
            }
            _ => {
                output.note(format!("“{at}” was left out: it is not a file or folder."));
                return Ok(());
            }
        }
        let mut new = output.file(at, entry.mode)?;
        let mut size = 0;
        copy(data, |bytes| {
            size += bytes.len() as u64;
            // Never write more than promised, so a false size can't fill the disk.
            if size > entry.size {
                return Err(Error::damaged(format!("“{}” is too long", entry.path)));
            }
            new.file.write_all(bytes).at(&new.path)
        })
        .map_err(|e| e.into_error(item_error))?;
        if size != entry.size {
            return Err(Error::damaged(format!("“{}” is cut off", entry.path)));
        }
        output.seal(new, entry.modified)
    })
}

pub(crate) fn test(archive: &Archive, progress: &Progress) -> Result<()> {
    let files = archive.entries.iter().filter(|e| e.kind == Kind::File);
    let wanted: HashMap<_, _> = files.map(|e| (e.place.index(), e)).collect();
    progress.begin(wanted.values().fold(0, |sum, e| e.size.saturating_add(sum)));
    read(archive, &wanted, progress, &mut |entry, header, data| {
        let size = copy(data, |_| Ok(())).map_err(|e| e.into_error(item_error))?;
        if header.link_kind == 0 && size != entry.size {
            return Err(Error::damaged(format!("“{}” is cut off", entry.path)));
        }
        Ok(())
    })
}

/// Each problem means starting again, so there is an end to it.
const MOST_DAMAGED: usize = 20;

/// The damaged items, and how many others are good.
pub(crate) fn damaged(archive: &Archive, progress: &Progress) -> Result<(Vec<String>, usize)> {
    let files = archive.entries.iter().filter(|e| e.kind == Kind::File);
    let mut wanted: HashMap<_, _> = files.map(|e| (e.place.index(), e)).collect();
    // Links have no data that could be checked without following them.
    let links = archive.entries.iter().filter(|e| e.kind == Kind::Link);
    let mut good = links.count();
    let mut bad = Vec::new();
    progress.begin(wanted.values().fold(0, |sum, e| e.size.saturating_add(sum)));
    while !wanted.is_empty() && bad.len() < MOST_DAMAGED {
        let mut current = None;
        let mut done = HashSet::new();
        let mut last = None;
        let result = read(archive, &wanted, progress, &mut |entry, header, data| {
            current = Some(entry.place.index());
            let size = copy(data, |_| Ok(())).map_err(|e| e.into_error(item_error))?;
            if header.link_kind == 0 && size != entry.size {
                return Err(Error::damaged("cut off"));
            }
            last = Some(entry.place.index());
            done.extend(last);
            Ok(())
        });
        good += done.len();
        wanted.retain(|index, _| !done.contains(index));
        match result {
            Ok(()) => break,
            Err(Error::Damaged(_)) => {}
            Err(error) => return Err(error),
        }
        // The checksum of an item only fails after all of it was read.
        let mut failed = current.and_then(|index| wanted.remove(&index));
        if failed.is_none() {
            failed = archive
                .entries
                .iter()
                .find(|e| Some(e.place.index()) == last);
            good -= usize::from(failed.is_some());
        }
        let Some(failed) = failed else { break };
        // Whatever comes before it was read already.
        bad.push(failed);
    }
    bad.sort_unstable_by_key(|e| e.place.index());
    Ok((bad.into_iter().map(|e| e.path.clone()).collect(), good))
}

/// Whether this process was started to read a RAR file.
pub fn is_rar_helper(args: &[OsString]) -> bool {
    args.len() == 1 && args[0] == HELPER_FLAG
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A damaged filter in a RAR 3 file makes UnRAR do the first of these.
    #[test]
    fn odd_data_from_unrar_is_harmless() {
        let mut serving = Serving {
            out: Vec::new(),
            password: None,
            wanted: true,
            needed_password: false,
            missing_part: None,
            most_memory: 0,
        };
        let to = &raw mut serving as sys_rar::LPARAM;
        let give = |first, second| callback::<Vec<u8>>(sys_rar::UCM_PROCESSDATA, to, first, second);
        assert_eq!(give(0, 0), 1);
        assert_eq!(give(0, 5), -1);
        assert_eq!(give(to, -1), -1);
        assert_eq!(give(b"abc".as_ptr() as sys_rar::LPARAM, 3), 1);
        assert!(serving.out.ends_with(b"abc"));
    }
}
