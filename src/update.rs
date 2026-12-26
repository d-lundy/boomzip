//! Finds out whether there is a newer boomzip, and downloads it.
//!
//! Each release has a file `update.txt` with its version and the checksums of its files. It is
//! signed with a key that only the release workflow has. Nothing in it is believed, and nothing it
//! names is used, before that signature is checked. Without that, whoever controls the connection
//! or the page could run any program here.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

use crate::Progress;

/// Where the releases are. Another place and key can be built in to try an update.
const PAGE: &str = match option_env!("BOOMZIP_UPDATE_PAGE") {
    Some(page) => page,
    None => "https://github.com/d-lundy/boomzip/releases",
};
const KEY: &str = match option_env!("BOOMZIP_UPDATE_KEY") {
    Some(key) => key,
    None => include_str!("../packaging/update.pub"),
};

/// It has less than 1 KB now.
const MOST_ABOUT: u64 = 64 << 10;
/// Far more than any boomzip, and little enough to not fill a disk.
const MOST_DOWNLOADED: u64 = 100 << 20;

/// How the file that updates this system ends. The others are updated by hand.
const FILE: Option<&str> = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("macos-arm64.dmg")
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some("windows-x64-setup.exe")
} else if cfg!(all(windows, target_arch = "aarch64")) {
    Some("windows-arm64-setup.exe")
} else {
    None
};

#[derive(Debug)]
pub enum Problem {
    Cancelled,
    /// Only on Linux. The other systems come with it.
    NoCurl,
    NotReached,
    /// Not signed by us, or not what we signed.
    NotOurs,
    Io(io::Error),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled."),
            Self::NoCurl => f.write_str("Looking for updates needs the program “curl”."),
            Self::NotReached => f.write_str("GitHub couldn’t be reached. Try again later."),
            Self::NotOurs => f.write_str(
                "The update is damaged or not from boomzip’s makers, so it was not used.",
            ),
            Self::Io(error) => write!(f, "The update couldn’t be saved: {error}"),
        }
    }
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

type Result<T> = std::result::Result<T, Problem>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// `1.2.3` and nothing else.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let is_number = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            is_number.then(|| part.parse().ok()).flatten()
        });
        let version = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self(version))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// A release that is signed by us.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Size and SHA-256 of the file for this system, if there is one.
    file: Option<(u64, String)>,
}

impl Release {
    /// Reads `update.txt`: the signature, an empty line, and what was signed. Lines that a later
    /// version may add are ignored.
    fn parse(text: &str, key: &PublicKey) -> Option<Self> {
        let (signature, signed) = text.split_once("\n\n")?;
        let signature = Signature::decode(signature).ok()?;
        key.verify(signed.as_bytes(), &signature, false).ok()?;
        let lines = || signed.lines().filter_map(|line| line.split_once('='));
        let value =
            |wanted: &str| lines().find_map(|(name, value)| (name == wanted).then_some(value));
        // The same key may sign other apps.
        if value("app")? != "boomzip" {
            return None;
        }
        let version = Version::parse(value("version")?)?;
        let wanted = FILE.map(|ending| format!("boomzip-{version}-{ending}"));
        let file = lines()
            .filter(|(name, _)| *name == "file")
            .find_map(|(_, value)| {
                let mut words = value.split(' ');
                let is_it = words.next() == wanted.as_deref();
                let (size, sum) = (words.next()?.parse().ok()?, words.next()?);
                (is_it && size <= MOST_DOWNLOADED).then(|| (size, sum.to_owned()))
            });
        Some(Self { version, file })
    }

    /// Only for pictures and tests of the window.
    #[doc(hidden)]
    pub fn pretend(version: &str) -> Option<Self> {
        Some(Self {
            version: Version::parse(version)?,
            file: Some((0, String::new())),
        })
    }

    /// Whether `download` can get it.
    pub fn has_file(&self) -> bool {
        self.file.is_some()
    }
}

/// Where updates come from.
#[derive(Clone, Debug)]
pub struct Source {
    page: String,
    key: PublicKey,
    /// What is running now. Only newer ones are updates.
    current: Version,
}

impl Source {
    /// `None` if this boomzip was built without a key.
    pub fn standard() -> Option<Self> {
        Self::new(PAGE, KEY, env!("CARGO_PKG_VERSION"))
    }

    pub fn new(page: &str, key: &str, current: &str) -> Option<Self> {
        Some(Self {
            page: page.to_owned(),
            key: PublicKey::decode(key).ok()?,
            current: Version::parse(current)?,
        })
    }

    /// The page that tells people what is new.
    pub fn page(&self, version: Version) -> String {
        format!("{}/tag/v{version}", self.page)
    }

    /// The newest release, if it is newer than this one. `folder` is for a temporary file.
    pub fn look(&self, folder: &Path, progress: &Progress) -> Result<Option<Release>> {
        let to = folder.join("update.txt");
        let address = format!("{}/latest/download/update.txt", self.page);
        self.fetch(&address, &to, MOST_ABOUT, progress)?;
        let mut text = String::new();
        File::open(&to)?
            .take(MOST_ABOUT)
            .read_to_string(&mut text)
            .map_err(|_| Problem::NotOurs)?;
        let release = Release::parse(&text, &self.key).ok_or(Problem::NotOurs)?;
        // Never back to an old one, which may have a problem that is known by now.
        Ok(Some(release).filter(|release| release.version > self.current))
    }

    /// Gets the file for this system into `folder`. It is what was signed, or an error.
    pub fn download(
        &self,
        release: &Release,
        folder: &Path,
        progress: &Progress,
    ) -> Result<PathBuf> {
        let (Some(ending), Some((size, sum))) = (FILE, &release.file) else {
            return Err(Problem::NotReached);
        };
        let version = release.version;
        let name = format!("boomzip-{version}-{ending}");
        let to = folder.join(&name);
        let address = format!("{}/download/v{version}/{name}", self.page);
        progress.begin(*size);
        // What is there of a refused one is of no use.
        self.fetch(&address, &to, *size, progress)
            .inspect_err(|_| {
                let _ = fs::remove_file(&to);
            })?;
        let mut file = File::open(&to)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 64 << 10];
        loop {
            match file.read(&mut buffer)? {
                0 => break,
                count => hash.update(&buffer[..count]),
            }
        }
        let is_right = |byte: usize, found: u8| {
            sum.get(byte * 2..byte * 2 + 2) == Some(&format!("{found:02x}"))
        };
        let hash = hash.finalize();
        let is_ours = sum.len() == 64
            && file.metadata()?.len() == *size
            && hash.iter().enumerate().all(|(i, &byte)| is_right(i, byte));
        if !is_ours {
            let _ = fs::remove_file(&to);
            return Err(Problem::NotOurs);
        }
        Ok(to)
    }

    /// Downloads with `curl`, which macOS and Windows come with. A library for this would be a
    /// large part of boomzip. It sends the address and "boomzip", and nothing else.
    fn fetch(&self, address: &str, to: &Path, most: u64, progress: &Progress) -> Result<()> {
        // `https` only, also after GitHub sends us on. Tests use files.
        let kind = self.page.split(':').next().unwrap_or("https");
        let kind = format!("={kind}");
        let mut curl = Command::new(curl());
        curl.args(["--disable", "--silent", "--fail", "--location"])
            .args(["--max-redirs", "5", "--user-agent", "boomzip"])
            .args([
                "--connect-timeout",
                "15",
                "--speed-limit",
                "1",
                "--speed-time",
                "30",
            ])
            .args(["--proto", &kind, "--proto-redir", &kind])
            .args(["--max-filesize", &most.to_string()])
            .arg("--output")
            .arg(to)
            .args(["--url", address])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const NO_WINDOW: u32 = 0x0800_0000;
            curl.creation_flags(NO_WINDOW);
        }
        let mut curl = Running(curl.spawn().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Problem::NoCurl,
            _ => Problem::Io(error),
        })?);
        let mut before = 0;
        loop {
            let status = curl.0.try_wait()?;
            let now = fs::metadata(to).map_or(0, |file| file.len());
            progress.add(now.saturating_sub(before));
            before = before.max(now);
            // Not every curl keeps to its limit when it isn't told the size.
            if now > most {
                return Err(Problem::NotOurs);
            }
            match status {
                Some(status) if status.success() => return Ok(()),
                // It is larger than it may be.
                Some(status) if status.code() == Some(63) => return Err(Problem::NotOurs),
                Some(_) => return Err(Problem::NotReached),
                None => {}
            }
            progress.check().map_err(|_| Problem::Cancelled)?;
            thread::sleep(Duration::from_millis(30));
        }
    }
}

/// Stops when nobody waits for it any more.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The system's own, not one that lies somewhere in the search path.
fn curl() -> PathBuf {
    if cfg!(target_os = "macos") {
        "/usr/bin/curl".into()
    } else if cfg!(windows) {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        Path::new(&system).join("System32\\curl.exe")
    } else {
        "curl".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = include_str!("../tests/samples/updates/key.pub");
    const NEW: &str = include_str!("../tests/samples/updates/new.txt");
    const OTHER_APP: &str = include_str!("../tests/samples/updates/other-app.txt");
    const ODD_VERSION: &str = include_str!("../tests/samples/updates/odd-version.txt");
    const CONTENTS: &str = "a new boomzip\n";

    #[test]
    fn versions_are_compared_as_numbers() {
        let version = |text| Version::parse(text).unwrap();
        assert!(version("0.10.0") > version("0.9.9") && version("1.0.0") > version("0.99.99"));
        assert_eq!(version("0.2.0").to_string(), "0.2.0");
        for odd in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1.2.+3",
            "v1.2.3",
            "1..3",
            "1.2.99999999999",
        ] {
            assert_eq!(Version::parse(odd), None, "{odd}");
        }
    }

    #[test]
    fn only_what_we_signed_is_believed() {
        let key = PublicKey::decode(TEST_KEY).unwrap();
        let release = Release::parse(NEW, &key).unwrap();
        assert_eq!(release.version.to_string(), "9.9.9");
        assert_eq!(release.has_file(), FILE.is_some());
        assert_eq!(Release::parse(OTHER_APP, &key), None);
        assert_eq!(Release::parse(ODD_VERSION, &key), None);
        // A valid key, but not ours.
        let other = "x\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        assert_eq!(
            Release::parse(NEW, &PublicKey::decode(other).unwrap()),
            None
        );
        // Not one byte may change, in the signature or in what it is for. Only the first comment
        // isn't signed, and it isn't used.
        let start = NEW.find('\n').unwrap() + 1;
        for at in start..NEW.len() {
            let mut bytes = NEW.as_bytes().to_vec();
            bytes[at] ^= 1;
            let changed = String::from_utf8(bytes).unwrap();
            assert_eq!(Release::parse(&changed, &key), None, "{at}");
        }
        for cut in 0..NEW.len() {
            assert_eq!(Release::parse(&NEW[..cut], &key), None, "{cut}");
        }
        assert_eq!(Release::parse(&format!("{NEW}version=1.0.0\n"), &key), None);
    }

    /// The releases page as a folder. `curl` reads it as it would read the real one.
    struct Page(tempfile::TempDir);

    impl Page {
        fn new(about: &str, contents: &str) -> Self {
            let page = Self(tempfile::tempdir().unwrap());
            let latest = page.path("latest/download");
            let files = page.path("download/v9.9.9");
            fs::create_dir_all(&latest).unwrap();
            fs::create_dir_all(&files).unwrap();
            fs::create_dir(page.path("to")).unwrap();
            fs::write(latest.join("update.txt"), about).unwrap();
            if let Some(ending) = FILE {
                fs::write(files.join(format!("boomzip-9.9.9-{ending}")), contents).unwrap();
            }
            page
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn source(&self, current: &str) -> Source {
            let folder = self.0.path().to_str().unwrap().replace('\\', "/");
            let page = format!("file:///{}", folder.trim_start_matches('/'));
            Source::new(&page, TEST_KEY, current).unwrap()
        }

        fn look(&self, current: &str) -> Result<Option<Release>> {
            self.source(current)
                .look(&self.path("to"), &Progress::new())
        }
    }

    #[test]
    fn only_a_newer_one_is_an_update() {
        let page = Page::new(NEW, CONTENTS);
        assert!(page.look("0.2.0").unwrap().is_some());
        assert!(page.look("9.9.8").unwrap().is_some());
        assert!(page.look("9.9.9").unwrap().is_none());
        assert!(page.look("10.0.0").unwrap().is_none());

        let changed = NEW.replace("version=9.9.9", "version=9.9.7");
        let page = Page::new(&changed, CONTENTS);
        assert!(matches!(page.look("0.2.0"), Err(Problem::NotOurs)));
        let page = Page::new("<html>Sign in to this network</html>", CONTENTS);
        assert!(matches!(page.look("0.2.0"), Err(Problem::NotOurs)));
        let page = Page::new(&"a".repeat(MOST_ABOUT as usize + 1), CONTENTS);
        assert!(page.look("0.2.0").is_err());
        fs::remove_file(page.path("latest/download/update.txt")).unwrap();
        assert!(matches!(page.look("0.2.0"), Err(Problem::NotReached)));
    }

    #[test]
    fn a_download_is_what_was_signed() {
        let page = Page::new(NEW, CONTENTS);
        let release = page.look("0.2.0").unwrap().unwrap();
        let progress = Progress::new();
        let get = |page: &Page| {
            page.source("0.2.0")
                .download(&release, &page.path("to"), &progress)
        };
        if FILE.is_none() {
            assert!(matches!(get(&page), Err(Problem::NotReached)));
            return;
        }
        let file = get(&page).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), CONTENTS);
        assert_eq!(progress.fraction(), Some(1.0));
        // Another file of the same size, one that is cut off, and one that never ends.
        let longer = format!("{CONTENTS}x");
        let endless = CONTENTS.repeat(100_000);
        for contents in ["a bad boomzip\n", "a new", "", &longer, &endless] {
            let page = Page::new(NEW, contents);
            let result = get(&page);
            let bytes = contents.len();
            assert!(matches!(result, Err(Problem::NotOurs)), "{bytes} bytes");
            let left = fs::read_dir(page.path("to")).unwrap();
            let left = left.filter(|file| file.as_ref().unwrap().file_name() != "update.txt");
            assert_eq!(left.count(), 0, "{bytes} bytes");
        }
        let cancelled = Progress::new();
        cancelled.cancel();
        let result = page
            .source("0.2.0")
            .download(&release, &page.path("to"), &cancelled);
        assert!(!matches!(
            result,
            Err(Problem::NotOurs | Problem::NotReached)
        ));
    }

    /// The real page may only be reached safely, wherever it sends us.
    #[test]
    fn other_ways_to_the_page_are_refused() {
        assert!(PAGE.starts_with("https://") || option_env!("BOOMZIP_UPDATE_PAGE").is_some());
        let page = Page::new(NEW, CONTENTS);
        let mut source = page.source("0.2.0");
        let address = format!("{}/latest/download/update.txt", source.page);
        source.page = "https://example.invalid".into();
        let to = page.path("to/update.txt");
        let result = source.fetch(&address, &to, MOST_ABOUT, &Progress::new());
        assert!(matches!(result, Err(Problem::NotReached)) && !to.exists());
    }
}
