//! Names inside archives: decoding them, making them safe, showing them.

use std::collections::HashSet;
use std::path::Path;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;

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

/// The upper half of code page 850, which Windows uses in ZIP files in most of Western Europe.
const CP850: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";
/// And of 852, for Central Europe.
const CP852: &str = "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×čáíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐└┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}";

/// How a ZIP file writes names that aren't UTF-8. Old ones don't say, so it has to be guessed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Names {
    Dos,
    WesternDos,
    Western,
    CentralDos,
    Central,
    CyrillicDos,
    Cyrillic,
    Japanese,
    Chinese,
    TraditionalChinese,
    Korean,
}

impl Names {
    pub const ALL: [Self; 11] = [
        Self::Dos,
        Self::WesternDos,
        Self::Western,
        Self::CentralDos,
        Self::Central,
        Self::CyrillicDos,
        Self::Cyrillic,
        Self::Japanese,
        Self::Chinese,
        Self::TraditionalChinese,
        Self::Korean,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dos => "American (DOS)",
            Self::WesternDos => "Western European (DOS)",
            Self::Western => "Western European (Windows)",
            Self::CentralDos => "Central European (DOS)",
            Self::Central => "Central European (Windows)",
            Self::CyrillicDos => "Cyrillic (DOS)",
            Self::Cyrillic => "Cyrillic (Windows)",
            Self::Japanese => "Japanese",
            Self::Chinese => "Chinese, simplified",
            Self::TraditionalChinese => "Chinese, traditional",
            Self::Korean => "Korean",
        }
    }

    /// Its usual name, for the command line.
    pub fn code(self) -> &'static str {
        match self {
            Self::Dos => "cp437",
            Self::WesternDos => "cp850",
            Self::Western => "cp1252",
            Self::CentralDos => "cp852",
            Self::Central => "cp1250",
            Self::CyrillicDos => "cp866",
            Self::Cyrillic => "cp1251",
            Self::Japanese => "shift-jis",
            Self::Chinese => "gbk",
            Self::TraditionalChinese => "big5",
            Self::Korean => "euc-kr",
        }
    }

    fn encoding(self) -> Option<&'static Encoding> {
        Some(match self {
            Self::Dos | Self::WesternDos | Self::CentralDos => return None,
            Self::Western => encoding_rs::WINDOWS_1252,
            Self::Central => encoding_rs::WINDOWS_1250,
            Self::CyrillicDos => encoding_rs::IBM866,
            Self::Cyrillic => encoding_rs::WINDOWS_1251,
            Self::Japanese => encoding_rs::SHIFT_JIS,
            Self::Chinese => encoding_rs::GBK,
            Self::TraditionalChinese => encoding_rs::BIG5,
            Self::Korean => encoding_rs::EUC_KR,
        })
    }

    pub(crate) fn decode(self, bytes: &[u8]) -> String {
        if let Some(encoding) = self.encoding() {
            return encoding.decode_without_bom_handling(bytes).0.into_owned();
        }
        let table: Vec<char> = match self {
            Self::WesternDos => CP850.chars().collect(),
            Self::CentralDos => CP852.chars().collect(),
            _ => CP437.to_vec(),
        };
        let one = |&b: &u8| match b {
            0..=127 => b as char,
            _ => table[usize::from(b) - 128],
        };
        bytes.iter().map(one).collect()
    }

    /// The likeliest one for these names, which come from one archive. More of them make it surer.
    pub(crate) fn guess<'a>(names: impl Iterator<Item = &'a [u8]>) -> Self {
        // A folder is in the name of everything inside it, but should count once.
        let parts = names.flat_map(|name| name.split(|b| *b == b'/'));
        let parts: HashSet<&[u8]> = parts.filter(|part| !part.is_ascii()).collect();
        // The order must not matter, and a huge archive doesn't need all of them.
        let mut parts: Vec<_> = parts.into_iter().collect();
        parts.sort_unstable();
        parts.truncate(5000);
        let text = parts.join(&b'\n');
        if has_accents_only(&text) {
            return Self::Dos;
        }
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
        detector.feed(&text, true);
        let found = detector.guess(None, Utf8Detection::Deny);
        let known = Self::ALL.into_iter().find(|n| n.encoding() == Some(found));
        match known {
            // Windows writes the older DOS letters here, which the detector doesn't know.
            None | Some(Self::Western | Self::Central) => Self::Dos,
            Some(_) if found.decode_without_bom_handling(&text).1 => Self::Dos,
            Some(names) => names,
        }
    }
}

/// Whether this looks like words with a few accents. The detector is made for whole pages, and takes
/// the “ül” in a lonely “Müller” for a Japanese character.
fn has_accents_only(text: &[u8]) -> bool {
    let is_high = |b: &u8| *b >= 128;
    let words = text.split(|b| !is_high(b) && !b.is_ascii_alphabetic());
    let (mut high, mut all, mut pairs) = (0, 0, 0);
    for word in words.filter(|word| word.iter().any(is_high)) {
        high += word.iter().filter(|b| is_high(b)).count();
        all += word.len();
        pairs += word.windows(2).filter(|w| w.iter().all(is_high)).count();
    }
    // Other scripts have an accent, so to speak, in at least every second place.
    high == 1 || (high * 100 < all * 45 && pairs * 10 < high * 3)
}

/// Most tools write UTF-8, many without saying so. Anything else is treated as code page 437.
pub(crate) fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(name) => name.to_owned(),
        Err(_) => Names::Dos.decode(bytes),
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

    /// Names as Windows and old tools really write them.
    #[test]
    fn old_names_are_guessed() {
        for table in [CP850, CP852] {
            assert_eq!(table.chars().count(), 128);
        }
        let encode = |names: Names, text: &str| -> Vec<u8> {
            if let Some(encoding) = names.encoding() {
                let (bytes, _, is_wrong) = encoding.encode(text);
                assert!(!is_wrong, "{text}");
                return bytes.into_owned();
            }
            let all: Vec<u8> = (0..=255).collect();
            let letters: Vec<char> = all
                .iter()
                .flat_map(|b| names.decode(&[*b]).chars().collect::<Vec<_>>())
                .collect();
            let one = |c| {
                letters
                    .iter()
                    .position(|l| *l == c)
                    .unwrap_or_else(|| panic!("{c}")) as u8
            };
            text.chars().map(one).collect()
        };
        let mut wrong = Vec::new();
        for (names, texts) in [
            (
                Names::Japanese,
                &[
                    "新しいフォルダー",
                    "テスト.txt",
                    "写真/桜.jpg",
                    "見積書_2019年4月.xlsx",
                    "ソース表示.txt",
                    "報告書.docx",
                    "はじめにお読みください.txt",
                    "請求書",
                ][..],
            ),
            (
                Names::Chinese,
                &[
                    "新建文件夹",
                    "新建文本文档.txt",
                    "使用说明.txt",
                    "合同.docx",
                    "照片/我的照片.jpg",
                    "说明书.pdf",
                    "下载必看.url",
                    "第一章",
                ],
            ),
            (
                Names::TraditionalChinese,
                &[
                    "新增資料夾",
                    "使用說明.txt",
                    "報價單.xls",
                    "照片/我的照片.jpg",
                    "會議記錄.doc",
                    "圖片",
                    "說明書.pdf",
                ],
            ),
            (
                Names::Korean,
                &[
                    "새 폴더",
                    "새 텍스트 문서.txt",
                    "사진/바다.jpg",
                    "견적서.xlsx",
                    "사용설명서.pdf",
                    "이력서.doc",
                    "한글",
                ],
            ),
            (
                Names::CyrillicDos,
                &[
                    "Новая папка",
                    "Документ.docx",
                    "Отчёт за март.xls",
                    "фото/Море.jpg",
                    "Договор.pdf",
                    "Прочти меня.txt",
                    "Счет",
                ],
            ),
            (
                Names::Cyrillic,
                &[
                    "Новая папка",
                    "Документ.docx",
                    "Отчет за март.xls",
                    "фото/Море.jpg",
                    "Договор.pdf",
                ],
            ),
            (
                Names::Dos,
                &[
                    "Müller.txt",
                    "café.txt",
                    "Übersicht.pdf",
                    "Straße.doc",
                    "Größe.xls",
                    "Año nuevo.jpg",
                    "Élève.doc",
                    "Grüße aus Köln.txt",
                    "smörgåsbord.txt",
                    "naïve.txt",
                    "Änderungen/Prüfung.pdf",
                    "Mönchengladbach.jpg",
                    "España.txt",
                    "garçon.txt",
                    "Ångström.txt",
                    "ä.txt",
                    "Ä",
                    "Öl.txt",
                    "½ Preis.txt",
                    "20° C.txt",
                    "für dich.txt",
                    "tyvärr.txt",
                    "à la carte.doc",
                    "über.txt",
                    "Rechnung März.pdf",
                    "été.jpg",
                    "Résumé.doc",
                    "déjà vu.txt",
                ],
            ),
        ] {
            let raw: Vec<_> = texts.iter().map(|t| encode(names, t)).collect();
            for (text, raw) in texts.iter().zip(&raw) {
                assert_eq!(names.decode(raw), *text);
                let one = Names::guess([&raw[..]].into_iter());
                if one != names {
                    wrong.push(format!("{names:?} {text} -> {one:?} {}", one.decode(raw)));
                }
            }
            assert_eq!(Names::guess(raw.iter().map(|r| &r[..])), names);
        }
        // One short name alone can be too little to go by, and then it stays as it was before.
        assert!(wrong.len() <= 3, "{}", wrong.join("\n"));
        assert!(
            !wrong.iter().any(|w| w.starts_with("Dos")),
            "{}",
            wrong.join("\n")
        );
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
