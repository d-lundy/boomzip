//! Copying files out of an archive and pasting files into it. GPUI only copies text, so this talks
//! to the system itself.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use boomzip::{Archive, Selection, printable};
use gpui::{App, ClipboardEntry, ClipboardItem, Context, Window};

use super::files::{copies, copy_out, path_of};
use super::jobs::{Finished, Locked, Turn};
use super::sheet::Retry;
use super::view::Shell;

/// After this long, say that the files are ready.
const LONG: Duration = Duration::from_secs(2);

/// Items of an archive that will move when they are pasted.
pub struct CutItems {
    archive: Arc<Archive>,
    paths: BTreeSet<String>,
    /// What the clipboard has for as long as they are meant.
    marker: String,
}

impl Shell {
    /// Puts the selected items on the clipboard, for other programs and other archives.
    pub fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let Some(selection) = browser.selection() else {
            return;
        };
        let label = match browser.only() {
            Some(row) => format!("“{}”", printable(row.name())),
            None => format!("{} items", browser.selected()),
        };
        self.cut = None;
        // They may have been dragged out just before.
        if let Some(ready) = self.files.ready(&selection) {
            return self.offer_files(&ready, window, cx);
        }
        self.copy_these(browser.archive.clone(), selection, label, window, cx);
    }

    /// Marks the selected items. Pasting moves them, in this archive only.
    pub fn cut(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let paths = browser.selected_paths();
        let names = paths.iter().map(|path| printable(path)).collect::<Vec<_>>();
        let marker = names.join("\n");
        // As soon as anything else is copied anywhere, these are no longer meant.
        cx.write_to_clipboard(ClipboardItem::new_string(marker.clone()));
        self.cut = Some(CutItems {
            archive: browser.archive.clone(),
            paths: paths.into_iter().collect(),
            marker,
        });
        cx.notify();
    }

    pub fn is_cut(&self, path: &str) -> bool {
        self.cut
            .as_ref()
            .is_some_and(|cut| cut.paths.contains(path))
    }

    /// Moves what was cut to the shown folder. Returns whether there was something.
    fn paste_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (Some(cut), Some(browser)) = (self.cut.take(), &self.browser) else {
            return false;
        };
        cx.notify();
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if !Arc::ptr_eq(&cut.archive, &browser.archive) || text.as_ref() != Some(&cut.marker) {
            return false;
        }
        let folder = browser.folder.clone();
        self.move_to(cut.paths.into_iter().collect(), &folder, window, cx);
        true
    }

    fn copy_these(
        &mut self,
        archive: Arc<Archive>,
        selection: Selection,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let again = (archive.clone(), selection.clone(), label.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            let (archive, selection, label) = again;
            answer.tell(&archive);
            this.copy_these(archive, selection, label, window, cx);
        });
        let start = Instant::now();
        self.start(
            format!("Copying {label}"),
            Turn::Now,
            move |progress| copy_out(&archive, &selection, progress),
            move |this, paths, window, cx| {
                this.offer_files(&paths, window, cx);
                (start.elapsed() > LONG).then(|| Finished {
                    what: format!("Copied {label}. Now you can paste."),
                    path: paths.into_iter().next().unwrap_or_default(),
                    notes: Vec::new(),
                    is_problem: false,
                })
            },
            Some(Locked {
                path: path_of(self),
                retry,
            }),
            window,
            cx,
        );
    }

    fn offer_files(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        for path in paths {
            copies().dragged(path);
        }
        if let Err(reason) = system::write(paths, window, cx) {
            self.fail(format!("The files couldn’t be copied: {reason}"), cx);
        }
    }

    /// Adds copied files to the shown folder. Without an archive that can be changed, it is the
    /// same as dropping them.
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.paste_cut(window, cx) {
            return;
        }
        let paths = read(cx);
        if paths.is_empty() {
            return;
        }
        match self.can_change() {
            true => self.add(paths, window, cx),
            false => self.dropped(paths, window, cx),
        }
    }
}

/// The files on the clipboard.
fn read(cx: &App) -> Vec<PathBuf> {
    if let Some(own) = system::own() {
        return own;
    }
    let item = cx.read_from_clipboard();
    item.map_or_else(Vec::new, |item| files_in(&item))
}

fn files_in(item: &ClipboardItem) -> Vec<PathBuf> {
    for entry in &item.entries {
        if let ClipboardEntry::ExternalPaths(paths) = entry {
            return paths.paths().to_vec();
        }
    }
    // On Linux, GPUI only reads text. File managers offer the paths as text too.
    match item.text() {
        Some(text) if cfg!(any(target_os = "linux", test)) => paths_in(&text),
        _ => Vec::new(),
    }
}

/// Something is only a list of files if every line is one.
fn paths_in(text: &str) -> Vec<PathBuf> {
    let lines = text.lines().map(|line| line.trim_end_matches('\r'));
    let lines = lines.filter(|line| !line.is_empty());
    let path = |line: &str| {
        let path = super::file_path(line).unwrap_or_else(|| Path::new(line).to_owned());
        (path.is_absolute() && path.exists()).then_some(path)
    };
    lines.map(path).collect::<Option<_>>().unwrap_or_default()
}

/// What a text field pastes.
pub fn text(cx: &App) -> Option<String> {
    if let Some(own) = system::own() {
        return Some(in_lines(&own));
    }
    cx.read_from_clipboard()?.text()
}

fn in_lines(paths: &[PathBuf]) -> String {
    let lines: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
    lines.join("\n")
}

/// Tests must not touch the real clipboard.
#[cfg(test)]
mod system {
    use super::*;

    pub fn write(paths: &[PathBuf], _: &Window, cx: &App) -> Result<(), String> {
        let paths = gpui::ExternalPaths(paths.iter().cloned().collect());
        let entries = vec![ClipboardEntry::ExternalPaths(paths)];
        cx.write_to_clipboard(ClipboardItem { entries });
        Ok(())
    }

    pub fn own() -> Option<Vec<PathBuf>> {
        None
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
#[allow(unsafe_code)]
mod mac {
    use objc2::msg_send;
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSArray, NSURL};

    use super::*;

    pub fn write(paths: &[PathBuf], _: &Window, _: &App) -> Result<(), String> {
        write_to(&NSPasteboard::generalPasteboard(), paths)
    }

    fn write_to(board: &NSPasteboard, paths: &[PathBuf]) -> Result<(), String> {
        let urls = paths.iter().filter_map(NSURL::from_file_path);
        let urls = NSArray::from_retained_slice(&urls.collect::<Vec<_>>());
        board.clearContents();
        // SAFETY: takes a list of objects that can be written, which `NSURL` is.
        let is_written: bool = unsafe { msg_send![board, writeObjects: &*urls] };
        match is_written {
            true => Ok(()),
            false => Err("macOS didn’t take them.".into()),
        }
    }

    pub fn own() -> Option<Vec<PathBuf>> {
        None
    }

    /// On a clipboard that only this test knows.
    #[cfg(test)]
    #[test]
    fn copied_files_can_be_pasted() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a b.txt", "ß%.zip"].map(|name| dir.path().join(name));
        for path in &paths {
            std::fs::write(path, "").unwrap();
        }
        write_to(&board, &paths).unwrap();
        assert_eq!(super::super::services::files_on(&board), paths);
        // SAFETY: takes nothing, and the clipboard isn't used after this.
        let () = unsafe { msg_send![&*board, releaseGlobally] };
    }
}
#[cfg(all(target_os = "macos", not(test)))]
use mac as system;

#[cfg(all(windows, not(test)))]
#[allow(unsafe_code)]
mod system {
    use windows::Win32::System::Ole::{OleFlushClipboard, OleSetClipboard};

    use super::*;

    pub fn write(paths: &[PathBuf], _: &Window, _: &App) -> Result<(), String> {
        let written = super::super::drag::shell::data(paths).and_then(|data| {
            // SAFETY: GPUI has prepared this thread for OLE. The second one makes them stay there
            // when the app ends.
            unsafe { OleSetClipboard(&data).and_then(|()| OleFlushClipboard()) }
        });
        written.map_err(|error| error.message())
    }

    pub fn own() -> Option<Vec<PathBuf>> {
        None
    }
}

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod linux {
    use std::cell::RefCell;

    use super::super::{clipboard_wayland, drag::x11};
    use super::*;

    thread_local! {
        /// What this app has on the clipboard, and whether that is still so. Only for Wayland,
        /// where nobody could answer while this thread waits for its own files.
        static OWN: RefCell<Option<clipboard_wayland::Offer>> = const { RefCell::new(None) };
    }

    pub fn write(paths: &[PathBuf], window: &Window, cx: &mut App) -> Result<(), String> {
        if cx.compositor_name() == "X11" {
            return x11::copy(kinds(paths)).map_err(|error| error.to_string());
        }
        let offer = clipboard_wayland::copy(kinds(paths), paths.to_vec(), window)?;
        OWN.set(Some(offer));
        // GPUI reads what the compositor sends, but only this app knows what is for the files.
        cx.spawn(async move |cx| {
            loop {
                let pause = Duration::from_millis(50);
                cx.background_executor().timer(pause).await;
                let goes_on = OWN.with_borrow_mut(|own| {
                    let goes_on = own.as_mut().is_some_and(clipboard_wayland::Offer::answer);
                    if !goes_on {
                        *own = None;
                    }
                    goes_on
                });
                if !goes_on {
                    return;
                }
            }
        })
        .detach();
        Ok(())
    }

    pub fn own() -> Option<Vec<PathBuf>> {
        OWN.with_borrow(|own| own.as_ref().map(|own| own.paths.clone()))
    }

    /// The same files in every way that other programs ask for them.
    fn kinds(paths: &[PathBuf]) -> Vec<(&'static str, Vec<u8>)> {
        let list = x11::list(paths);
        // What GNOME and its relatives use. The first word could also be "cut".
        let mut gnome = b"copy\n".to_vec();
        gnome.extend(list.iter().filter(|&&byte| byte != b'\r'));
        gnome.pop();
        let text = in_lines(paths).into_bytes();
        vec![
            ("text/uri-list", list),
            ("x-special/gnome-copied-files", gnome),
            ("text/plain;charset=utf-8", text.clone()),
            ("UTF8_STRING", text),
        ]
    }

    #[cfg(test)]
    #[test]
    fn files_are_offered_in_every_way() {
        let kinds = kinds(&["/a b".into(), "/c".into()]);
        let text = |at: usize| String::from_utf8(kinds[at].1.clone()).unwrap();
        assert_eq!(text(0), "file:///a%20b\r\nfile:///c\r\n");
        assert_eq!(text(1), "copy\nfile:///a%20b\nfile:///c");
        assert_eq!(text(2), "/a b\n/c");
    }
}
#[cfg(all(target_os = "linux", not(test)))]
use linux as system;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_are_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a b"), dir.path().join("c"));
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        let (one, two) = (a.display().to_string(), b.display().to_string());
        assert_eq!(
            paths_in(&format!("{one}\r\n{two}\r\n")),
            [a.clone(), b.clone()]
        );
        if cfg!(unix) {
            let url = format!("file://{}", one.replace(' ', "%20"));
            assert_eq!(paths_in(&url), [a]);
        }
        assert!(paths_in(&format!("{two}\nsome text")).is_empty());
        assert!(paths_in("c").is_empty() && paths_in("").is_empty());
        assert!(paths_in(&format!("{two}-gone")).is_empty());
    }
}
