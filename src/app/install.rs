//! Puts a downloaded update in the place of this app. By then `boomzip::update` has checked that it
//! is ours.

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};

use boomzip::update::Version;

/// Whether this copy of boomzip can update itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Itself,
    /// The user gets the new one from its page.
    Page,
}

/// An update that only has to be put in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready(#[cfg_attr(target_os = "linux", allow(dead_code))] PathBuf);

/// Tests must not touch what is installed.
#[cfg(test)]
pub fn way() -> Way {
    *tests::WAY.lock().unwrap()
}

#[cfg(not(test))]
pub use system::way;
pub use system::{prepare, put_in_place, start_again};

/// Starts a program of the system and returns what it says.
#[cfg(target_os = "macos")]
fn ask(program: &str, words: &[&std::ffi::OsStr]) -> Result<String, String> {
    let failed = |reason: String| format!("The update couldn’t be opened: {reason}");
    let output = std::process::Command::new(program)
        .args(words)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| failed(error.to_string()))?;
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
        false => Err(failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        )),
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod system {
    use std::ffi::{CString, OsStr};
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::process::{Command, Stdio};

    use super::super::default_app::system::{is_read_only, own};
    use super::*;

    pub fn way() -> Way {
        // macOS runs an app from a read-only place if it wasn't moved since it was downloaded.
        let can_change = |app: PathBuf| {
            let folder = CString::new(app.parent()?.as_os_str().as_bytes()).ok()?;
            // SAFETY: the path ends with zero.
            let is_writable = unsafe { libc::access(folder.as_ptr(), libc::W_OK) } == 0;
            (is_writable && !is_read_only(&app)).then_some(())
        };
        match own().and_then(can_change) {
            Some(()) => Way::Itself,
            None => Way::Page,
        }
    }

    /// Copies the app out of the disk image, next to where it goes, and starts it once to see
    /// whether it runs here.
    pub fn prepare(download: &Path, version: Version) -> Result<Ready, String> {
        prepare_for(
            download,
            version,
            &own().ok_or("This only works in the installed app.")?,
        )
    }

    pub fn prepare_for(download: &Path, version: Version, own: &Path) -> Result<Ready, String> {
        let new = own.with_file_name(format!(".boomzip-{version}.app"));
        if new.exists() {
            boomzip::remove_tree(&new);
        }
        let mount = download.with_extension("image");
        fs::create_dir(&mount).map_err(|error| error.to_string())?;
        let words = [
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ];
        let words = words.map(OsStr::new);
        let words = [&words[..], &[mount.as_os_str(), download.as_os_str()]].concat();
        // The system is sometimes busy with another disk image for a moment.
        let mut tries = 1;
        while let Err(error) = ask("/usr/bin/hdiutil", &words) {
            if tries == 5 || !error.contains("temporarily unavailable") {
                return Err(error);
            }
            tries += 1;
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let app = mount.join("boomzip.app");
        let copied = ask("/usr/bin/ditto", &[app.as_os_str(), new.as_os_str()]);
        let words = ["detach", "-force"].map(OsStr::new);
        let _ = ask(
            "/usr/bin/hdiutil",
            &[&words[..], &[mount.as_os_str()]].concat(),
        );
        let runs = copied.and_then(|_| {
            let program = new.join("Contents/MacOS/boomzip");
            ask(&program.to_string_lossy(), &[OsStr::new("--version")])
        });
        match runs {
            Ok(name) if name == format!("boomzip {version}") => Ok(Ready(new)),
            other => {
                boomzip::remove_tree(&new);
                Err(other
                    .err()
                    .unwrap_or("The update is another version than it says.".into()))
            }
        }
    }

    /// Changes places with the new app in one step, so there is a whole one at any time.
    pub fn put_in_place(ready: &Ready) -> Result<(), String> {
        swap(
            &ready.0,
            &own().ok_or("This only works in the installed app.")?,
        )
    }

    pub fn swap(new: &Path, own: &Path) -> Result<(), String> {
        let name = |path: &Path| CString::new(path.as_os_str().as_bytes());
        let (Ok(from), Ok(to)) = (name(new), name(own)) else {
            return Err("The app is in a strange place.".into());
        };
        // SAFETY: both paths end with zero.
        let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
        let error = std::io::Error::last_os_error();
        // Now it is the old one, or else the new one that nobody needs.
        boomzip::remove_tree(new);
        match result {
            0 => Ok(()),
            _ => Err(format!("The update couldn’t be put in place: {error}")),
        }
    }

    /// Opens the new app when this one has ended.
    pub fn start_again(_: &Ready) {
        const WAIT: &str = "while kill -0 $1 2>/dev/null; do sleep 0.1; done; exec open \"$2\"";
        let Some(own) = own() else { return };
        let _ = Command::new("/bin/sh")
            .args(["-c", WAIT, "sh", &std::process::id().to_string()])
            .arg(own)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod system {
    use std::process::Command;

    use super::super::default_app::system::installed_for_me;
    use super::*;

    /// The folder this runs from, if the installer made it. The portable one has no uninstaller.
    fn installed() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let folder = exe.parent()?;
        folder
            .join("unins000.exe")
            .is_file()
            .then(|| folder.to_owned())
    }

    pub fn way() -> Way {
        match installed() {
            Some(_) => Way::Itself,
            None => Way::Page,
        }
    }

    pub fn prepare(download: &Path, _: Version) -> Result<Ready, String> {
        Ok(Ready(download.to_owned()))
    }

    /// The installer does it when this app has ended.
    pub fn put_in_place(_: &Ready) -> Result<(), String> {
        Ok(())
    }

    /// The installer waits until this app has ended, and starts the new one. `boomzip.iss` has the
    /// other half.
    pub fn start_again(ready: &Ready) {
        let Some(folder) = installed() else { return };
        let who = match installed_for_me(&folder) {
            true => "/CURRENTUSER",
            false => "/ALLUSERS",
        };
        let _ = Command::new(&ready.0)
            .args(["/SILENT", "/NORESTART", "/UPDATE=1", who])
            .spawn();
    }
}

/// Packages belong to the system's own tools.
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod system {
    use super::*;

    pub fn way() -> Way {
        Way::Page
    }

    pub fn prepare(_: &Path, _: Version) -> Result<Ready, String> {
        Err("This only works on macOS and Windows.".into())
    }

    pub fn put_in_place(_: &Ready) -> Result<(), String> {
        Err("This only works on macOS and Windows.".into())
    }

    pub fn start_again(_: &Ready) {}
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use super::*;

    pub static WAY: Mutex<Way> = Mutex::new(Way::Page);

    /// A real disk image with a small app that only knows its version.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_changes_places_with_a_new_one() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        use super::system::{prepare_for, swap};

        let dir = tempfile::tempdir().unwrap();
        let app = |folder: &str, version: &str| {
            let programs = dir.path().join(folder).join("boomzip.app/Contents/MacOS");
            fs::create_dir_all(&programs).unwrap();
            let program = programs.join("boomzip");
            fs::write(&program, format!("#!/bin/sh\necho boomzip {version}\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        };
        app("Applications", "1.0.0");
        app("image", "1.2.0");
        let download = dir.path().join("new.dmg");
        let words = ["create", "-quiet", "-srcfolder"].map(std::ffi::OsStr::new);
        let image = dir.path().join("image");
        let from_to = [image.as_os_str(), download.as_os_str()];
        ask("/usr/bin/hdiutil", &[&words[..], &from_to].concat()).unwrap();

        let own = dir.path().join("Applications/boomzip.app");
        let says = || fs::read_to_string(own.join("Contents/MacOS/boomzip")).unwrap();
        let names = || fs::read_dir(own.parent().unwrap()).unwrap().count();
        // Not what the signed file promised.
        let other = Version::parse("1.3.0").unwrap();
        assert!(prepare_for(&download, other, &own).is_err());
        assert_eq!(names(), 1);
        assert!(says().contains("1.0.0"));

        fs::remove_dir(download.with_extension("image")).unwrap();
        let version = Version::parse("1.2.0").unwrap();
        let Ready(new) = prepare_for(&download, version, &own).unwrap();
        assert!(says().contains("1.0.0"), "nothing changes yet");
        swap(&new, &own).unwrap();
        assert!(says().contains("1.2.0"));
        assert_eq!(names(), 1, "the old one is gone");
        assert!(swap(&new, &own).is_err() && says().contains("1.2.0"));

        fs::remove_dir(download.with_extension("image")).unwrap();
        fs::write(&download, "not an image").unwrap();
        assert!(prepare_for(&download, version, &own).is_err());
        assert!(names() == 1 && says().contains("1.2.0"));
    }
}
