//! Tags, comments and other attributes that macOS and Linux keep next to a file's contents.
//!
//! TAR files have records for them. ZIP files have none, so macOS puts them into hidden files
//! called "AppleDouble", and so does boomzip.

use std::path::Path;

use crate::name::APPLE_DOUBLE;
use crate::sys;

/// Names and values.
pub(crate) type Attributes = Vec<(String, Vec<u8>)>;

/// Old icons and sounds are the only large ones.
pub(crate) const MOST: usize = 16 << 20;
/// TAR readers don't expect more than this in a header, and boomzip reads up to 4 MB.
pub(crate) const MOST_IN_TAR: usize = 2 << 20;

const FINDER_INFO: &str = "com.apple.FinderInfo";
const RESOURCES: &str = "com.apple.ResourceFork";
/// In front of the name of an attribute in a TAR file.
pub(crate) const TAR_PREFIX: &str = "SCHILY.xattr.";
/// Where macOS looks for them in a ZIP file.
const FOLDER: &str = "__MACOSX/";

/// Whether an attribute belongs to the file and not to this computer. Everything else is neither
/// saved nor restored: where a file was downloaded, whether it is safe, or what opens it.
fn is_kept(name: &str) -> bool {
    if cfg!(target_os = "linux") {
        return name.starts_with("user.");
    }
    if let Some(apple) = name.strip_prefix("com.apple.") {
        return matches!(name, FINDER_INFO | RESOURCES)
            || apple.starts_with("cs.")
            || matches!(
                apple,
                "metadata:_kMDItemUserTags" | "metadata:kMDItemFinderComment"
            );
    }
    // The last ones are from Linux, where they protect the system.
    let foreign = ["com.dropbox.", "security.", "system.", "trusted."];
    cfg!(target_os = "macos") && !foreign.iter().any(|start| name.starts_with(start))
}

fn says_something(name: &str, value: &[u8]) -> bool {
    // Many files only have the mark that hides their ending.
    let is_plain = |(at, byte): (usize, &u8)| *byte == 0 || at == 9 && *byte == 0x10;
    name != FINDER_INFO || !value.iter().enumerate().all(is_plain)
}

/// The attributes of a file or folder that are worth keeping.
pub(crate) fn of(path: &Path) -> Attributes {
    let mut all = sys::attributes(path, is_kept);
    all.retain(|(name, value)| says_something(name, value));
    all
}

/// Leaves only what may be set on a file here.
pub(crate) fn allowed(mut all: Attributes) -> Attributes {
    all.retain(|(name, value)| is_kept(name) && says_something(name, value));
    all
}

pub(crate) fn size(all: &Attributes) -> usize {
    all.iter()
        .map(|(name, value)| name.len() + value.len())
        .sum()
}

/// The path of the hidden file for the item `name` in a ZIP file.
pub(crate) fn companion(name: &[u8]) -> Vec<u8> {
    let name = name.strip_suffix(b"/").unwrap_or(name);
    let start = name.iter().rposition(|b| *b == b'/').map_or(0, |at| at + 1);
    [FOLDER.as_bytes(), &name[..start], b"._", &name[start..]].concat()
}

/// The path of the item that a hidden file belongs to.
pub(crate) fn owner(path: &str) -> Option<String> {
    let path = path.strip_prefix(FOLDER).unwrap_or(path);
    let start = path.rfind('/').map_or(0, |at| at + 1);
    let name = path[start..].strip_prefix("._")?;
    (!name.is_empty()).then(|| format!("{}{name}", &path[..start]))
}

const VERSION: [u8; 4] = [0, 2, 0, 0];
/// The two parts of the file: what Finder knows, with everything else after it, and resources.
const FINDER_PART: u32 = 9;
const RESOURCE_PART: u32 = 2;
/// Where the first part starts, and how long the part of it is that Finder reads.
const START: usize = 50;
const FINDER_SIZE: usize = 32;
/// Where the list of other attributes starts, and its first item.
const LIST: usize = START + FINDER_SIZE + 2;
const ITEMS: usize = LIST + 36;

pub(crate) fn to_apple_double(all: &Attributes) -> Vec<u8> {
    let special = |name| {
        all.iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| &value[..])
    };
    let others = all
        .iter()
        .filter(|(name, _)| name != FINDER_INFO && name != RESOURCES && name.len() < 255);
    let item_size = |name: &str| (11 + name.len() + 1).next_multiple_of(4);
    let names: usize = others.clone().map(|(name, _)| item_size(name)).sum();
    let values: usize = others.clone().map(|(_, value)| value.len()).sum();
    let start = ITEMS + names;
    let end = start + values;
    let resources = special(RESOURCES).unwrap_or(&[]);
    let mut finder = special(FINDER_INFO).unwrap_or(&[]).to_vec();
    finder.resize(FINDER_SIZE, 0);

    let mut out = Vec::with_capacity(end + resources.len());
    let number = |out: &mut Vec<u8>, value: usize| out.extend((value as u32).to_be_bytes());
    out.extend(APPLE_DOUBLE);
    out.extend(VERSION);
    out.extend(b"Mac OS X        ");
    out.extend([0, 2]);
    let parts = [
        (FINDER_PART, START, end - START),
        (RESOURCE_PART, end, resources.len()),
    ];
    for (kind, start, length) in parts {
        number(&mut out, kind as usize);
        number(&mut out, start);
        number(&mut out, length);
    }
    out.extend(finder);
    out.extend([0, 0]);
    out.extend(b"ATTR");
    for value in [0, end, start, values, 0, 0, 0] {
        number(&mut out, value);
    }
    out.extend([0, 0]);
    out.extend((others.clone().count() as u16).to_be_bytes());
    let mut at = start;
    for (name, value) in others.clone() {
        let item = out.len();
        number(&mut out, at);
        number(&mut out, value.len());
        out.extend([0, 0, name.len() as u8 + 1]);
        out.extend(name.as_bytes());
        out.resize(item + item_size(name), 0);
        at += value.len();
    }
    for (_, value) in others {
        out.extend(value);
    }
    out.extend(resources);
    out
}

/// `None` if it is something else or damaged.
pub(crate) fn from_apple_double(data: &[u8]) -> Option<Attributes> {
    let number = |at: usize| -> Option<usize> {
        let bytes = data.get(at..at.checked_add(4)?)?;
        usize::try_from(u32::from_be_bytes(bytes.try_into().ok()?)).ok()
    };
    let part = |start: usize, length: usize| data.get(start..start.checked_add(length)?);
    if !data.starts_with(&APPLE_DOUBLE) {
        return None;
    }
    let mut all = Attributes::new();
    let count = u16::from_be_bytes(part(24, 2)?.try_into().ok()?);
    for index in 0..usize::from(count).min(16) {
        let at = 26 + index * 12;
        let (kind, start, length) = (number(at)?, number(at + 4)?, number(at + 8)?);
        let value = part(start, length)?;
        if kind == RESOURCE_PART as usize && !value.is_empty() {
            all.push((RESOURCES.to_owned(), value.to_vec()));
        }
        if kind != FINDER_PART as usize {
            continue;
        }
        if let Some(finder) = value.get(..FINDER_SIZE) {
            all.push((FINDER_INFO.to_owned(), finder.to_vec()));
        }
        if start != START || part(LIST, 4) != Some(b"ATTR") {
            continue;
        }
        let count = u16::from_be_bytes(part(ITEMS - 2, 2)?.try_into().ok()?);
        let mut at = ITEMS;
        let mut total = 0;
        for _ in 0..count {
            let value = part(number(at)?, number(at + 4)?)?;
            let name = part(at + 11, usize::from(*data.get(at + 10)?))?;
            at += (11 + name.len()).next_multiple_of(4);
            // Values may overlap, so that a small file could turn into a lot of data.
            total += value.len();
            if total > data.len() {
                return None;
            }
            let name = std::str::from_utf8(name.strip_suffix(b"\0")?).ok()?;
            all.push((name.to_owned(), value.to_vec()));
        }
    }
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Attributes {
        let mut finder = vec![0; 32];
        finder[9] = 4;
        [
            (FINDER_INFO, finder),
            ("com.apple.metadata:_kMDItemUserTags", b"bplist00".to_vec()),
            ("empty", vec![]),
            ("note", b"line\n12 path=x\n\0".to_vec()),
            (RESOURCES, vec![7; 300]),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .to_vec()
    }

    #[test]
    fn apple_double_goes_both_ways() {
        let mut all = some();
        let mut read = from_apple_double(&to_apple_double(&all)).unwrap();
        all.sort();
        read.sort();
        assert_eq!(all, read);
    }

    #[test]
    fn damaged_apple_double_is_harmless() {
        let good = to_apple_double(&some());
        for length in 0..good.len() {
            let _ = from_apple_double(&good[..length]);
        }
        for at in 0..good.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = value;
                if let Some(all) = from_apple_double(&bad) {
                    assert!(size(&all) < 4 * good.len());
                }
            }
        }
    }

    #[test]
    fn hidden_files_know_what_they_belong_to() {
        for (name, hidden) in [
            ("a", "__MACOSX/._a"),
            ("a/b/", "__MACOSX/a/._b"),
            ("a/b.txt", "__MACOSX/a/._b.txt"),
        ] {
            assert_eq!(companion(name.as_bytes()), hidden.as_bytes());
            assert_eq!(owner(hidden).unwrap(), name.trim_end_matches('/'));
        }
        assert_eq!(owner("a/._b").unwrap(), "a/b");
        assert_eq!(owner("a/b"), None);
        assert_eq!(owner("__MACOSX/a/._"), None);
    }
}
