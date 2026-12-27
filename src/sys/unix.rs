use std::ffi::{CString, OsStr};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::time::LocalTime;

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

pub(crate) fn read_at(file: &File, buffer: &mut [u8], position: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, position)
}

/// Opens a file without waiting, which a named pipe would otherwise do forever.
pub(crate) fn open_read(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

/// Like `open_read`, but fails for a link.
pub(crate) fn open_read_no_link(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// A file that must not exist yet.
pub(crate) fn create_file(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
}

pub(crate) fn create_folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().create(path)
}

/// Opens a folder to change its times.
pub(crate) fn open_folder(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Type and permissions, as archives store them.
pub(crate) fn mode(meta: &Metadata) -> u32 {
    meta.mode() & 0o177_777
}

pub(crate) fn modified(meta: &Metadata) -> i64 {
    meta.mtime()
}

pub(crate) fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    file.set_permissions(Permissions::from_mode(mode))
}

/// Tells whether two paths are the same file.
pub(crate) fn file_id(_: &Path, meta: &Metadata) -> Option<(u64, u64)> {
    Some((meta.dev(), meta.ino()))
}

/// A name or link target as archives store it.
pub(crate) fn to_archive(name: &OsStr) -> Vec<u8> {
    name.as_bytes().to_vec()
}

/// `Ok(false)` if this system doesn't let us make links.
pub(crate) fn symlink(target: &str, link: &Path) -> io::Result<bool> {
    std::os::unix::fs::symlink(target, link).map(|()| true)
}

/// Makes a folder's contents deletable.
pub(crate) fn unlock(path: &Path) {
    let _ = fs::set_permissions(path, Permissions::from_mode(0o700));
}

/// Renames, but fails with `AlreadyExists` instead of replacing anything.
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (c_from, c_to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both strings are NUL-terminated and outlive the call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(c_from.as_ptr(), c_to.as_ptr(), libc::RENAME_EXCL) };
    // SAFETY: as above.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            c_from.as_ptr(),
            libc::AT_FDCWD,
            c_to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        // Some file systems (exFAT, network shares) can't do it in one step.
        Some(libc::ENOTSUP | libc::EINVAL) => {
            if fs::symlink_metadata(to).is_ok() {
                Err(io::ErrorKind::AlreadyExists.into())
            } else {
                fs::rename(from, to)
            }
        }
        _ => Err(error),
    }
}

#[allow(clippy::unnecessary_cast)] // The field types differ between systems.
pub(crate) fn free_space(folder: &Path) -> io::Result<u64> {
    let path = c_path(folder)?;
    let mut stats = MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: the path is NUL-terminated and `stats` is writable.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so `stats` is filled in.
    let stats = unsafe { stats.assume_init() };
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

/// How much memory this computer has.
pub(crate) fn memory() -> u64 {
    // SAFETY: these only return numbers.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    (pages.max(0) as u64).saturating_mul(size.max(0) as u64)
}

/// Seconds since 1970 to local time. `None` if the system can't represent it.
pub(crate) fn local_time(unix: i64) -> Option<LocalTime> {
    let mut parts = MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call, and an all-zero `tm` is valid.
    let parts = unsafe {
        if libc::localtime_r(&unix, parts.as_mut_ptr()).is_null() {
            return None;
        }
        parts.assume_init()
    };
    LocalTime::from_parts(&parts)
}

/// # Safety
/// `parts` must be fully set.
pub(crate) unsafe fn make_time(parts: &mut libc::tm) -> i64 {
    // SAFETY: as promised by the caller.
    unsafe { libc::mktime(parts) }
}

/// The mark macOS puts on downloads, as its raw value. Linux has none.
#[cfg(target_os = "macos")]
pub(crate) fn download_mark(archive: &File, _: &Path) -> io::Result<Option<Vec<u8>>> {
    use std::os::fd::AsRawFd;
    let mut value = vec![0u8; 4096];
    // SAFETY: the buffer is writable for its whole length.
    let length = unsafe {
        libc::fgetxattr(
            archive.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if length < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOATTR | libc::ENOTSUP | libc::EPERM) => Ok(None),
            _ => Err(error),
        };
    }
    value.truncate(length as usize);
    Ok(Some(value))
}

#[cfg(target_os = "macos")]
pub(crate) fn set_download_mark(item: &File, _: &Path, mark: &[u8]) -> io::Result<()> {
    let result = set_attribute(item, "com.apple.quarantine", mark);
    result.or_else(|error| match error.raw_os_error() {
        Some(libc::ENOTSUP) => Ok(()),
        _ => Err(error),
    })
}

/// Sets an attribute of an open file or folder.
pub(crate) fn set_attribute(item: &File, name: &str, value: &[u8]) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let name = CString::new(name)?;
    let set = || {
        // SAFETY: the name ends with NUL, and the value is readable for its whole length.
        let result = unsafe {
            libc::fsetxattr(
                item.as_raw_fd(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                #[cfg(target_os = "macos")]
                0,
                0,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    let meta = item.metadata()?;
    let permissions = meta.permissions();
    if meta.is_dir() || permissions.mode() & 0o200 != 0 {
        return set();
    }
    // Not even the owner may do this to a read-only file.
    set_mode(item, permissions.mode() | 0o200)?;
    let result = set();
    item.set_permissions(permissions)?;
    result
}

/// The attributes of a file or folder that `keep` wants. Whatever can't be read is left out.
pub(crate) fn attributes(path: &Path, keep: fn(&str) -> bool) -> Vec<(String, Vec<u8>)> {
    let Ok(path) = c_path(path) else {
        return Vec::new();
    };
    // Asks for the size first, and again if it has grown since.
    let read = |get: &dyn Fn(*mut u8, usize) -> isize| -> Option<Vec<u8>> {
        for _ in 0..4 {
            let size = usize::try_from(get(std::ptr::null_mut(), 0)).ok()?;
            if size == 0 {
                return Some(Vec::new());
            }
            let mut data = vec![0; size];
            if let Ok(size) = usize::try_from(get(data.as_mut_ptr(), size)) {
                data.truncate(size);
                return Some(data);
            }
        }
        None
    };
    let names = read(&|data, size| {
        // SAFETY: the path ends with NUL, and `data` is writable for `size` bytes.
        unsafe {
            #[cfg(target_os = "macos")]
            let result = libc::listxattr(path.as_ptr(), data.cast(), size, libc::XATTR_NOFOLLOW);
            #[cfg(target_os = "linux")]
            let result = libc::llistxattr(path.as_ptr(), data.cast(), size);
            result
        }
    });
    let mut all = Vec::new();
    for name in names.unwrap_or_default().split(|b| *b == 0) {
        let Some(name) = std::str::from_utf8(name)
            .ok()
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if !keep(name) {
            continue;
        }
        let Ok(c_name) = CString::new(name) else {
            continue;
        };
        let value = read(&|data, size| {
            // SAFETY: as above, for both strings.
            unsafe {
                #[cfg(target_os = "macos")]
                let result = libc::getxattr(
                    path.as_ptr(),
                    c_name.as_ptr(),
                    data.cast(),
                    size,
                    0,
                    libc::XATTR_NOFOLLOW,
                );
                #[cfg(target_os = "linux")]
                let result = libc::lgetxattr(path.as_ptr(), c_name.as_ptr(), data.cast(), size);
                result
            }
        });
        all.extend(value.map(|value| (name.to_owned(), value)));
    }
    all
}

/// Whether files may be given to other accounts.
pub(crate) fn is_root() -> bool {
    // SAFETY: this only returns a number.
    unsafe { libc::geteuid() == 0 }
}

/// The account and group that own a file.
pub(crate) fn owner(meta: &Metadata) -> (u32, u32) {
    (meta.uid(), meta.gid())
}

/// Asks the system about an account or a group, and reads the answer with `get`. The simpler
/// functions keep their answer in one place for the whole program, where two threads mix it up.
fn look_up<T, R>(
    find: impl Fn(*mut T, *mut libc::c_char, usize, *mut *mut T) -> libc::c_int,
    get: impl Fn(&T) -> R,
) -> Option<R> {
    let mut texts: Vec<libc::c_char> = vec![0; 1 << 10];
    loop {
        let mut answer = MaybeUninit::uninit();
        let mut found = std::ptr::null_mut();
        let error = find(
            answer.as_mut_ptr(),
            texts.as_mut_ptr(),
            texts.len(),
            &mut found,
        );
        // A group can have many members.
        if error == libc::ERANGE && texts.len() < 1 << 20 {
            texts = vec![0; texts.len() * 4];
            continue;
        }
        // SAFETY: if it isn't null, it points to `answer`, which is filled in then.
        return unsafe { found.as_ref() }.filter(|_| error == 0).map(get);
    }
}

/// The names of an account and a group.
pub(crate) fn owner_names((user, group): (u32, u32)) -> [Option<String>; 2] {
    // SAFETY: the names in an answer end with NUL.
    let text = |name| {
        unsafe { std::ffi::CStr::from_ptr(name) }
            .to_str()
            .ok()
            .map(str::to_owned)
    };
    // SAFETY: `look_up` hands over places that are large enough, and their size.
    let user = look_up(
        |to, texts, size, found| unsafe { libc::getpwuid_r(user, to, texts, size, found) },
        |user: &libc::passwd| text(user.pw_name),
    );
    // SAFETY: as above.
    let group = look_up(
        |to, texts, size, found| unsafe { libc::getgrgid_r(group, to, texts, size, found) },
        |group: &libc::group| text(group.gr_name),
    );
    [user.flatten(), group.flatten()]
}

/// The numbers of an account and a group with these names here.
pub(crate) fn owner_numbers(user: &str, group: &str) -> [Option<u32>; 2] {
    let c_text = |text: &str| CString::new(text).ok().filter(|t| !t.is_empty());
    let user = c_text(user).and_then(|name| {
        let name = name.as_ptr();
        // SAFETY: the name ends with NUL and outlives this. The rest is as in `owner_names`.
        look_up(
            |to, texts, size, found| unsafe { libc::getpwnam_r(name, to, texts, size, found) },
            |user: &libc::passwd| user.pw_uid,
        )
    });
    let group = c_text(group).and_then(|name| {
        let name = name.as_ptr();
        // SAFETY: as above.
        look_up(
            |to, texts, size, found| unsafe { libc::getgrnam_r(name, to, texts, size, found) },
            |group: &libc::group| group.gr_gid,
        )
    });
    [user, group]
}

/// Doesn't follow a link.
pub(crate) fn set_owner(path: &Path, (user, group): (u32, u32)) -> io::Result<()> {
    std::os::unix::fs::lchown(path, Some(user), Some(group))
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn download_mark(_: &File, _: &Path) -> io::Result<Option<Vec<u8>>> {
    Ok(None)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_download_mark(_: &File, _: &Path, _: &[u8]) -> io::Result<()> {
    Ok(())
}

/// Calls `interrupt` on Ctrl-C and when asked to end, so work can clean up.
pub fn on_interrupt() {
    extern "C" fn on_signal(_: libc::c_int) {
        crate::interrupt();
    }
    let handler = on_signal as extern "C" fn(libc::c_int);
    // SAFETY: the handler only stores to an atomic, which is allowed in a signal handler.
    unsafe {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(signal, handler as libc::sighandler_t);
        }
    }
}

/// A path as another process of this program understands it.
pub(crate) fn path_bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_bytes().to_vec()
}

pub(crate) fn hide_console(_: &mut std::process::Command) {}

/// The process that reads RAR files has no reason to write any.
pub(crate) fn limit_helper() {
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls get valid pointers, and no other thread runs yet. UnRAR converts file
    // names with the system's functions, which need to know that names are UTF-8.
    unsafe {
        libc::setrlimit(libc::RLIMIT_FSIZE, &raw const none);
        if libc::setlocale(libc::LC_CTYPE, c"C.UTF-8".as_ptr()).is_null() {
            libc::setlocale(libc::LC_CTYPE, c"en_US.UTF-8".as_ptr());
        }
    }
}

/// The reverse of `to_archive`.
pub(crate) fn from_archive(name: &[u8]) -> std::path::PathBuf {
    OsStr::from_bytes(name).into()
}

/// Runs `work` while the terminal doesn't show what is typed.
pub(crate) fn without_echo<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: zeros are a valid value to be overwritten, and the pointers are valid.
    unsafe {
        let mut before: libc::termios = std::mem::zeroed();
        let known = libc::tcgetattr(libc::STDIN_FILENO, &raw mut before) == 0;
        let mut quiet = before;
        quiet.c_lflag &= !libc::ECHO;
        if known {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &raw const quiet);
        }
        let result = work();
        if known {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &raw const before);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Several archives can be made and extracted at the same time.
    #[test]
    fn names_of_owners_dont_get_mixed_up() {
        let names = [0, 1].map(|id| owner_names((id, id)));
        assert!(names[0] != names[1] && names[0].iter().all(Option::is_some));
        std::thread::scope(|scope| {
            for id in [0, 1, 0, 1] {
                let names = &names[id as usize];
                scope.spawn(move || {
                    let [user, group] = names.each_ref().map(|name| name.as_deref().unwrap());
                    for _ in 0..2000 {
                        assert_eq!(owner_names((id, id)), *names);
                        assert_eq!(owner_numbers(user, group), [Some(id); 2]);
                    }
                });
            }
        });
        assert_eq!(owner_names((u32::MAX - 5, u32::MAX - 5)), [None, None]);
        assert_eq!(owner_numbers("nobody has this", ""), [None, None]);
    }
}
