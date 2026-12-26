//! Moves files to the trash, or the Recycle Bin on Windows.

#![allow(unsafe_code)]

use std::io;
use std::path::Path;

use boomzip::{Extracted, all_parts};

/// Moves the archive to the trash if that is wanted and nothing was left out. Also returns
/// whether it did.
pub fn clear_away_after(
    archive: &Path,
    mut extracted: Extracted,
    is_wanted: bool,
) -> (Extracted, bool) {
    if !is_wanted {
        return (extracted, false);
    }
    if !extracted.notes.is_empty() {
        let note = "The archive was not moved to the trash, because something was left out.";
        extracted.notes.push(note.into());
        return (extracted, false);
    }
    let result = all_parts(archive).iter().try_for_each(|part| trash(part));
    if let Err(error) = &result {
        let note = format!("The archive could not be moved to the trash: {error}");
        extracted.notes.push(note);
    }
    (extracted, result.is_ok())
}

/// Tests must not fill the real trash.
#[cfg(test)]
pub fn trash(path: &Path) -> io::Result<()> {
    boomzip::remove(path)
}

#[cfg(all(target_os = "macos", not(test)))]
pub fn trash(path: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSURL};
    let url = NSURL::from_file_path(path).ok_or(io::ErrorKind::InvalidInput)?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
}

#[cfg(all(windows, not(test)))]
pub fn trash(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    // The list of names ends with an empty one.
    let names: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
    // SAFETY: all zeros is a valid value, and `names` lives until the call returns.
    let (code, is_cancelled) = unsafe {
        let mut job: SHFILEOPSTRUCTW = std::mem::zeroed();
        job.wFunc = FO_DELETE;
        job.pFrom = names.as_ptr();
        // Asks before deleting for good, where there is no Recycle Bin.
        job.fFlags = (flags | FOF_WANTNUKEWARNING) as u16;
        (SHFileOperationW(&mut job), job.fAnyOperationsAborted != 0)
    };
    match code {
        0 if !is_cancelled => Ok(()),
        0 => Err(io::Error::other("cancelled")),
        code => Err(io::Error::other(format!("error {code:#x}"))),
    }
}

/// `gio` comes with GLib, which every common desktop has.
#[cfg(all(target_os = "linux", not(test)))]
pub fn trash(path: &Path) -> io::Result<()> {
    let output = std::process::Command::new("gio")
        .args(["trash", "--"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(boomzip::printable(reason.trim())))
}
