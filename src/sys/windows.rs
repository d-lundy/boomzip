use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD, ERROR_SHARING_VIOLATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
    GetDiskFreeSpaceExW, GetFileInformationByHandle, MoveFileExW,
};
use windows_sys::Win32::System::Console::{
    ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleCtrlHandler,
    SetConsoleMode,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::time::LocalTime;

/// The full path in the form that has no 260-character limit, ending with a zero.
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let full: Vec<u16> = std::path::absolute(path)?
        .as_os_str()
        .encode_wide()
        .collect();
    if full.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let text = |s: &str| s.encode_utf16().collect::<Vec<_>>();
    let mut out = if full.starts_with(&text(r"\\?\")) || full.starts_with(&text(r"\\.\")) {
        full
    } else if full.starts_with(&text(r"\\")) {
        [&text(r"\\?\UNC\")[..], &full[2..]].concat()
    } else {
        [text(r"\\?\"), full].concat()
    };
    out.push(0);
    Ok(out)
}

pub(crate) fn read_at(file: &File, buffer: &mut [u8], position: u64) -> io::Result<usize> {
    file.seek_read(buffer, position)
}

pub(crate) fn open_read(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Like `open_read`, but fails for a link.
pub(crate) fn open_read_no_link(path: &Path) -> io::Result<File> {
    // Opening the link itself would also stop OneDrive from fetching its files.
    if fs::symlink_metadata(path)?.is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}

/// A file that must not exist yet. Unix permissions mean nothing here.
pub(crate) fn create_file(path: &Path, _: u32) -> io::Result<File> {
    File::create_new(path).map_err(|error| {
        // Windows reports a folder in the way as "access denied".
        match error.kind() == io::ErrorKind::PermissionDenied && path.is_dir() {
            true => io::ErrorKind::AlreadyExists.into(),
            false => error,
        }
    })
}

pub(crate) fn create_folder(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

/// Opens a folder to change its times.
pub(crate) fn open_folder(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// Type and permissions, as archives store them. Other systems expect sensible ones.
pub(crate) fn mode(meta: &Metadata) -> u32 {
    if meta.is_symlink() {
        0o120_777
    } else if meta.is_dir() {
        0o040_755
    } else if meta.permissions().readonly() {
        0o100_444
    } else {
        0o100_644
    }
}

pub(crate) fn modified(meta: &Metadata) -> i64 {
    let Ok(time) = meta.modified() else { return 0 };
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

pub(crate) fn set_mode(_: &File, _: u32) -> io::Result<()> {
    Ok(())
}

/// Tells whether two paths are the same file.
pub(crate) fn file_id(path: &Path, _: &Metadata) -> Option<(u64, u64)> {
    let file = File::open(path).ok()?;
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: the handle is open and `info` is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return None;
    }
    // SAFETY: the call succeeded, so `info` is filled in.
    let info = unsafe { info.assume_init() };
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Some((info.dwVolumeSerialNumber.into(), index))
}

/// A name or link target as archives store it.
pub(crate) fn to_archive(name: &OsStr) -> Vec<u8> {
    name.to_string_lossy().replace('\\', "/").into_bytes()
}

/// `Ok(false)` if this system doesn't let us make links. It needs Developer Mode or an
/// administrator.
pub(crate) fn symlink(target: &str, link: &Path) -> io::Result<bool> {
    let target = PathBuf::from(target.replace('/', "\\"));
    let to_folder = link
        .parent()
        .is_some_and(|folder| fs::metadata(folder.join(&target)).is_ok_and(|m| m.is_dir()));
    let result = if to_folder {
        std::os::windows::fs::symlink_dir(&target, link)
    } else {
        std::os::windows::fs::symlink_file(&target, link)
    };
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) fn unlock(_: &Path) {}

/// Renames, but fails with `AlreadyExists` instead of replacing anything.
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (wide_from, wide_to) = (wide(from)?, wide(to)?);
    for attempt in 0.. {
        // SAFETY: both strings are zero-terminated and outlive the call.
        if unsafe { MoveFileExW(wide_from.as_ptr(), wide_to.as_ptr(), 0) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        let code = error.raw_os_error().unwrap_or_default() as u32;
        if !matches!(code, ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION) {
            return Err(error);
        }
        // Windows reports a folder in the way as "access denied".
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        // Virus scanners hold on to new files for a moment.
        if attempt == 20 {
            return Err(error);
        }
        thread::sleep(Duration::from_millis(50));
    }
    unreachable!()
}

pub(crate) fn free_space(folder: &Path) -> io::Result<u64> {
    let mut path = wide(folder)?;
    path.pop();
    // Network shares need the final separator.
    if path.last() != Some(&u16::from(b'\\')) {
        path.push(b'\\'.into());
    }
    path.push(0);
    let mut free = 0;
    // SAFETY: the path is zero-terminated, `free` is writable, and the others may be null.
    if unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

/// How much memory this computer has.
pub(crate) fn memory() -> u64 {
    // SAFETY: zeros are valid, and the structure is writable and says how long it is.
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        match GlobalMemoryStatusEx(&mut status) {
            0 => 0,
            _ => status.ullTotalPhys,
        }
    }
}

/// Seconds since 1970 to local time. `None` if the system can't represent it.
pub(crate) fn local_time(unix: i64) -> Option<LocalTime> {
    // Outside this range the C library may end the program.
    if !(0..=32_535_215_999).contains(&unix) {
        return None;
    }
    let mut parts = MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call, and an all-zero `tm` is valid.
    let parts = unsafe {
        if libc::localtime_s(parts.as_mut_ptr(), &unix) != 0 {
            return None;
        }
        parts.assume_init()
    };
    LocalTime::from_parts(&parts)
}

/// # Safety
/// `parts` must be fully set.
pub(crate) unsafe fn make_time(parts: &mut libc::tm) -> i64 {
    unsafe extern "C" {
        fn _mktime64(parts: *mut libc::tm) -> i64;
    }
    // SAFETY: as promised by the caller. This is what `mktime` is in the C headers.
    unsafe { _mktime64(parts) }
}

/// The hidden stream where Windows notes that a file was downloaded.
fn mark_path(path: &Path) -> PathBuf {
    let mut full = path.as_os_str().to_owned();
    full.push(":Zone.Identifier");
    full.into()
}

pub(crate) fn download_mark(_: &File, path: &Path) -> io::Result<Option<Vec<u8>>> {
    // A missing mark and a disk without such streams look alike, and mean the same.
    let Ok(stream) = File::open(mark_path(path)) else {
        return Ok(None);
    };
    let mut mark = Vec::new();
    stream.take(64 << 10).read_to_end(&mut mark)?;
    Ok(Some(mark))
}

pub(crate) fn set_download_mark(item: &File, path: &Path, mark: &[u8]) -> io::Result<()> {
    // Windows only checks files.
    if item.metadata().is_ok_and(|m| m.is_dir()) {
        return Ok(());
    }
    match File::create(mark_path(path)) {
        Ok(mut stream) => stream.write_all(mark),
        // Disks without hidden streams, such as USB sticks, can't hold the mark.
        Err(e) if matches!(e.raw_os_error(), Some(1 | 50 | 87 | 123)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Calls `interrupt` on Ctrl-C and when asked to end, so work can clean up.
pub fn on_interrupt() {
    unsafe extern "system" fn on_event(_: u32) -> i32 {
        crate::interrupt();
        1
    }
    // SAFETY: the handler only stores to an atomic and stays valid for the whole run.
    unsafe {
        SetConsoleCtrlHandler(Some(on_event), 1);
    }
}

/// A path as another process of this program understands it.
pub(crate) fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

pub(crate) fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

pub(crate) fn limit_helper() {}

/// The reverse of `to_archive`.
pub(crate) fn from_archive(name: &[u8]) -> PathBuf {
    String::from_utf8_lossy(name).into_owned().into()
}

/// Runs `work` while the console doesn't show what is typed.
pub(crate) fn without_echo<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: the handle belongs to this process and the pointer is valid.
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let mut before = 0;
        let known = GetConsoleMode(input, &raw mut before) != 0;
        if known {
            SetConsoleMode(input, before & !ENABLE_ECHO_INPUT);
        }
        let result = work();
        if known {
            SetConsoleMode(input, before);
        }
        result
    }
}

/// Windows has nothing like it.
pub(crate) fn attributes(_: &Path, _: fn(&str) -> bool) -> Vec<(String, Vec<u8>)> {
    Vec::new()
}

pub(crate) fn set_attribute(_: &File, _: &str, _: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The owners in archives are accounts on Unix systems.
pub(crate) fn is_root() -> bool {
    false
}

pub(crate) fn owner(_: &Metadata) -> (u32, u32) {
    (0, 0)
}

pub(crate) fn owner_names(_: (u32, u32)) -> [Option<String>; 2] {
    [None, None]
}

pub(crate) fn owner_numbers(_: &str, _: &str) -> [Option<u32>; 2] {
    [None, None]
}

pub(crate) fn set_owner(_: &Path, _: (u32, u32)) -> io::Result<()> {
    Ok(())
}
