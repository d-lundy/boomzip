//! What works without a window: `boomzip zip`, `unzip`, `list` and so on.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use boomzip::{
    Archive, Change, Damage, Error, Existing, IfExists, Kind, Level, MakeFormat, Options, Password,
    Progress, Result, SMALLEST_PART, create, local_time, on_interrupt, printable, read_password,
    remove,
};

const USAGE: &str = "\
Usage:
  boomzip [FILE…]                    open the app
  boomzip --extract ARCHIVE…         extract next to the archives, with a small window
  boomzip --compress PATH…           make one archive next to the files, in the same way
  boomzip zip [OPTION…] OUT PATH…    make an archive. The ending of OUT chooses the kind:
                                     .zip, .7z, .tar, .tar.gz, .tar.xz, .tar.zst, .tar.bz2,
                                     or for one file .gz, .xz, .zst, .bz2
  boomzip unzip [--replace] ARCHIVE [FOLDER]
                                     extract, by default next to the archive
  boomzip list ARCHIVE               show what is inside
  boomzip test ARCHIVE               check every file without extracting
  boomzip add ARCHIVE PATH…          add files to an archive
  boomzip delete ARCHIVE ITEM…       delete items from an archive
  boomzip rename ARCHIVE ITEM NAME   rename an item in an archive

Options for zip:
  --replace      replace OUT if it exists
  --fast         larger, but done sooner
  --best         smaller, but takes longer
  --password     ask for a password (.zip and .7z)
  --hide-names   hide the names of files as well (.7z)
  --skip-junk    leave out .git, node_modules and similar
  --split=SIZE   make parts of at most this size, such as 100MB or 4GB

Option for unzip:
  --replace      replace what is already there. Otherwise the new name gets a number

Option for everything that reads an archive:
  --more-memory  open archives that need more than 1 GB of memory

Opens ZIP, 7z, RAR, TAR, ISO, CAB, DEB and RPM files, and GZ, bzip2, XZ and Zstandard. ZIP, 7z
and TAR files can be changed. Passwords are asked for, or read from the input if it is not a terminal.
";

/// Set by `--more-memory`.
static MORE_MEMORY: AtomicBool = AtomicBool::new(false);

pub fn run(args: &[OsString]) -> ExitCode {
    let mut args = args.to_vec();
    let is_reading = args.first().is_some_and(|first| first != "zip");
    if let Some(at) = args
        .iter()
        .position(|arg| arg == "--more-memory" && is_reading)
    {
        args.remove(at);
        MORE_MEMORY.store(true, Relaxed);
    }
    let command = args.first().and_then(|a| a.to_str()).unwrap_or_default();
    let rest = args.get(1..).unwrap_or_default();
    let result = match (command, rest) {
        ("zip", rest) => match zip_options(rest) {
            Some((options, output, inputs)) => zip(output, inputs, options),
            None => return usage(),
        },
        ("unzip", [flag, rest @ ..]) if flag == "--replace" => match rest {
            [archive] if !is_option(archive) => unzip(archive, None, true),
            [archive, folder] if !is_option(archive) => unzip(archive, Some(folder), true),
            _ => return usage(),
        },
        ("unzip", [archive]) if !is_option(archive) => unzip(archive, None, false),
        ("unzip", [archive, folder]) if !is_option(archive) => unzip(archive, Some(folder), false),
        ("list", [archive]) => list(archive),
        ("test", [archive]) => test(archive),
        ("add", [archive, paths @ ..]) if !paths.is_empty() => add(archive, paths),
        ("delete", [archive, items @ ..]) if !items.is_empty() => delete(archive, items),
        ("rename", [archive, item, name]) => rename(archive, item, name),
        ("--version" | "-V", []) => print(&format!("boomzip {}\n", env!("CARGO_PKG_VERSION"))),
        ("--help" | "-h" | "help", []) => print(USAGE),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The reader of a pipe went away, as in `boomzip list big.zip | head`.
        Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::BrokenPipe => {
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("boomzip: {error}");
            if let Error::TooMuchMemory = error {
                eprintln!("Add --more-memory to open it anyway.");
            }
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprint!("{USAGE}");
    ExitCode::from(2)
}

/// The options, the output and the inputs of `boomzip zip`.
fn zip_options(args: &[OsString]) -> Option<(Options, &OsString, &[OsString])> {
    let mut options = Options::default();
    let mut password = false;
    let count = args.iter().take_while(|arg| is_option(arg)).count();
    let (flags, paths) = args.split_at(count);
    for flag in flags {
        match flag.to_str()? {
            "--replace" => options.if_exists = IfExists::Replace,
            "--fast" => options.level = Level::Fast,
            "--best" => options.level = Level::Best,
            "--password" => password = true,
            "--hide-names" => options.hide_names = true,
            "--skip-junk" => options.skip_junk = true,
            flag => options.split = Some(size(flag.strip_prefix("--split=")?)?),
        }
    }
    let [output, inputs @ ..] = paths else {
        return None;
    };
    options.format = MakeFormat::from_name(&output.to_string_lossy())?;
    let fits = (!password || options.format.can_have_password())
        && (!options.hide_names || password && options.format.can_hide_names());
    if inputs.is_empty() || !fits {
        return None;
    }
    if password {
        options.password = Some(new_password()?);
    }
    Some((options, output, inputs))
}

/// `100MB`, `1.5GB` or a number of bytes.
fn size(text: &str) -> Option<u64> {
    let text = text.to_uppercase();
    let units = [("KB", 1e3), ("MB", 1e6), ("GB", 1e9), ("B", 1.0), ("", 1.0)];
    let (number, unit) = units
        .iter()
        .find_map(|(name, unit)| Some((text.strip_suffix(name)?, unit)))?;
    let size = number.trim().parse::<f64>().ok()? * unit;
    (SMALLEST_PART as f64..1e18)
        .contains(&size)
        .then_some(size as u64)
}

fn new_password() -> Option<Password> {
    let first = read_password("New password: ").ok()?;
    if io::stdin().is_terminal() && read_password("Again: ").ok()? != first {
        eprintln!("boomzip: The passwords are different.");
        return None;
    }
    (!first.is_empty()).then(|| Password::new(first))
}

/// Runs `work`, asking for a password when it turns out to be needed.
fn with_password<T>(work: impl Fn(Option<&Password>) -> Result<T>) -> Result<T> {
    match work(None) {
        Err(Error::PasswordNeeded) => {
            let text = read_password("Password: ").map_err(|source| Error::Io {
                path: PathBuf::from("input"),
                source,
            })?;
            if text.is_empty() {
                return Err(Error::PasswordNeeded);
            }
            work(Some(&Password::new(text)))
        }
        result => result,
    }
}

/// Windows and Linux start a program with the files to open as its arguments.
#[cfg_attr(not(feature = "app"), allow(dead_code))]
pub fn is_for_window(args: &[OsString]) -> bool {
    const COMMANDS: [&str; 8] = [
        "zip", "unzip", "list", "test", "add", "delete", "rename", "help",
    ];
    args.first().is_none_or(|first| {
        !is_option(first)
            && !COMMANDS.iter().any(|command| first == command)
            && args.iter().all(|path| Path::new(path).exists())
    })
}

fn is_option(arg: &OsString) -> bool {
    arg.to_str().is_some_and(|a| a.starts_with('-'))
}

fn print(text: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|source| Error::Io {
            path: PathBuf::from("output"),
            source,
        })
}

fn zip(output: &OsString, inputs: &[OsString], options: Options) -> Result<()> {
    let created = with_progress(|p| create(Path::new(output), inputs, &options, p))?;
    finished(&created.path, &created.notes)
}

fn unzip(archive: &OsString, folder: Option<&OsString>, replace: bool) -> Result<()> {
    let existing = match replace {
        true => Existing::Replace(remove),
        false => Existing::KeepBoth,
    };
    let archive = Path::new(archive);
    let folder = match (folder, archive.parent()) {
        (Some(folder), _) => Path::new(folder),
        (None, Some(parent)) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let extracted = with_password(|password| {
        with_progress(|p| Archive::open(archive, password, p)?.extract(folder, None, existing, p))
    })?;
    finished(&extracted.path, &extracted.notes)
}

fn list(archive: &OsString) -> Result<()> {
    let archive = with_password(|password| {
        with_progress(|p| Archive::open(Path::new(archive), password, p))
    })?;
    let mut text = String::new();
    for entry in &archive.entries {
        let when = match entry.modified.and_then(local_time) {
            Some(t) => format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                t.year, t.month, t.day, t.hour, t.minute
            ),
            None => String::new(),
        };
        let slash = if entry.kind == Kind::Folder { "/" } else { "" };
        let path = printable(&entry.path);
        text.push_str(&format!("{:>14}  {when:16}  {path}{slash}\n", entry.size));
    }
    print(&text)
}

fn test(archive: &OsString) -> Result<()> {
    let (count, damage) = with_password(|password| {
        with_progress(|p| {
            let archive = Archive::open(Path::new(archive), password, p)?;
            Ok((archive.entries.len(), archive.find_damage(p)?))
        })
    })?;
    if damage == Damage::default() {
        return print(&format!("No problems found in {count} items.\n"));
    }
    for path in &damage.items {
        print(&format!("Damaged: {}\n", printable(path)))?;
    }
    if damage.unknown > 0 {
        print(&format!("Couldn’t be checked: {} files\n", damage.unknown))?;
    }
    Err(Error::Damaged("this archive is damaged".into()))
}

fn change(archive: &OsString, change: &Change) -> Result<()> {
    let path = Path::new(archive);
    let notes = with_password(|password| {
        with_progress(|p| Archive::open(path, password, p)?.change(change, p))
    })?;
    finished(path, &notes)
}

fn add(archive: &OsString, paths: &[OsString]) -> Result<()> {
    let add = Change::Add {
        inputs: paths.iter().map(PathBuf::from).collect(),
        folder: String::new(),
        level: Level::default(),
        skip_junk: false,
    };
    change(archive, &add)
}

/// The path of an item as the archive has it. An error if there is none.
fn item(archive: &OsString, item: &OsString) -> Result<String> {
    let path = item.to_string_lossy().trim_end_matches('/').to_owned();
    let archive = with_progress(|p| Archive::open(Path::new(archive), None, p))?;
    let inside = format!("{path}/");
    let mut paths = archive.entries.iter().map(|entry| &entry.path);
    if paths.any(|p| *p == path || p.starts_with(&inside)) {
        return Ok(path);
    }
    let reason = format!("there is no “{}” in this archive", printable(&path));
    Err(Error::Unsupported(reason))
}

fn delete(archive: &OsString, items: &[OsString]) -> Result<()> {
    let items: Result<_> = items.iter().map(|i| item(archive, i)).collect();
    change(archive, &Change::Delete(items?))
}

fn rename(archive: &OsString, old: &OsString, name: &OsString) -> Result<()> {
    let rename = Change::Rename {
        path: item(archive, old)?,
        name: name.to_string_lossy().into_owned(),
    };
    change(archive, &rename)
}

fn finished(path: &Path, notes: &[String]) -> Result<()> {
    for note in notes {
        eprintln!("Note: {}", printable(note));
    }
    print(&format!("{}\n", printable(&path.to_string_lossy())))
}

/// Shows a percentage while `work` runs, and lets Ctrl-C clean up instead of leaving parts.
fn with_progress<T>(work: impl FnOnce(&Progress) -> Result<T>) -> Result<T> {
    on_interrupt();
    let progress = Progress::new();
    if MORE_MEMORY.load(Relaxed) {
        progress.allow_memory();
    }
    let is_seen = io::stderr().is_terminal();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let display = scope.spawn(|| {
            let mut shown = false;
            loop {
                thread::park_timeout(Duration::from_millis(200));
                if done.load(Relaxed) {
                    break;
                }
                // Ctrl-C also has to reach a compressor that has read everything already.
                if progress.check().is_err() {
                    progress.cancel();
                }
                if let Some(fraction) = progress.fraction().filter(|_| is_seen) {
                    eprint!("\r{:3.0}%", fraction * 100.0);
                    shown = true;
                }
            }
            if shown {
                eprint!("\r    \r");
            }
        });
        let result = work(&progress);
        done.store(true, Relaxed);
        display.thread().unpark();
        result
    })
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_of_parts() {
        assert_eq!(size("100MB"), Some(100_000_000));
        assert_eq!(size("1.5 gb"), Some(1_500_000_000));
        assert_eq!(size("5000000"), Some(5_000_000));
        for bad in ["", "MB", "1KB", "-5GB", "nan", "infGB", "1TB", "9e99GB"] {
            assert_eq!(size(bad), None, "{bad}");
        }
    }
}
