//! A look at a file without extracting it: text, and pictures where the system can't show them.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use boomzip::{printable, printable_size};
use gpui::{
    AnyElement, Context, FontFallbacks, Role, SharedString, UniformListScrollHandle, Window, div,
    font, prelude::*, px, uniform_list,
};

use super::look::{Colors, SMALL, button, empty, icon_button};
use super::spoken::{Spoken, words};
use super::view::Shell;
use super::{frame, text};

/// How much of a long text is shown.
const MOST_TEXT: u64 = 1 << 20;
const MOST_LINE: usize = 1000;
const NO_PREVIEW: &str = "There is no preview for this kind of file.";
/// Pictures are decoded in memory, so huge ones are not.
const MOST_PICTURE: u64 = 64 << 20;

pub struct Preview {
    /// The wanted file, by its path in the archive.
    pub path: String,
    /// What is shown until that file has been read. Nothing at first.
    pub shown: Option<Shown>,
}

pub struct Shown {
    pub name: String,
    pub size: u64,
    pub content: Content,
    /// The line that decides how far the text scrolls sideways.
    longest: Option<usize>,
    scroll: UniformListScrollHandle,
}

impl Shown {
    pub fn new(path: &str, size: u64, content: Content) -> Self {
        let longest = match &content {
            Content::Text { lines, .. } => (0..lines.len()).max_by_key(|i| lines[*i].len()),
            _ => None,
        };
        Self {
            longest,
            name: printable(path.rsplit('/').next().unwrap_or_default()),
            size,
            content,
            scroll: UniformListScrollHandle::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Content {
    Text {
        lines: Vec<SharedString>,
        is_complete: bool,
    },
    Picture(PathBuf),
    /// Nothing that can be shown here.
    Other,
}

/// Decides by what is in the file, not by its name.
pub fn look_at(path: &Path) -> io::Result<Content> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut start = Vec::new();
    file.take(MOST_TEXT).read_to_end(&mut start)?;
    if is_picture(&start) {
        return Ok(if size <= MOST_PICTURE {
            Content::Picture(path.to_path_buf())
        } else {
            Content::Other
        });
    }
    let is_complete = size <= MOST_TEXT;
    let Some(text) = as_text(&start, is_complete) else {
        return Ok(Content::Other);
    };
    let lines = text.lines().map(|line| {
        let line = line.replace('\t', "    ");
        let mut line = printable(&line);
        if let Some((end, _)) = line.char_indices().nth(MOST_LINE) {
            line.truncate(end);
            line.push('…');
        }
        line.into()
    });
    Ok(Content::Text {
        lines: lines.collect(),
        is_complete,
    })
}

/// Text that Quick Look shows the way it's meant to look.
pub fn is_formatted(name: &str) -> bool {
    const ENDINGS: [&str; 6] = ["csv", "htm", "html", "rtf", "svg", "tsv"];
    let ending = Path::new(name).extension().and_then(|e| e.to_str());
    ending.is_some_and(|e| ENDINGS.iter().any(|known| e.eq_ignore_ascii_case(known)))
}

fn is_picture(start: &[u8]) -> bool {
    start.starts_with(b"\x89PNG\r\n\x1a\n")
        || start.starts_with(b"\xff\xd8\xff")
        || start.starts_with(b"GIF8")
        || (start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP"))
}

fn as_text(bytes: &[u8], is_complete: bool) -> Option<String> {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = rest.as_chunks::<2>().0.iter().map(|two| unit(*two));
        String::from_utf16_lossy(&units.collect::<Vec<_>>())
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => return Some(wide(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => return Some(wide(rest, u16::from_be_bytes)),
        _ => {}
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_owned()),
        // The end may cut a character in two.
        Err(error) if !is_complete && bytes.len() - error.valid_up_to() < 4 => {
            Some(String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned())
        }
        // Old Western text, one byte for each character. Anything with control codes is not text.
        Err(_) => {
            let is_strange = |&&b: &&u8| b < 32 && !matches!(b, b'\t' | b'\n' | b'\r' | 12);
            let strange = bytes.iter().filter(is_strange).count();
            (strange == 0).then(|| bytes.iter().map(|&b| char::from(b)).collect())
        }
    }
}

impl Shell {
    pub fn preview_is_shown(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.shown.is_some())
    }

    /// With a width, it takes its place next to the list. Otherwise it covers the list.
    pub fn preview_pane(
        &self,
        width: Option<f32>,
        colors: Colors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = self.preview.as_ref()?.shown.as_ref()?;
        let message = |text: &'static str| {
            empty("file", words("preview-message", text).announced(), colors).into_any_element()
        };
        let mut mono = font(if cfg!(target_os = "macos") {
            "Menlo"
        } else if cfg!(windows) {
            "Consolas"
        } else {
            "DejaVu Sans Mono"
        });
        mono.fallbacks = Some(FontFallbacks::from_fonts(vec!["monospace".into()]));
        let content = match &shown.content {
            Content::Other => message(NO_PREVIEW),
            Content::Text { lines, .. } if lines.is_empty() => message("This file is empty."),
            Content::Text { lines, .. } => uniform_list(
                "preview-text",
                lines.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                    let shown = this.preview.as_ref().and_then(|p| p.shown.as_ref());
                    let Some(Content::Text { lines, .. }) = shown.map(|s| &s.content) else {
                        return Vec::new();
                    };
                    let shown = range.filter_map(|i| Some((i, lines.get(i)?.clone())));
                    shown
                        .map(|(i, line)| {
                            words(("line", i), line)
                                .h(px(text::fit(18.0, 18.0)))
                                .px(px(16.0))
                                .whitespace_nowrap()
                        })
                        .collect()
                }),
            )
            .track_scroll(&shown.scroll)
            .with_width_from_item(shown.longest)
            .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
            .size_full()
            .font(mono)
            .text_size(text::sized(SMALL))
            .into_any_element(),
            // Quick Look shows these. Leaving out GPUI's decoders saves almost 1 MB.
            #[cfg(target_os = "macos")]
            Content::Picture(_) => message(NO_PREVIEW),
            #[cfg(not(target_os = "macos"))]
            Content::Picture(path) => div()
                .id("preview-picture")
                .role(Role::Image)
                .aria_label(format!("Picture {}", shown.name))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .child(
                    gpui::img(path.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(gpui::ObjectFit::ScaleDown),
                )
                .into_any_element(),
        };
        let name = shown.name.clone();
        let mut about = printable_size(shown.size);
        if let Content::Text {
            is_complete: false, ..
        } = shown.content
        {
            about.push_str(", showing the first 1 MB");
        }
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(text::bar()));
        let is_whole = width.is_none();
        let bar = frame::bar(bar, [is_whole, true], window, cx);
        let bar = frame::round_top(bar, is_whole, window)
            .bg(colors.window)
            .child(
                words("preview-name", name.clone())
                    .aria_value(format!("Preview of {name}"))
                    .announced()
                    // The round buttons of macOS come before it.
                    .when(!(is_whole && cfg!(target_os = "macos")), |name| {
                        name.ml(px(8.0))
                    })
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD),
            )
            .child(
                words("preview-about", about)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(text::sized(SMALL))
                    .text_color(colors.quiet),
            )
            .child(
                frame::on_bar(button("preview-open", "Open", false, colors))
                    .on_click(cx.listener(|this, _, window, cx| this.open_selected(window, cx))),
            )
            .child(
                frame::on_bar(icon_button(
                    "preview-close",
                    "close",
                    "Close",
                    Some("Space"),
                    colors,
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_preview(cx);
                })),
            );
        Some(
            super::motion::fade(
                frame::round_top(div(), is_whole, window)
                    .id("preview")
                    .role(Role::Group)
                    .aria_label(format!("Preview of {name}"))
                    .occlude()
                    .map(|pane| match width {
                        Some(width) => pane
                            .flex_none()
                            .w(px(width))
                            .h_full()
                            .border_l_1()
                            .border_color(colors.line),
                        None => pane.absolute().size_full().top_0().left_0(),
                    })
                    .flex()
                    .flex_col()
                    .bg(colors.list)
                    .child(bar)
                    .child(div().flex_1().min_h_0().child(content)),
                "preview-in",
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(bytes: &[u8]) -> Content {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x");
        std::fs::write(&path, bytes).unwrap();
        look_at(&path).unwrap()
    }

    fn text(bytes: &[u8]) -> Vec<String> {
        match seen(bytes) {
            Content::Text { lines, .. } => lines.iter().map(|l| l.to_string()).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn text_is_recognised_by_its_contents() {
        assert_eq!(text(b"a\r\n\tb\n"), ["a", "    b"]);
        assert_eq!(text("\u{feff}é".as_bytes()), ["é"]);
        assert_eq!(text(b"\xff\xfea\0\xe9\0"), ["aé"]);
        assert_eq!(text(b"\xfe\xff\0a"), ["a"]);
        assert_eq!(text(b"caf\xe9"), ["café"]);
        assert_eq!(text(b""), [""; 0]);
        assert_eq!(text("a\u{202e}b\x1b".as_bytes()), ["a\u{fffd}b\u{fffd}"]);
        for other in [
            &b"\0\x01\x02"[..],
            b"\x7fELF\x02\x01\0",
            b"\xcf\xfa\xed\xfe\x07",
        ] {
            assert_eq!(seen(other), Content::Other);
        }
        assert!(matches!(seen(b"\x89PNG\r\n\x1a\nxyz"), Content::Picture(_)));
    }

    #[test]
    fn long_text_is_cut() {
        assert_eq!(text("é".repeat(5000).as_bytes())[0].chars().count(), 1001);
        // The cut goes through the middle of a character.
        let long = "é\n".repeat(700_000);
        let Content::Text { lines, is_complete } = seen(long.as_bytes()) else {
            panic!("not text");
        };
        assert!(!is_complete && lines.len() > 300_000);
        assert!(lines.iter().all(|line| line == "é"));
    }
}
