//! Making boomzip the app that archives open with. Nothing here happens unless the user asks.

#![allow(unsafe_code)]

/// Whether archives open with boomzip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Yes,
    No,
    /// Why boomzip can't be chosen as it is now.
    Cannot(&'static str),
}

/// What is left to do after asking the system.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// The system does the rest.
    #[cfg_attr(windows, allow(dead_code))]
    Nothing,
    /// The user decides there.
    #[cfg_attr(not(windows), allow(dead_code))]
    Open(&'static str),
}

/// Tests must not ask the system. Takes a moment, so it belongs in the background.
#[cfg(test)]
pub fn state() -> State {
    tests::NOW.lock().unwrap().unwrap_or(State::No)
}

#[cfg(test)]
pub fn make() -> Result<Next, String> {
    *tests::NOW.lock().unwrap() = Some(State::Yes);
    Ok(Next::Nothing)
}

#[cfg(not(test))]
pub fn state() -> State {
    system::state()
}

/// Takes a moment too.
#[cfg(not(test))]
pub fn make() -> Result<Next, String> {
    system::make()
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
pub mod system {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use objc2::encode::{Encoding, RefEncode};
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSString, NSURL};

    use super::super::ID;
    use super::{Next, State};

    /// The same as in `Info.plist`.
    pub const TYPES: [&str; 11] = [
        "public.zip-archive",
        "public.tar-archive",
        "org.gnu.gnu-zip-archive",
        "org.gnu.gnu-zip-tar-archive",
        "org.7-zip.7-zip-archive",
        "public.bzip2-archive",
        "public.tar-bzip2-archive",
        "org.tukaani.xz-archive",
        "org.tukaani.tar-xz-archive",
        "com.rarlab.rar-archive",
        "io.github.d-lundy.boomzip.zst",
    ];

    #[link(name = "UniformTypeIdentifiers", kind = "framework")]
    unsafe extern "C" {}

    /// Something to call when it is done. Only ever none.
    struct Block;
    // SAFETY: this is how a pointer to a block is described.
    unsafe impl RefEncode for Block {
        const ENCODING_REF: Encoding = Encoding::Block;
    }

    /// Where this app is, if it runs from a bundle.
    pub fn own() -> Option<PathBuf> {
        // SAFETY: getters without arguments that return an object, or nothing where it says so.
        let (id, url): (Option<Retained<NSString>>, Retained<NSURL>) = unsafe {
            let bundle: Retained<AnyObject> = msg_send![class!(NSBundle), mainBundle];
            (
                msg_send![&*bundle, bundleIdentifier],
                msg_send![&*bundle, bundleURL],
            )
        };
        (id?.to_string() == ID).then(|| url.to_file_path())?
    }

    /// As on a disk image. macOS also runs an app from such a place if it wasn't moved since it was
    /// downloaded.
    pub fn is_read_only(path: &Path) -> bool {
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: all zeros is a valid value, the path ends with zero, and `about` can be written.
        unsafe {
            let mut about: libc::statvfs = std::mem::zeroed();
            libc::statvfs(path.as_ptr(), &raw mut about) == 0 && about.f_flag & libc::ST_RDONLY != 0
        }
    }

    fn workspace() -> Retained<AnyObject> {
        // SAFETY: a class method without arguments that returns the one workspace.
        unsafe { msg_send![class!(NSWorkspace), sharedWorkspace] }
    }

    fn kind(name: &str) -> Option<Retained<AnyObject>> {
        // SAFETY: takes a string and returns an object, or nothing if there is no such type.
        unsafe { msg_send![class!(UTType), typeWithIdentifier: &*NSString::from_str(name)] }
    }

    /// The app that opens this type.
    fn opener(name: &str) -> Option<PathBuf> {
        let kind = kind(name)?;
        // SAFETY: takes a type and returns an address, or nothing if no app opens it.
        let url: Option<Retained<NSURL>> =
            unsafe { msg_send![&*workspace(), URLForApplicationToOpenContentType: &*kind] };
        url?.to_file_path()
    }

    pub fn state() -> State {
        let Some(own) = own() else {
            return State::Cannot("This only works in the installed app.");
        };
        if is_read_only(&own) {
            return State::Cannot("Move boomzip to the Applications folder first.");
        }
        match TYPES.iter().all(|name| opener(name).as_ref() == Some(&own)) {
            true => State::Yes,
            false => State::No,
        }
    }

    pub fn make() -> Result<Next, String> {
        let url = own().and_then(NSURL::from_file_path);
        let url = url.ok_or("This only works in the installed app.")?;
        for kind in TYPES.iter().filter_map(|name| kind(name)) {
            // SAFETY: takes an address, a type, and nothing to call afterwards.
            unsafe {
                let () = msg_send![
                    &*workspace(),
                    setDefaultApplicationAtURL: &*url,
                    toOpenContentType: &*kind,
                    completionHandler: std::ptr::null::<Block>(),
                ];
            }
        }
        Ok(Next::Nothing)
    }

    /// Asks the system for real, but only what is chosen now.
    #[cfg(test)]
    #[test]
    fn the_system_knows_who_opens_archives() {
        assert!(kind("public.zip-archive").is_some());
        assert!(kind("there is no such type").is_none());
        assert!(opener("public.zip-archive").is_some_and(|app| app.exists()));
        assert_eq!(own(), None, "a test is not an app");
        assert!(!is_read_only(&std::env::temp_dir()) && is_read_only(Path::new("/")));
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
pub mod system {
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows_sys::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_PROGID, AssocQueryStringW};

    use super::{Next, State};

    /// The same as in `boomzip.iss`.
    pub const ENDINGS: [&str; 12] = [
        ".zip", ".7z", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".tbz2", ".xz", ".txz", ".zst",
        ".tzst",
    ];
    pub const NAME: &str = "boomzip.archive";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Whether the installer told Windows about boomzip, for this user or for everyone.
    fn is_known(to: HKEY) -> bool {
        let (key, name) = (wide("Software\\RegisteredApplications"), wide("boomzip"));
        // SAFETY: both names end with zero, and nothing is written.
        let result = unsafe {
            RegGetValueW(
                to,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        result == 0
    }

    /// Whether the boomzip in this folder was installed for this user alone.
    pub fn installed_for_me(folder: &Path) -> bool {
        let key = wide(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\\
             {5B1C4C7E-6B0E-4B7D-9C39-8C0D8E0B7A51}_is1",
        );
        let name = wide("InstallLocation");
        let mut place = [0u16; 1024];
        let mut size = size_of_val(&place) as u32;
        // SAFETY: both names end with zero, and `size` says how much can be written.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                place.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        let end = place.iter().position(|&unit| unit == 0).unwrap_or(0);
        let place = String::from_utf16_lossy(&place[..end]);
        // With a separator at the end, which paths don't care about.
        let same = |a: &Path, b: &Path| {
            a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
                || (a
                    .canonicalize()
                    .ok()
                    .is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b)))
        };
        result == 0 && same(folder, Path::new(&place))
    }

    /// What opens files with this ending, as the installer calls it.
    fn opener(ending: &str) -> Option<String> {
        let ending = wide(ending);
        let mut name = [0; 260];
        let mut length = name.len() as u32;
        // SAFETY: the ending ends with zero, and `length` says how much can be written.
        let result = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_PROGID,
                ending.as_ptr(),
                null(),
                name.as_mut_ptr(),
                &raw mut length,
            )
        };
        let end = name.iter().position(|&unit| unit == 0)?;
        (result == 0).then(|| String::from_utf16_lossy(&name[..end]))
    }

    pub fn state() -> State {
        if !is_known(HKEY_CURRENT_USER) && !is_known(HKEY_LOCAL_MACHINE) {
            return State::Cannot("This needs the version with an installer.");
        }
        match ENDINGS
            .iter()
            .all(|ending| opener(ending).as_deref() == Some(NAME))
        {
            true => State::Yes,
            false => State::No,
        }
    }

    /// Only the user can change it, on the system's own page about boomzip.
    pub fn make() -> Result<Next, String> {
        Ok(Next::Open(match is_known(HKEY_CURRENT_USER) {
            true => "ms-settings:defaultapps?registeredAppUser=boomzip",
            false => "ms-settings:defaultapps?registeredAppMachine=boomzip",
        }))
    }

    #[cfg(test)]
    #[test]
    fn the_system_knows_who_opens_text() {
        assert!(opener(".txt").is_some());
        // Windows calls it "Unknown".
        let nobody = opener(".there-is-no-such-ending");
        assert!(nobody.is_none_or(|name| name == "Unknown"));
    }
}

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
pub mod system {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use super::super::ID;
    use super::{Next, State};

    /// Lists the types too, so they are only there.
    const ENTRY: &str = include_str!("../../packaging/linux/io.github.d-lundy.boomzip.desktop");

    pub fn types<'a>() -> impl Iterator<Item = &'a str> {
        let line = ENTRY
            .lines()
            .find_map(|line| line.strip_prefix("MimeType="));
        let types = line.unwrap_or_default().split(';');
        // The desktop opens discs and installs packages, and should go on doing so.
        const OTHERS: [&str; 7] = ["iso", "cd-image", "cab", "debian", "x-deb", "rpm", "redhat"];
        types.filter(|kind| !kind.is_empty() && !OTHERS.iter().any(|other| kind.contains(other)))
    }

    /// Whether the desktop has the entry that starts boomzip.
    fn is_installed() -> bool {
        let from = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let own = from("XDG_DATA_HOME").map(PathBuf::from);
        let own = own.or_else(|| Some(PathBuf::from(from("HOME")?).join(".local/share")));
        let all = from("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut folders = own.into_iter().chain(std::env::split_paths(&all));
        folders.any(|f| {
            f.join("applications")
                .join(format!("{ID}.desktop"))
                .is_file()
        })
    }

    fn xdg_mime(words: &[&str]) -> Result<String, String> {
        let output = Command::new("xdg-mime")
            .args(words)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("xdg-mime could not be started: {error}"))?;
        match output.status.success() {
            true => Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
            false => Err("The desktop didn’t accept the change.".into()),
        }
    }

    pub fn state() -> State {
        if !is_installed() {
            return State::Cannot("This only works with an installed package.");
        }
        let entry = format!("{ID}.desktop");
        let is_ours = |kind| xdg_mime(&["query", "default", kind]).is_ok_and(|now| now == entry);
        match types().all(is_ours) {
            true => State::Yes,
            false => State::No,
        }
    }

    pub fn make() -> Result<Next, String> {
        let entry = format!("{ID}.desktop");
        let words = ["default", entry.as_str()];
        let words: Vec<&str> = words.into_iter().chain(types()).collect();
        xdg_mime(&words).map(|_| Next::Nothing)
    }

    #[cfg(test)]
    #[test]
    fn the_entry_lists_the_types() {
        assert!(types().count() > 10 && types().all(|kind| kind.starts_with("application/")));
        for other in [
            "x-iso9660-image",
            "x-cd-image",
            "ms-cab",
            "binary-package",
            "x-deb",
        ] {
            assert!(ENTRY.contains(other));
            let is_there = types().any(|kind| kind.contains(other));
            assert!(!is_there, "{other}");
        }
        assert!(!types().any(|kind| kind.contains("rpm") || kind.contains("redhat")));
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    /// What the system says in tests.
    pub static NOW: Mutex<Option<super::State>> = Mutex::new(None);

    /// The lists here and in the packages have to be the same.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_package_lists_the_same_types() {
        let list = include_str!("../../packaging/Info.plist");
        let types = list.split("<key>LSItemContentTypes</key>").nth(1).unwrap();
        let types = types.split("</array>").next().unwrap();
        let types: Vec<_> = types.split("<string>").skip(1).collect();
        let types = types.iter().map(|t| t.split('<').next().unwrap());
        assert!(types.eq(super::system::TYPES));
    }

    #[cfg(windows)]
    #[test]
    fn the_installer_lists_the_same_endings() {
        use super::system::{ENDINGS, NAME};
        let list = include_str!("../../packaging/windows/boomzip.iss");
        let lines = list
            .lines()
            .filter(|line| line.contains("Capabilities\\FileAssociations"));
        let names = |ending: &str| format!("ValueName: \"{ending}\"; ValueData: \"{NAME}\"");
        assert!(lines.clone().count() == ENDINGS.len());
        assert!(
            lines
                .zip(ENDINGS)
                .all(|(line, ending)| line.contains(&names(ending)))
        );
    }
}
