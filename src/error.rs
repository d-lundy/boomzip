use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong. `Display` is what the user reads.
#[derive(Debug)]
pub enum Error {
    Cancelled,
    Io {
        path: PathBuf,
        source: io::Error,
    },
    NotAnArchive,
    Damaged(String),
    UnsafePath(String),
    PasswordNeeded,
    WrongPassword,
    /// It can be tried again with `Progress::allow_memory`.
    TooMuchMemory,
    /// The archive needs more than this computer has.
    NotEnoughMemory,
    /// Something is where the result should go.
    Exists(PathBuf),
    /// A part of a split archive that isn't there.
    MissingPart(String),
    /// The archive was replaced while it was open.
    Changed,
    /// Completes the sentence "boomzip can't open this archive: …".
    Unsupported(String),
    UnsupportedMethod {
        name: String,
        method: u16,
    },
    NoSpace {
        needed: u64,
        free: u64,
    },
    Conflict(String),
    NothingToAdd,
    /// GZ and the like can't hold folders or several files.
    OnlyOneFile,
}

impl Error {
    pub(crate) fn io(path: &Path, source: io::Error) -> Self {
        Error::Io {
            path: path.to_path_buf(),
            source,
        }
    }

    pub(crate) fn damaged(what: impl Into<String>) -> Self {
        Error::Damaged(what.into())
    }
}

/// Attaches the path to an I/O error, so messages can name the file.
pub(crate) trait At<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|source| Error::io(path, source))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use crate::name::printable;
        match self {
            Error::Cancelled => write!(f, "Cancelled."),
            Error::Io { path, source } => {
                let path = printable(&path.to_string_lossy());
                match source.kind() {
                    io::ErrorKind::NotFound => write!(f, "“{path}” was not found."),
                    io::ErrorKind::PermissionDenied => {
                        write!(f, "You don’t have permission to use “{path}”.")
                    }
                    io::ErrorKind::AlreadyExists => write!(f, "“{path}” already exists."),
                    io::ErrorKind::StorageFull => {
                        write!(f, "The disk is full. Nothing was kept.")
                    }
                    _ => write!(f, "Problem with “{path}”: {source}"),
                }
            }
            Error::NotAnArchive => {
                write!(f, "This is not an archive that boomzip can open.")
            }
            Error::Damaged(what) => {
                write!(f, "The archive is damaged: {}.", printable(what))
            }
            Error::UnsafePath(name) => write!(
                f,
                "The archive is not safe to open. It contains the path “{}”, which points outside the archive.",
                printable(name)
            ),
            Error::PasswordNeeded => write!(f, "This archive needs a password."),
            Error::WrongPassword => {
                write!(f, "The password is wrong, or the archive is damaged.")
            }
            Error::TooMuchMemory => write!(
                f,
                "This archive needs more than 1 GB of memory to open, which can slow the computer down."
            ),
            Error::NotEnoughMemory => {
                write!(f, "This archive needs more memory than this computer has.")
            }
            Error::Exists(path) => {
                write!(
                    f,
                    "“{}” already exists.",
                    printable(&path.to_string_lossy())
                )
            }
            Error::MissingPart(name) => write!(
                f,
                "A part of this archive is missing: “{}”. Put all parts in the same folder.",
                printable(name)
            ),
            Error::Changed => write!(f, "The archive changed. Open it again."),
            Error::Unsupported(why) => {
                write!(f, "boomzip can’t open this archive: {}.", printable(why))
            }
            Error::UnsupportedMethod { name, method } => {
                write!(
                    f,
                    "“{}” uses type {method} compression, which boomzip can’t open.",
                    printable(name)
                )
            }
            Error::NoSpace { needed, free } => write!(
                f,
                "Not enough disk space: {} needed, {} free.",
                crate::name::size(*needed),
                crate::name::size(*free)
            ),
            Error::Conflict(name) => write!(
                f,
                "The archive uses “{}” for two different kinds of item.",
                printable(name)
            ),
            Error::NothingToAdd => write!(f, "There is nothing to compress."),
            Error::OnlyOneFile => {
                write!(
                    f,
                    "This format holds only one file. Use ZIP, 7z or TAR for more."
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
