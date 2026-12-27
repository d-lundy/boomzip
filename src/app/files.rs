//! Opening, previewing and dragging out single files. Each needs a temporary copy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use boomzip::{Archive, Error, Existing, Kind, Progress, Selection, printable};
use gpui::{
    App, Context, Div, ExternalDragPayload, FileDragPaths, Pixels, Point, Stateful, Task, Window,
    div, prelude::*, px,
};

use super::ahead::{Ahead, SLOW};
use super::copies::Copies;
use super::drag::Way;
#[cfg(target_os = "linux")]
use super::drag_picture::{Picture, draw};
use super::edits::{lock, unlock};
use super::jobs::{Finished, Locked, Turn};
use super::look::{Colors, INNER_CORNER, SMALL};
use super::preview::{Content, Preview, Shown, is_formatted, look_at};
use super::quicklook;
use super::sheet::Retry;
use super::text;
use super::view::Shell;

/// How long the window may stand still while something small is made ready to drag.
const PATIENCE: Duration = Duration::from_millis(1500);

/// Starting one of these from an archive is how a lot of malware works.
const PROGRAMS: [&str; 34] = [
    "app",
    "appimage",
    "application",
    "appref-ms",
    "bat",
    "cmd",
    "com",
    "command",
    "cpl",
    "desktop",
    "exe",
    "gadget",
    "hta",
    "inf",
    "jar",
    "js",
    "jse",
    "lnk",
    "msc",
    "msi",
    "msp",
    "pif",
    "ps1",
    "reg",
    "run",
    "scf",
    "scr",
    "sh",
    "terminal",
    "url",
    "vbe",
    "vbs",
    "workflow",
    "wsf",
];

/// The temporary copies of this window.
#[derive(Default)]
pub struct Files {
    /// Copies for the preview, by path in the archive.
    seen: HashMap<String, PathBuf>,
    reading: Option<Arc<Progress>>,
    ahead: Option<Ahead>,
    dragged: Option<Dragged>,
    /// The label for the drag that is going on.
    #[cfg(target_os = "linux")]
    picture: Option<Arc<Drawing>>,
    pub way: Way,
    /// What another program drags over the window now.
    pub incoming: Option<Task<Vec<PathBuf>>>,
}

impl Files {
    #[cfg(target_os = "linux")]
    pub fn picture(&self) -> Option<Picture> {
        self.picture.as_ref()?.get()
    }

    /// Another archive is shown now.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub fn copy(&self, path: &str) -> Option<PathBuf> {
        self.seen.get(path).cloned()
    }

    /// Copies of exactly these items, if there are any.
    pub fn ready(&self, selection: &Selection) -> Option<Vec<PathBuf>> {
        let dragged = self.dragged.as_ref()?;
        let is_it = dragged.selection == *selection && dragged.ready.exist();
        is_it.then(|| dragged.ready.paths.lock().unwrap().clone())?
    }

    /// What was made ready is not needed after all.
    pub fn stop_dragging(&mut self) {
        if let Some(progress) = self.dragged.take().and_then(|dragged| dragged.progress) {
            progress.cancel();
        }
    }

    /// Whether this was the work for the preview that is shown.
    pub fn stop_reading(&mut self, progress: &Arc<Progress>) -> bool {
        let is_it = |reading: &mut Arc<Progress>| Arc::ptr_eq(reading, progress);
        self.reading.take_if(is_it).is_some()
    }
}

/// Items made ready to be dragged out.
#[derive(Clone)]
struct Dragged {
    selection: Selection,
    ready: Arc<Ready>,
    progress: Option<Arc<Progress>>,
}

#[derive(Default)]
struct Ready {
    paths: Mutex<Option<Vec<PathBuf>>>,
    changed: Condvar,
}

/// What the drag carries inside the window.
pub struct Rows;

/// The small label next to the pointer.
struct Label {
    text: String,
    /// Where in the row the pointer took it. GPUI draws this from the row's corner.
    grabbed: Point<Pixels>,
}

impl Render for Label {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::of(window);
        let label = div()
            .debug_selector(|| "drag-label".into())
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(INNER_CORNER))
            .bg(colors.accent)
            .text_color(colors.on_accent)
            .text_size(text::sized(SMALL))
            .child(self.text.clone());
        // Below the pointer, which would cover the text.
        div()
            .pl(self.grabbed.x + px(10.0))
            .pt(self.grabbed.y + px(14.0))
            .child(label)
    }
}

/// Other programs have finished with what was dragged to them after this long.
const LONG_AGO: Duration = Duration::from_secs(60 * 60);

pub fn copies() -> &'static Copies {
    static COPIES: OnceLock<Copies> = OnceLock::new();
    COPIES.get_or_init(Copies::standard)
}

/// Removes what an earlier start left behind.
pub fn clean_up() {
    // What can't be removed now is tried again next time.
    let _ = copies().clean();
}

/// A new private folder for something temporary.
pub fn folder() -> std::io::Result<PathBuf> {
    copies().folder()
}

/// Removes large copies that nobody needs any more when the app ends.
pub fn clean_up_at_the_end() {
    copies().remove_dragged(LONG_AGO);
}

pub fn copy_out(
    archive: &Archive,
    selection: &Selection,
    progress: &Progress,
) -> boomzip::Result<Vec<PathBuf>> {
    let folder = copies().folder().map_err(|source| Error::Io {
        path: "temporary folder".into(),
        source,
    })?;
    let extracted = archive.extract(&folder, Some(selection), Existing::KeepBoth, progress)?;
    if !extracted.is_wrapper {
        return Ok(vec![extracted.path]);
    }
    let items = std::fs::read_dir(&extracted.path).map(|items| {
        let items = items.flatten().map(|item| item.path());
        items.collect::<Vec<_>>()
    });
    items.map_err(|source| Error::Io {
        path: extracted.path,
        source,
    })
}

/// The only item of a copy.
fn copy_one(archive: &Archive, path: &str, progress: &Progress) -> boomzip::Result<PathBuf> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let selection = Selection {
        folder: folder.to_owned(),
        names: [name.to_owned()].into(),
    };
    let mut copies = copy_out(archive, &selection, progress)?;
    copies.pop().ok_or(Error::NotAnArchive)
}

impl Shell {
    /// Opens the selected folder here, or the selected file in its usual app.
    pub fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let Some(row) = browser.only() else { return };
        let path = browser.full_path(row);
        let name = printable(row.name());
        match row.kind {
            Kind::Folder => self.browse(
                |browser| {
                    if let Some(row) = browser.cursor() {
                        browser.enter(row);
                    }
                },
                window,
                cx,
            ),
            Kind::Link => self.fail(
                format!("“{name}” is a link. Extract it together with what it points to."),
                cx,
            ),
            Kind::File if is_program(row.name()) => self.ask_program(path, window, cx),
            Kind::File => self.open_file(browser.archive.clone(), path, window, cx),
        }
    }

    /// The user wants to open a program after all.
    pub fn open_program(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            self.open_file(browser.archive.clone(), path, window, cx);
        }
    }

    fn open_file(
        &mut self,
        archive: Arc<Archive>,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = printable(path.rsplit('/').next().unwrap_or_default());
        // The one that another app may still have open.
        if let Some(copy) = self.edits.copy_of(&path) {
            return open_with_system(&copy, cx);
        }
        // Only what can go back into the archive should be changed.
        let can_change = archive.can_change() && !is_program(&path);
        let (from, inside) = (archive.clone(), path.clone());
        let again = (archive.clone(), path.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            answer.tell(&again.0);
            this.open_file(again.0, again.1, window, cx);
        });
        self.start(
            format!("Opening “{name}”"),
            Turn::Now,
            move |progress| {
                let copy = copy_one(&archive, &path, progress)?;
                match can_change {
                    true => unlock(&copy),
                    false => lock(&copy),
                }
                Ok(copy)
            },
            move |this, copy, window, cx| {
                let shown = this.browser.as_ref().map(|browser| &browser.archive);
                let is_shown = shown.is_some_and(|shown| Arc::ptr_eq(shown, &from));
                match can_change && is_shown {
                    true => this.follow_edits(inside, copy.clone(), window, cx),
                    false => lock(&copy),
                }
                open_with_system(&copy, cx);
                None
            },
            Some(Locked {
                path: path_of(self),
                retry,
            }),
            window,
            cx,
        );
    }

    /// The Quick Look panel can be closed with its own button and keys.
    fn notice_closed_panel(&mut self) {
        let is_in_panel = |preview: &mut Preview| preview.shown.is_none();
        if self.files.reading.is_none() && !quicklook::is_open() {
            self.preview.take_if(is_in_panel);
        }
    }

    pub fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice_closed_panel();
        if !self.close_preview(cx) {
            self.show_preview(window, cx);
        }
    }

    /// Returns whether there was one.
    pub fn close_preview(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(reading) = self.files.reading.take() {
            reading.cancel();
        }
        self.notice_closed_panel();
        cx.notify();
        let was_open = quicklook::is_open();
        quicklook::close();
        self.preview.take().is_some() || was_open
    }

    /// Shows the newly selected file if another one was shown.
    pub fn follow_with_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice_closed_panel();
        let Some(preview) = &self.preview else { return };
        let browser = self.browser.as_ref();
        let selected = browser.and_then(|b| b.only().map(|row| b.full_path(row)));
        match selected {
            None => drop(self.close_preview(cx)),
            Some(selected) if selected != preview.path => self.show_preview(window, cx),
            _ => {}
        }
    }

    fn show_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reading) = self.files.reading.take() {
            reading.cancel();
        }
        let Some(browser) = &self.browser else { return };
        let Some(row) = browser.only() else { return };
        let (path, size) = (browser.full_path(row), row.size);
        let (archive, is_file) = (browser.archive.clone(), row.kind == Kind::File);
        let preview = self.preview.get_or_insert(Preview {
            path: String::new(),
            shown: None,
        });
        preview.path = path.clone();
        if is_file {
            self.read_preview(archive, path, size, window, cx);
        } else {
            quicklook::close();
            preview.shown = Some(Shown::new(&path, size, Content::Other));
        }
    }

    fn read_preview(
        &mut self,
        archive: Arc<Archive>,
        path: String,
        size: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = printable(path.rsplit('/').next().unwrap_or_default());
        let seen = self.files.seen.get(&path).cloned();
        let again = archive.clone();
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            answer.tell(&again);
            this.show_preview(window, cx);
        });
        let wanted = path.clone();
        let coming = self.files.ahead.as_ref().and_then(|ahead| ahead.has(&path));
        let is_alone = seen.is_none() && coming.is_none();
        let start = Instant::now();
        let reading = self.start(
            format!("Reading “{name}”"),
            Turn::Now,
            move |progress| {
                let copy = match seen {
                    Some(copy) if copy.exists() => copy,
                    _ => {
                        let coming = coming.map(|coming| coming.wait(progress)).transpose()?;
                        match coming.flatten() {
                            Some(copy) => copy,
                            None => copy_one(&archive, &path, progress)?,
                        }
                    }
                };
                let content = look_at(&copy).map_err(|source| Error::Io {
                    path: copy.clone(),
                    source,
                })?;
                Ok((copy, content))
            },
            move |this, (copy, content), _, _| {
                this.files.seen.insert(wanted.clone(), copy.clone());
                this.files.reading = None;
                if is_alone && start.elapsed() >= SLOW {
                    this.files.ahead = this.browser.as_ref().and_then(Ahead::start);
                }
                let preview = this.preview.as_mut().filter(|p| p.path == wanted)?;
                let is_plain = matches!(content, Content::Text { .. }) && !is_formatted(&wanted);
                // Tests have no screen for the panel.
                if !is_plain && !cfg!(test) && quicklook::show(&copy) {
                    preview.shown = None;
                } else {
                    quicklook::close();
                    preview.shown = Some(Shown::new(&wanted, size, content));
                }
                None
            },
            Some(Locked {
                path: path_of(self),
                retry,
            }),
            window,
            cx,
        );
        self.files.reading = Some(reading);
    }

    /// Lets a row be dragged to other programs.
    pub fn draggable(line: Stateful<Div>, row: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let (begin, end) = (cx.weak_entity(), cx.weak_entity());
        line.on_drag(Rows, move |_, grabbed, window, cx| {
            let label = begin.update(cx, |this, cx| this.begin_drag(row, window, cx));
            let text = label.unwrap_or_default();
            cx.new(|_| Label { text, grabbed })
        })
        .external_drag_payload(move |_: &Rows, _, cx: &mut App| {
            // Otherwise the system has them already, or they were not ready a moment ago.
            let paths = end.update(cx, |this, _| match this.files.way {
                Way::Inside => this.dragged_files(),
                Way::TooEarly | Way::Outside => None,
            });
            let paths = paths.ok()??;
            let entries = paths.into_iter().map(|path| {
                let is_folder = path.is_dir();
                (path, is_folder)
            });
            Some(ExternalDragPayload::Files(FileDragPaths::new(entries)))
        })
    }

    /// Makes the selected items ready while they are still over the window. Returns their label.
    pub fn begin_drag(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        if self.files.way == Way::TooEarly {
            self.files.way = Way::Inside;
        }
        let Some(browser) = &mut self.browser else {
            return String::new();
        };
        if !browser.is_selected(row) {
            browser.pick(row, super::browser::Pick::Only);
        }
        let label = match browser.only() {
            Some(row) => printable(row.name()),
            None => format!("{} items", browser.selected()),
        };
        if let Some(selection) = browser.selection() {
            let archive = browser.archive.clone();
            self.prepare_drag(archive, selection, label.clone(), window, cx);
        }
        #[cfg(target_os = "linux")]
        {
            let colors = Colors::of(window);
            let scale = window.scale_factor();
            // Wayland only knows whole numbers. The compositor makes the larger one smaller.
            let is_whole = cx.compositor_name() == "Wayland";
            let drawing = Arc::new(Drawing {
                text: label.clone(),
                colors: [colors.accent, colors.on_accent],
                scale: if is_whole { scale.ceil() } else { scale },
                svg: cx.svg_renderer(),
                done: OnceLock::new(),
            });
            self.files.picture = Some(drawing.clone());
            // Finding the fonts takes a moment.
            let draw = async move { drop(drawing.get()) };
            cx.background_executor().spawn(draw).detach();
        }
        label
    }

    fn prepare_drag(
        &mut self,
        archive: Arc<Archive>,
        selection: Selection,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(before) = &self.files.dragged
            && before.selection == selection
            && before.ready.exist()
        {
            return;
        }
        let ready = Arc::new(Ready::default());
        self.files.dragged = Some(Dragged {
            selection: selection.clone(),
            ready: ready.clone(),
            progress: None,
        });
        let again = (archive.clone(), selection.clone(), label.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            let (archive, selection, label) = again;
            answer.tell(&archive);
            this.files.dragged = None;
            this.prepare_drag(archive, selection, label, window, cx);
        });
        let progress = self.start(
            format!("Getting “{label}” ready"),
            Turn::Now,
            move |progress| {
                let paths = copy_out(&archive, &selection, progress)?;
                *ready.paths.lock().unwrap() = Some(paths.clone());
                ready.changed.notify_all();
                Ok(paths)
            },
            // If it took so long that the pointer has left already, say that it's ready now.
            move |_, paths, _, cx| {
                (!cx.has_active_drag()).then(|| Finished {
                    what: format!("“{label}” is ready. Drag it out again."),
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
        if let Some(dragged) = &mut self.files.dragged {
            dragged.progress = Some(progress);
        }
    }

    /// The files for the drag that leaves the window now, if they are ready in time.
    pub fn dragged_files(&self) -> Option<Vec<PathBuf>> {
        let ready = &self.files.dragged.as_ref()?.ready;
        let paths = ready.paths.lock().unwrap();
        let wait = ready
            .changed
            .wait_timeout_while(paths, PATIENCE, |paths| paths.is_none());
        let paths = wait.unwrap().0.clone();
        for path in paths.iter().flatten() {
            copies().dragged(path);
        }
        paths
    }
}

/// The label, as the compositor shows it outside of the window.
#[cfg(target_os = "linux")]
struct Drawing {
    text: String,
    colors: [gpui::Hsla; 2],
    scale: f32,
    svg: gpui::SvgRenderer,
    done: OnceLock<Option<Picture>>,
}

#[cfg(target_os = "linux")]
impl Drawing {
    /// Waits if it is being drawn right now.
    fn get(&self) -> Option<Picture> {
        let draw = || draw(&self.text, self.colors, self.scale, &self.svg);
        self.done.get_or_init(draw).clone()
    }
}

impl Ready {
    /// Whether all files are there, and nobody has moved them away.
    fn exist(&self) -> bool {
        let paths = self.paths.lock().unwrap();
        let mut paths = paths.iter().flatten().peekable();
        paths.peek().is_some() && paths.all(|path| path.exists())
    }
}

pub fn path_of(shell: &Shell) -> PathBuf {
    let browser = shell.browser.as_ref();
    browser.map_or(PathBuf::new(), |b| b.archive.path.clone())
}

fn is_program(name: &str) -> bool {
    let ending = Path::new(name).extension().and_then(|e| e.to_str());
    ending.is_some_and(|e| {
        PROGRAMS
            .iter()
            .any(|program| e.eq_ignore_ascii_case(program))
    })
}

#[cfg(not(test))]
fn open_with_system(path: &Path, cx: &App) {
    cx.open_with_system(path);
}

/// Tests look here instead of opening an app.
#[cfg(test)]
fn open_with_system(path: &Path, _: &App) {
    OPENED.with_borrow_mut(|opened| opened.push(path.to_path_buf()));
}

#[cfg(test)]
thread_local! {
    pub static OPENED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}
