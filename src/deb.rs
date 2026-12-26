//! Finds the two TAR files inside a DEB file, the packages of Debian and Ubuntu. One has the files,
//! and the other what the package manager needs to know. `tarball.rs` reads them.

use std::path::Path;

use crate::archive::reading;
use crate::packing::Packing;
use crate::source::Source;
use crate::tarball::Part;
use crate::{Error, Result};

/// The file format around them, `ar`, has a line of text in front of each member.
const START: &[u8] = b"!<arch>\ndebian-binary";
const HEAD: usize = 60;
/// Real ones have three, or four with a signature.
const MOST_MEMBERS: usize = 100;

pub(crate) fn is_start(start: &[u8]) -> bool {
    start.starts_with(START)
}

fn text(field: &[u8]) -> &str {
    std::str::from_utf8(field).unwrap_or_default().trim_end()
}

/// The part with the control files first, as it is in the file.
pub(crate) fn parts(source: &Source, path: &Path) -> Result<Vec<Part>> {
    let list = |e| reading(path, "its list of contents can’t be read", e);
    let mut found: Vec<Part> = Vec::new();
    let mut at = 8;
    for _ in 0..MOST_MEMBERS {
        if at >= source.length() {
            break;
        }
        let mut head = [0; HEAD];
        source.read_exact_at(&mut head, at).map_err(list)?;
        let length = text(&head[48..58]).parse::<u64>();
        let (Ok(length), b"`\n") = (length, &head[58..]) else {
            return Err(Error::damaged("its list of contents can’t be read"));
        };
        at += HEAD as u64;
        let end = at.checked_add(length).filter(|&end| end <= source.length());
        let end = end.ok_or_else(|| Error::damaged("the end of the file is missing"))?;
        let name = text(&head[..16]).trim_end_matches('/');
        let folder = match name.split_once(".tar") {
            // Where `dpkg-deb` puts them as well.
            Some(("control", _)) => Some("DEBIAN/"),
            Some(("data", _)) => Some(""),
            _ => None,
        };
        if let Some(folder) = folder {
            let mut start = [0; 16];
            let n = source.read_at(&mut start, at).map_err(list)?;
            let packing = match name.rsplit_once('.') {
                Some((_, "tar")) => None,
                Some((_, "lzma")) => Some(Packing::Xz),
                Some((_, ending)) => Some(Packing::detect(&start[..n]).ok_or_else(|| {
                    Error::Unsupported(format!("it is compressed as “{ending}”"))
                })?),
                None => None,
            };
            found.push(Part {
                at,
                length,
                packing,
                folder,
            });
        }
        // Each starts at an even position.
        at = end + end % 2;
    }
    if found.iter().any(|part| part.folder.is_empty()) {
        Ok(found)
    } else {
        Err(Error::damaged("it has no files inside"))
    }
}
