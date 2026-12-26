//! Names inside archives: decoding them, making them safe, showing them.

use std::path::Path;

use crate::{Error, MakeFormat, Result};

/// The upper half of code page 437, which old ZIP tools use for names.
const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// Most tools write UTF-8, many without saying so. Anything else is treated as code page 437.
pub(crate) fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(name) => name.to_owned(),
        Err(_) => bytes
            .iter()
            .map(|&b| match b {
                0..=127 => b as char,
                _ => CP437[usize::from(b) - 128],
            })
            .collect(),
    }
}

/// Turns a name from an archive into a relative path like `a/b/c`.
///
/// Leading slashes and `.` parts are dropped, as `tar` and `unzip` do. A `..` part is an error:
/// no honest tool writes one. The result is empty for the archive's own root (`./`).
///
/// On Windows, names it can't store are changed.
pub(crate) fn clean(raw: &str) -> Result<String> {
    clean_for(raw, cfg!(windows))
}

fn clean_for(raw: &str, windows: bool) -> Result<String> {
    if raw.contains('\0') {
        return Err(Error::UnsafePath(raw.to_owned()));
    }
    let mut path = String::with_capacity(raw.len());
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(Error::UnsafePath(raw.to_owned())),
            _ => {
                if !path.is_empty() {
                    path.push('/');
                }
                if windows {
                    path.push_str(&windows_name(part));
                } else {
                    path.push_str(part);
                }
            }
        }
    }
    Ok(path)
}

/// Windows gives some characters and names a meaning. `a:b` is a hidden stream of the file `a`,
/// `nul` is a device, and a dot or space at the end is dropped.
fn windows_name(part: &str) -> String {
    let mut name: String = part
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '\0'..='\x1f' => '_',
            c => c,
        })
        .collect();
    let kept = name.trim_end_matches(['.', ' ']).len();
    let dropped = name.len() - kept;
    name.truncate(kept);
    name.extend(std::iter::repeat_n('_', dropped));

    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_uppercase();
    let numbered = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let port = numbered.is_some_and(|n| {
        let mut n = n.chars();
        matches!(n.next(), Some('0'..='9' | '¹' | '²' | '³')) && n.next().is_none()
    });
    if port || matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        name.insert(0, '_');
    }
    name
}

/// How Finder's hidden `._name` files start. They hold attributes that only macOS uses.
pub(crate) const APPLE_DOUBLE: [u8; 4] = [0, 5, 0x16, 7];

/// Whether this could be such a file. Its contents decide.
pub(crate) fn may_be_apple_double(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.starts_with("._"))
}

/// Whether a link at `link` pointing to `target` stays inside the root, judging by names alone.
pub(crate) fn link_stays_inside(link: &str, target: &str) -> bool {
    link_stays_inside_for(link, target, cfg!(windows))
}

fn link_stays_inside_for(link: &str, target: &str, windows: bool) -> bool {
    // `C:\x`, `C:x` and `\\server` all lead somewhere else.
    if windows && (target.contains(':') || target.starts_with('\\')) {
        return false;
    }
    if target.is_empty() || target.starts_with('/') || target.contains('\0') {
        return false;
    }
    let mut depth = link.matches('/').count();
    for part in target.split(|c| c == '/' || windows && c == '\\') {
        match part {
            "" | "." => {}
            ".." if depth == 0 => return false,
            ".." => depth -= 1,
            _ => depth += 1,
        }
    }
    true
}

/// Archives can hold names with control characters, which could rewrite a terminal, and with
/// characters that reverse the text, which could disguise `exe.txt`. This makes both visible.
pub fn printable(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            c if c.is_control() => '\u{fffd}',
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                '\u{fffd}'
            }
            c => c,
        })
        .collect()
}

/// 1000-based, like Finder.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    // 999.95 would be shown as 1000.0.
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `photos.tar.gz` → `photos`
pub(crate) fn without_extension(name: &str) -> &str {
    fn strip(name: &str) -> &str {
        match name.rfind('.') {
            Some(dot) if dot > 0 => &name[..dot],
            _ => name,
        }
    }
    let stem = strip(name);
    match stem.len().checked_sub(4) {
        Some(at)
            if at > 0 && stem.is_char_boundary(at) && stem[at..].eq_ignore_ascii_case(".tar") =>
        {
            &stem[..at]
        }
        _ => stem,
    }
}

/// `report.pdf`, 2 → `report 2.pdf`, the way Finder does it.
pub(crate) fn numbered(name: &str, number: u32) -> String {
    let is_ending = |ending: &str| {
        ending.bytes().all(|b| b.is_ascii_alphanumeric())
            && ending.bytes().any(|b| b.is_ascii_alphabetic())
    };
    match name.rfind('.') {
        Some(dot) if dot > 0 && is_ending(&name[dot + 1..]) => {
            // `.tar.gz` stays together.
            let is_tar = name[..dot].to_ascii_lowercase().ends_with(".tar");
            let dot = if is_tar && dot > 4 { dot - 4 } else { dot };
            format!("{} {number}{}", &name[..dot], &name[dot..])
        }
        _ => format!("{name} {number}"),
    }
}

/// The name to offer for a new archive made from these files.
pub fn suggested_name(inputs: &[impl AsRef<Path>], format: MakeFormat) -> String {
    let name = match inputs {
        [one] => one.as_ref().file_name().map(|name| name.to_string_lossy()),
        _ => None,
    };
    let name = name.unwrap_or("Archive".into());
    format!("{name}{}", format.ending())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_keeps_ordinary_paths_and_drops_noise() {
        for (raw, expected) in [
            ("a/b.txt", "a/b.txt"),
            ("./a//b/", "a/b"),
            ("/etc/passwd", "etc/passwd"),
            ("./", ""),
            ("", ""),
            ("...", "..."),
            ("a/..b/c..", "a/..b/c.."),
            ("naïve/日本語", "naïve/日本語"),
        ] {
            assert_eq!(clean_for(raw, false).unwrap(), expected, "{raw:?}");
        }
    }

    #[test]
    fn clean_refuses_to_leave_the_root() {
        for raw in ["..", "../a", "a/../../b", "a/..", "/../a", "a\0b"] {
            assert!(matches!(clean(raw), Err(Error::UnsafePath(_))), "{raw:?}");
        }
    }

    #[test]
    fn links_are_judged_from_their_own_folder() {
        for (link, target) in [
            ("a", "b"),
            ("d/a", "../b"),
            ("d/e/a", "../../x/../y"),
            ("a", "."),
        ] {
            assert!(link_stays_inside(link, target), "{link} -> {target}");
        }
        for (link, target) in [
            ("a", ".."),
            ("d/a", "../../b"),
            ("a", "/etc"),
            ("a", ""),
            ("d/a", "x/../../../b"),
        ] {
            assert!(!link_stays_inside(link, target), "{link} -> {target}");
        }
    }

    #[test]
    fn windows_links_can_use_either_slash() {
        for target in [
            "..",
            r"..\..\b",
            r"C:\b",
            "C:b",
            r"\\server\b",
            r"\b",
            r"x\..\../..",
        ] {
            assert!(
                !link_stays_inside_for("d/a", target, true) || target == "..",
                "{target}"
            );
        }
        assert!(link_stays_inside_for("d/a", r"..\b", true));
    }

    #[test]
    fn windows_names_lose_their_special_meaning() {
        for (raw, expected) in [
            ("a:b", "a_b"),
            ("nul", "_nul"),
            ("NUL.tar.gz", "_NUL.tar.gz"),
            ("con .txt", "_con .txt"),
            ("com1", "_com1"),
            ("com¹.x", "_com¹.x"),
            ("com10", "com10"),
            ("console", "console"),
            ("end. .", "end___"),
            (".. ", "___"),
            ("...", "___"),
            (r"back\slash", "back_slash"),
            (r"..\..\up", ".._.._up"),
            ("what?/a*\u{1}", "what_/a__"),
            ("日本語.txt", "日本語.txt"),
        ] {
            assert_eq!(clean_for(raw, true).unwrap(), expected, "{raw:?}");
        }
        assert!(clean_for("a/../b", true).is_err());
    }

    #[test]
    fn decode_falls_back_to_cp437() {
        assert_eq!(decode("é".as_bytes()), "é");
        assert_eq!(decode(b"caf\x82"), "café");
        assert_eq!(decode(&[0xff]), "\u{a0}");
        assert_eq!(decode(&[0x80]), "Ç");
        assert_eq!(decode(&[0xe1]), "ß");
    }

    #[test]
    fn printable_defuses_escapes_and_reversed_text() {
        assert_eq!(printable("a\x1b[2Jb\n"), "a\u{fffd}[2Jb\u{fffd}");
        assert_eq!(printable("a\u{202e}txt.exe"), "a\u{fffd}txt.exe");
        assert_eq!(printable("日本 é"), "日本 é");
    }

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 bytes");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1000), "1.0 KB");
        assert_eq!(size(999_960), "1.0 MB");
        assert_eq!(size(u64::MAX), "18.4 EB");
    }

    #[test]
    fn extensions() {
        for (name, stem) in [
            ("photos.zip", "photos"),
            ("photos.tar.gz", "photos"),
            ("photos.TAR.GZ", "photos"),
            ("photos.tgz", "photos"),
            ("v1.2.zip", "v1.2"),
            (".zip", ".zip"),
            (".tar.gz", ".tar"),
            ("none", "none"),
            ("日本.gz", "日本"),
        ] {
            assert_eq!(without_extension(name), stem, "{name}");
        }
    }

    #[test]
    fn numbering_keeps_the_extension() {
        assert_eq!(numbered("report.pdf", 2), "report 2.pdf");
        assert_eq!(numbered("folder", 3), "folder 3");
        assert_eq!(numbered("a.tar.gz", 2), "a 2.tar.gz");
        assert_eq!(numbered(".tar.gz", 2), ".tar 2.gz");
        assert_eq!(numbered("v1.2", 2), "v1.2 2");
        assert_eq!(numbered(".profile", 2), ".profile 2");
        assert_eq!(numbered("end.", 2), "end. 2");
    }
}
