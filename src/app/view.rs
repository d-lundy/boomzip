//! One window: either a place to drop files, or the contents of an archive. Below that is what is
//! going on, and at the bottom what can be done.

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use boomzip::{
    Archive, Created, Existing, Extracted, Format, IfExists, Kind, LocalTime, Names, Options,
    Packing, Password, Progress, Selection, all_parts, create, local_time, looks_like_archive,
    printable, printable_size, suggested_name,
};
use gpui::{
    Action, AnyElement, ClickEvent, Context, Div, DragMoveEvent, Entity, ExternalPaths,
    FocusHandle, Focusable, FontWeight, MouseButton, MouseDownEvent, PathPromptOptions, Pixels,
    PlatformInput, Point, Render, Role, ScrollHandle, ScrollStrategy, SharedString, Stateful,
    Toggled, UniformListScrollHandle, Window, anchored, deferred, div, prelude::*, px, relative,
    uniform_list,
};

use super::browser::{Browser, Column, Pick, Row, Sort};
use super::clipboard::CutItems;
use super::edits::{After, Edits};
use super::field::{Copy, Cut, Edited, Field, Paste};
use super::files::{Files, Rows};
use super::frame;
use super::jobs::{Finished, Job, Locked, Turn};
use super::look::{
    self, BODY, CARD_CORNER, CONTROL, CORNER, Colors, HERO, ICON, INNER_CORNER, SMALL,
    SMALL_CONTROL, TINY_ICON, button, empty, family_name, icon, icon_button, off_if, text_button,
    tile,
};
use super::motion;
use super::preview::Preview;
use super::settings::{self, Settings};
use super::sheet::{Answer, Answers, Retry, Sheet, scroll_hint};
use super::spoken::{Spoken, words, words_as};
use super::text::{self, LINE, SMALL_LINE};
use super::trash::clear_away_after;
use super::{
    AddFiles, AddFolder, Cancel, CloseWindow, Compress, CompressFolder, Confirm, Convert,
    DeleteSelected, Down, ExtendDown, ExtendUp, Extract, ExtractTo, ForgetPassword, LeaveFolder,
    LeaveSearch, NewFolder, NewWindow, NextControl, Open, OpenSelected, OpenSettings,
    PreviousControl, Quit, ReadNamesAs, RenameSelected, Search, SelectAll, ShowChecksum,
    TestArchive, Up,
};

/// Heights of the column heads and a row.
pub const HEAD: f32 = 28.0;
/// Height of the row of tools, which has its space below.
pub const TOOLS: f32 = 40.0;
pub const ROW: f32 = 34.0;
/// Space between the rows and the edges.
const EDGE: f32 = 8.0;
const KIND_WIDTH: f32 = 76.0;
const SIZE_WIDTH: f32 = 84.0;
const TIME_WIDTH: f32 = 148.0;
/// From this width on, the preview is next to the list instead of over it.
const ROOM_FOR_PREVIEW: f32 = 760.0;

/// From this width on, the tools have words. Otherwise their tooltips say what they do.
const ROOM_FOR_WORDS: f32 = 560.0;

/// macOS has a menu bar at the top of the screen, and lets the window draw its own title bar.
const IS_MAC: bool = cfg!(target_os = "macos");

pub const MENU_ROW: f32 = 28.0;

/// How high a row of the list is now.
fn row_height() -> f32 {
    text::fit(ROW, LINE)
}

/// How wide a column is now that usually has this width.
fn column(usual: f32) -> f32 {
    text::fit(usual, usual - 12.0)
}

/// How a shortcut is written on this system.
const fn keys(mac: &'static str, other: &'static str) -> &'static str {
    if IS_MAC { mac } else { other }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OpenMenu {
    /// The window's own menu, for systems without a menu bar.
    Main,
    /// For the selected items, where the mouse was clicked.
    Items(Point<Pixels>),
}

pub struct Shell {
    pub browser: Option<Browser>,
    pub jobs: Vec<Job>,
    pub last_job: u64,
    /// Whether the progress is being redrawn.
    pub watching: bool,
    /// Close as soon as the work has stopped and cleaned up.
    pub closing: bool,
    /// Only shows progress, and closes when everything is done.
    pub quick: bool,
    /// The system was told about a result.
    pub notified: bool,
    /// What reads the archive that will be shown next.
    opening: Option<Arc<Progress>>,
    /// The work that changes the shown archive.
    pub changing: Option<Arc<Progress>>,
    /// The archive and the password to keep once it has worked.
    pub to_keep: Option<(PathBuf, String)>,
    /// How many archives wait for a password from the system's store.
    pub unlocking: usize,
    pub menu: Option<OpenMenu>,
    menu_focus: FocusHandle,
    /// One for each line of the menu, to know which one Tab went to.
    pub menu_lines: [FocusHandle; 24],
    pub menu_scroll: ScrollHandle,
    /// A question that has to be answered first, and those after it.
    pub sheet: Option<Sheet>,
    pub later: VecDeque<Sheet>,
    pub sheet_focus: FocusHandle,
    /// One for each row of a sheet, to know which row Tab went to. A sheet has at most nine.
    pub sheet_rows: [FocusHandle; 10],
    pub sheet_scroll: ScrollHandle,
    /// The sheet's main button.
    pub confirm: FocusHandle,
    pub search: Entity<Field>,
    pub preview: Option<Preview>,
    pub files: Files,
    pub cut: Option<CutItems>,
    pub edits: Edits,
    /// Where to extract to, if not next to the archive.
    pub destination: Option<PathBuf>,
    pub focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        look::follow_system(window, cx);
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            shell
                .update(cx, |shell, cx| shell.may_close(window, cx))
                .unwrap_or(true)
        });
        let search = cx.new(|cx| {
            let mut field = Field::new("Search", false, cx);
            field.placeholder = "Search".into();
            field.picture = Some("search");
            field
        });
        cx.subscribe(&search, |this, field, _: &Edited, cx| {
            let query = field.read(cx).text().to_owned();
            if let Some(browser) = &mut this.browser {
                browser.search(&query);
            }
            this.scroll = UniformListScrollHandle::new();
            cx.notify();
        })
        .detach();
        Self {
            browser: None,
            jobs: Vec::new(),
            last_job: 0,
            watching: false,
            closing: false,
            quick: false,
            notified: false,
            opening: None,
            changing: None,
            to_keep: None,
            unlocking: 0,
            menu: None,
            menu_focus: cx.focus_handle(),
            cut: None,
            menu_lines: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            menu_scroll: ScrollHandle::new(),
            sheet: None,
            later: VecDeque::new(),
            sheet_focus: cx.focus_handle(),
            sheet_rows: std::array::from_fn(|_| cx.focus_handle()),
            sheet_scroll: ScrollHandle::new(),
            confirm: cx.focus_handle().tab_stop(true),
            search,
            preview: None,
            files: Files::default(),
            edits: Edits::default(),
            destination: None,
            focus,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Nothing open and nothing going on.
    pub fn is_empty(&self) -> bool {
        !self.quick
            && self.browser.is_none()
            && !self.is_busy()
            && self.sheet.is_none()
            && self.unlocking == 0
    }

    /// If work is going on, cancels it. The window then closes when that is done.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.may_leave(After::Close, window, cx) {
            return false;
        }
        // Other apps may still have them open.
        self.forget_edits();
        self.closing = !self.stop_all();
        !self.closing
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(path, Answers::default(), window, cx);
    }

    /// Opens the shown archive again and reads its old names in another way.
    pub fn read_names_as(&mut self, names: Names, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let archive = &browser.archive;
        let answers = Answers::for_names(archive, names);
        self.open_with(archive.path.clone(), answers, window, cx);
    }

    fn open_with(
        &mut self,
        path: PathBuf,
        answers: Answers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_leave(After::Open(path.clone()), window, cx) {
            return;
        }
        if let Some(before) = self.opening.take() {
            before.cancel();
        }
        let name = file_name(&path);
        let locked = path.clone();
        let again = (path.clone(), answers.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            this.open_with(again.0, again.1.with(answer), window, cx);
        });
        let opening = self.start(
            format!("Opening “{name}”"),
            Turn::Now,
            move |progress| answers.open(&path, progress),
            |this, archive, window, cx| {
                // Something may have been changed while a password was asked for.
                if !this.may_leave(After::Open(archive.path.clone()), window, cx) {
                    return None;
                }
                this.forget_edits();
                window.set_window_title(&file_name(&archive.path));
                window.set_document_path(Some(&archive.path));
                if let Ok(path) = std::path::absolute(&archive.path) {
                    settings::change(cx, |settings| settings.remember(path));
                }
                this.destination = None;
                let sort = this.browser.as_ref().map(|b| b.sort).unwrap_or_default();
                this.browser = Some(Browser::new(archive, sort));
                this.shows_another_folder(cx);
                this.close_preview(cx);
                this.files.forget();
                if this.sheet.is_none() {
                    window.focus(&this.focus, cx);
                }
                None
            },
            Some(Locked {
                path: locked,
                retry,
            }),
            window,
            cx,
        );
        self.opening = Some(opening);
    }

    /// Opens a single archive. Compresses anything else.
    pub fn dropped(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        // On Windows, files that were dragged out can come back.
        if self.sheet.is_some() || self.is_dragging_out() {
            return;
        }
        if let Some(incoming) = self.files.incoming.take() {
            cx.spawn_in(window, async move |this, cx| {
                let all = incoming.await;
                let paths = if all.is_empty() { paths } else { all };
                let _ = this.update_in(cx, |this, window, cx| this.dropped(paths, window, cx));
            })
            .detach();
            return;
        }
        if paths.is_empty() {
            return;
        }
        if let [path] = paths.as_slice()
            && has_archive_name(path)
        {
            let path = path.clone();
            let check = path.clone();
            let check = cx
                .background_executor()
                .spawn(async move { looks_like_archive(&check) });
            cx.spawn_in(window, async move |this, cx| {
                let is_archive = check.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if is_archive {
                        this.open(path, window, cx);
                    } else {
                        this.offer(vec![path], window, cx);
                    }
                });
            })
            .detach();
            return;
        }
        self.offer(paths, window, cx);
    }

    /// Adds to the shown archive or makes a new one.
    fn offer(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_change() {
            self.ask_where(paths, window, cx);
        } else {
            self.ask_how(paths, window, cx);
        }
    }

    pub fn where_to_add(&self) -> String {
        let Some(browser) = &self.browser else {
            return String::new();
        };
        let archive = file_name(&browser.archive.path);
        match browser.folder.as_str() {
            "" => format!("It goes into “{archive}”."),
            folder => format!(
                "It goes into “{}” in “{archive}”.",
                printable(folder).replace('/', " › ")
            ),
        }
    }

    /// Makes an archive called `name` in `folder`, or one for each item with their own names.
    /// Never replaces anything: a name that is taken gets a number.
    /// Makes an archive of another kind next to the shown one.
    pub fn convert(
        &mut self,
        archive: Arc<Archive>,
        output: PathBuf,
        options: Options,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let again = (archive.clone(), output.clone(), options.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            let (archive, output, options) = again;
            answer.tell(&archive);
            this.convert(archive, output, options, window, cx);
        });
        let path = archive.path.clone();
        self.start(
            format!("Converting to “{}”", file_name(&output)),
            Turn::InLine,
            move |progress| archive.convert(&output, &options, progress),
            |_, created, _, _| Some(made(created)),
            Some(Locked { path, retry }),
            window,
            cx,
        );
    }

    pub fn compress(
        &mut self,
        inputs: Vec<PathBuf>,
        settings: &Settings,
        (folder, name): (PathBuf, String),
        password: Option<Password>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = options(settings, password);
        let all = if settings.separate && inputs.len() > 1 {
            let name = |input: PathBuf| {
                let name = suggested_name(&[&input], options.format);
                (vec![input], name)
            };
            inputs.into_iter().map(name).collect()
        } else {
            vec![(inputs, name)]
        };
        for (inputs, name) in all {
            let output = folder.join(&name);
            let options = options.clone();
            self.start(
                format!("Compressing to “{}”", printable(&name)),
                Turn::InLine,
                move |progress| create(&output, &inputs, &options, progress),
                |_, created, _, _| Some(made(created)),
                None,
                window,
                cx,
            );
        }
    }

    /// Asks for files or folders. `use_them` gets the answer unless it is cancelled.
    pub fn ask(
        &mut self,
        options: PathPromptOptions,
        use_them: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.is_some() {
            return;
        }
        let answer = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) if !paths.is_empty() => use_them(this, paths, window, cx),
                Ok(Err(error)) => this.fail(error.to_string(), cx),
                _ => {}
            });
        })
        .detach();
    }

    fn ask_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        };
        self.ask(
            options,
            |this, mut paths, window, cx| this.open(paths.remove(0), window, cx),
            window,
            cx,
        );
    }

    fn ask_inputs(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let options = some_items("Choose", folders, cx);
        self.ask(options, Self::ask_how, window, cx);
    }

    fn ask_destination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.browser.is_none() {
            return;
        }
        self.ask(
            one_folder("Extract"),
            |this, mut paths, window, cx| this.extract(Some(paths.remove(0)), window, cx),
            window,
            cx,
        );
    }

    /// Asks where to extract to from now on.
    fn change_destination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            one_folder("Choose"),
            |this, mut paths, _, cx| {
                this.destination = Some(paths.remove(0));
                cx.notify();
            },
            window,
            cx,
        );
    }

    /// The chosen folder, or the one that the archive is in.
    fn where_to(&self, archive: &Archive) -> PathBuf {
        let beside = || archive.path.parent().unwrap_or(Path::new("/")).to_owned();
        self.destination.clone().unwrap_or_else(beside)
    }

    /// Extracts the selection, or everything.
    pub fn extract(&mut self, to: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else {
            return;
        };
        let archive = browser.archive.clone();
        let selection = browser.selection();
        let to = to.unwrap_or_else(|| self.where_to(&archive));
        self.extract_these(archive, selection, to, Existing::Fail, window, cx);
    }

    fn extract_these(
        &mut self,
        archive: Arc<Archive>,
        selection: Option<Selection>,
        to: PathBuf,
        existing: Existing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = file_name(&archive.path);
        let path = archive.path.clone();
        // Changes still have to get into it.
        let trash = settings::get(cx).trash && !self.edits.has_changes();
        let before = archive.clone();
        let again = (archive.clone(), selection.clone(), to.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            let (archive, selection, to) = again;
            let existing = match answer {
                Answer::Existing(existing) => existing,
                answer => {
                    answer.tell(&archive);
                    existing
                }
            };
            this.extract_these(archive, selection, to, existing, window, cx);
        });
        self.start(
            format!("Extracting “{name}”"),
            Turn::InLine,
            move |progress| {
                let extracted = archive.extract(&to, selection.as_ref(), existing, progress)?;
                let clear_away = trash && selection.is_none();
                Ok(clear_away_after(&archive.path, extracted, clear_away))
            },
            move |this, (extracted, is_in_trash), window, cx| {
                let shown = this.browser.as_ref().map(|browser| &browser.archive);
                if is_in_trash && shown.is_some_and(|shown| Arc::ptr_eq(shown, &before)) {
                    this.show_nothing(window, cx);
                }
                Some(finished(extracted))
            },
            Some(Locked { path, retry }),
            window,
            cx,
        );
    }

    pub fn show_nothing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            forget_recent(&browser.archive.path, cx);
        }
        self.close_preview(cx);
        self.browser = None;
        self.files.forget();
        self.forget_edits();
        window.set_window_title("boomzip");
        window.set_document_path(None);
        window.focus(&self.focus, cx);
    }

    /// Escape closes or undoes the last thing that was opened.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.close_sheet(window, cx).is_some() {
            return self.close_if_done(window, cx);
        }
        if self.menu.take().is_some() {
            return window.focus(&self.focus, cx);
        }
        if self.close_preview(cx) {
            return;
        }
        let is_searching = self.search.focus_handle(cx).is_focused(window);
        if is_searching || !self.search.read(cx).text().is_empty() {
            return self.end_search(window, cx);
        }
        if !self.dismiss_ended()
            && let Some(browser) = &mut self.browser
        {
            browser.select_none();
        }
    }

    /// Shows the folder again.
    fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |field, cx| {
            field.clear(cx);
            cx.emit(Edited);
        });
        window.focus(&self.focus, cx);
    }

    /// Goes from the search field to what it found.
    fn leave_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.browse(
            |browser| {
                if browser.selected() == 0 {
                    browser.step(1, Pick::Only);
                }
            },
            window,
            cx,
        );
    }

    fn shows_another_folder(&mut self, cx: &mut Context<Self>) {
        self.scroll = UniformListScrollHandle::new();
        self.search.update(cx, Field::clear);
    }

    pub fn show_cursor(&self) {
        if let Some(cursor) = self.browser.as_ref().and_then(Browser::cursor) {
            self.scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
        }
    }

    /// Changes the browser, then shows the row the keyboard is on.
    pub fn browse(
        &mut self,
        change: impl FnOnce(&mut Browser),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        let folder = browser.folder.clone();
        change(browser);
        if browser.folder != folder {
            self.shows_another_folder(cx);
        }
        self.show_cursor();
        self.follow_with_preview(window, cx);
        cx.notify();
    }

    /// What the shortcuts and menus do, unless a sheet is open.
    fn commands(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &Open, window, cx| this.ask_archive(window, cx)))
            .on_action(
                cx.listener(|this, _: &Compress, window, cx| this.ask_inputs(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &CompressFolder, window, cx| {
                this.ask_inputs(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Extract, window, cx| this.extract(None, window, cx)))
            .on_action(
                cx.listener(|this, _: &ExtractTo, window, cx| this.ask_destination(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAll, window, cx| {
                this.browse(Browser::select_all, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Up, window, cx| {
                this.browse(|b| b.step(-1, Pick::Only), window, cx)
            }))
            .on_action(cx.listener(|this, _: &Down, window, cx| {
                this.browse(|b| b.step(1, Pick::Only), window, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendUp, window, cx| {
                this.browse(|b| b.step(-1, Pick::Range), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtendDown, window, cx| {
                this.browse(|b| b.step(1, Pick::Range), window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &OpenSelected, window, cx| this.open_selected(window, cx)),
            )
            .on_action(cx.listener(|this, _: &LeaveFolder, window, cx| {
                this.browse(
                    |b| {
                        b.leave();
                    },
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &super::Preview, window, cx| {
                this.toggle_preview(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if this.browser.is_some() {
                    this.close_preview(cx);
                    window.focus(&this.search.focus_handle(cx), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Paste, window, cx| this.paste(window, cx)))
            .on_action(cx.listener(|this, _: &LeaveSearch, window, cx| {
                this.leave_search(window, cx);
            }))
    }

    /// These are only there for an open archive, so that the menu bar shows what works.
    fn archive_commands(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(browser) = &self.browser else {
            return root;
        };
        let root = root
            .on_action(cx.listener(|this, _: &TestArchive, window, cx| {
                this.test_archive(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Convert, window, cx| this.ask_format(window, cx)))
            .on_action(cx.listener(|this, _: &ShowChecksum, window, cx| {
                this.find_checksum(window, cx);
            }))
            .when(browser.archive.names.is_some(), |root| {
                root.on_action(cx.listener(|this, _: &ReadNamesAs, window, cx| {
                    this.ask_names(window, cx);
                }))
            })
            .when(settings::get(cx).has_passwords, |root| {
                root.on_action(
                    cx.listener(|this, _: &ForgetPassword, _, cx| this.forget_password(cx)),
                )
            });
        let root = root.when(browser.selected() > 0, |root| {
            root.on_action(cx.listener(|this, _: &Copy, window, cx| this.copy(window, cx)))
        });
        if !self.can_change() {
            return root;
        }
        root.on_action(
            cx.listener(|this, _: &AddFiles, window, cx| this.ask_additions(false, window, cx)),
        )
        .on_action(cx.listener(|this, _: &AddFolder, window, cx| {
            this.ask_additions(true, window, cx);
        }))
        .when(browser.selected() > 0, |root| {
            root.on_action(
                cx.listener(|this, _: &DeleteSelected, window, cx| this.ask_delete(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.cut(cx)))
        })
        .when(browser.selected() == 1, |root| {
            root.on_action(
                cx.listener(|this, _: &RenameSelected, window, cx| this.ask_name(window, cx)),
            )
        })
        .on_action(cx.listener(|this, _: &NewFolder, window, cx| this.ask_folder_name(window, cx)))
    }

    /// Tab goes around inside a sheet or menu, never to what is behind it.
    fn next_control(
        &self,
        step: fn(&mut Window, &mut gpui::App),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for _ in 0..64 {
            step(window, cx);
            let inside = match (&self.sheet, self.menu) {
                (Some(_), _) => &self.sheet_focus,
                (None, Some(_)) => &self.menu_focus,
                (None, None) => return,
            };
            if inside.contains_focused(window, cx) {
                self.show_focused_row(window, cx);
                return;
            }
        }
    }

    /// The bar at the top, which is also the title bar. The preview can have the right part of it.
    fn bar(&self, reaches_right: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .h(px(text::bar()));
        frame::bar(bar, [true, reaches_right], window, cx)
    }

    fn more_button(&self, colors: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        // Its tooltip would cover the menu.
        let keys = (self.menu != Some(OpenMenu::Main)).then_some("");
        icon_button("menu", "more", "Menu", keys, colors)
            .aria_expanded(self.menu == Some(OpenMenu::Main))
            .on_click(cx.listener(|this, _, window, cx| {
                match this.menu.take() {
                    None => this.open_menu(OpenMenu::Main, window, cx),
                    Some(_) => window.focus(&this.focus, cx),
                }
                cx.notify();
            }))
    }

    fn start_screen(&self, colors: Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let recent = settings::get(cx).recent;
        let is_held = cx.has_active_drag();
        #[cfg(debug_assertions)]
        let is_held = is_held || std::env::var_os("BOOMZIP_DRAG").is_some();
        let zone = div()
            .flex()
            .flex_col()
            .flex_1()
            // As high as what is in it, at least.
            .px(px(16.0))
            .py(px(20.0))
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .rounded(px(CARD_CORNER))
            .border_2()
            .border_color(gpui::transparent_black())
            .bg(colors.list)
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_color(colors.accent).bg(colors.drop)
            })
            .child(super::pile::pile(is_held, colors))
            .child(
                words_as(
                    Role::Heading,
                    "invitation",
                    if is_held {
                        "Let go to drop them in"
                    } else {
                        "Drop files or an archive here"
                    },
                )
                .text_size(text::sized(HERO))
                .text_center()
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                words(
                    "formats",
                    "Opens ZIP, 7z, RAR, TAR and more. Anything else gets compressed.",
                )
                .text_center()
                .text_color(colors.quiet),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.0))
                    .mt(px(16.0))
                    .child(
                        button("compress", "Compress Files…", true, colors).on_click(
                            cx.listener(|this, _, window, cx| this.ask_inputs(false, window, cx)),
                        ),
                    )
                    .child(
                        button("open", "Open Archive…", false, colors).on_click(
                            cx.listener(|this, _, window, cx| this.ask_archive(window, cx)),
                        ),
                    ),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                self.bar(true, window, cx)
                    .child(div().flex_1())
                    .child(frame::on_bar(self.more_button(colors, cx))),
            )
            .child(
                div()
                    .id("start")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap(px(16.0))
                    .px(px(16.0))
                    .pb(px(16.0))
                    .child(zone)
                    .when(!recent.is_empty(), |start| {
                        start.child(self.recent_list(recent, colors, cx))
                    }),
            )
            .into_any_element()
    }

    fn recent_list(&self, recent: Vec<PathBuf>, colors: Colors, cx: &mut Context<Self>) -> Div {
        let rows = recent.into_iter().enumerate().map(|(i, path)| {
            let name = file_name(&path);
            let place = short_path(path.parent().unwrap_or(Path::new("/")));
            div()
                .id(("recent", i))
                .role(Role::Button)
                .aria_label(format!("Open {name} in {place}"))
                .focusable()
                .tab_stop(true)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .h(px(row_height()))
                .px(px(6.0))
                .rounded(px(CORNER))
                .border_2()
                .border_color(gpui::transparent_black())
                .hover(move |style| style.bg(colors.control))
                .focus_visible(move |style| style.border_color(colors.focus))
                .child(tile("pack", colors.face(Kind::File, "zip").1))
                .child(div().min_w_0().truncate().child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text::sized(SMALL))
                        .text_color(colors.quiet)
                        .child(place),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if path.exists() {
                        return this.open(path.clone(), window, cx);
                    }
                    forget_recent(&path, cx);
                    this.fail(format!("“{}” is no longer there.", file_name(&path)), cx);
                }))
        });
        div()
            .flex()
            .flex_col()
            // Only the highlight reaches further out than everything else.
            .mx(px(-EDGE))
            .flex_none()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl(px(8.0))
                    .pr(px(2.0))
                    .h(px(text::fit(SMALL_CONTROL, SMALL_LINE)))
                    .text_size(text::sized(SMALL))
                    .text_color(colors.quiet)
                    .child(words("recent-title", "Recent").font_weight(FontWeight::MEDIUM))
                    .child(
                        text_button("clear-recent", "Clear recent archives", colors)
                            .child("Clear")
                            .on_click(cx.listener(|_, _, _, cx| {
                                settings::change(cx, |settings| settings.recent.clear());
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
    }

    /// The way from the archive to the shown folder. A click goes back to a part of it.
    fn crumbs(&self, browser: &Browser, width: f32, colors: Colors, cx: &mut Context<Self>) -> Div {
        let mut parts = vec![(String::new(), file_name(&browser.archive.path))];
        let mut at = 0;
        for name in browser.folder.split('/').filter(|name| !name.is_empty()) {
            at += name.len();
            parts.push((browser.folder[..at].to_owned(), printable(name)));
            at += 1;
        }
        // The name of the shown folder matters most. The button before it leads back.
        if width / text::factor() < 620.0 {
            parts.drain(..parts.len() - 1);
        }
        // In a deep folder, the ones in the middle are left out.
        if parts.len() > 4 {
            let hidden = parts[parts.len() - 3].0.clone();
            parts.splice(1..parts.len() - 2, [(hidden, "…".to_owned())]);
        }
        let last = parts.len() - 1;
        let can_change = browser.archive.can_change();
        let crumb = |(i, (folder, name)): (usize, (String, String))| {
            let is_last = i == last;
            div()
                .flex()
                .items_center()
                .min_w_0()
                .when(i > 0, |crumb| crumb.child(icon("next", ICON, colors.quiet)))
                .child(
                    if is_last {
                        words(("crumb", i), name)
                    } else {
                        // Not only "…".
                        let spoken = match folder.is_empty() {
                            true => name.clone(),
                            false => file_name(Path::new(&folder)),
                        };
                        words_as(Role::Button, ("crumb", i), name).aria_label(spoken)
                    }
                    .debug_selector(move || format!("crumb-{i}"))
                    .min_w_0()
                    .truncate()
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(INNER_CORNER))
                    .when(is_last, |crumb| crumb.font_weight(FontWeight::SEMIBOLD))
                    .when(!is_last, |crumb| {
                        let into = folder.clone();
                        frame::on_bar(crumb)
                            .when(can_change, |crumb| {
                                crumb
                                    .drag_over::<Rows>(move |style, _, _, _| {
                                        style.bg(colors.drop).text_color(colors.text)
                                    })
                                    .on_drop(cx.listener(move |this, _: &Rows, window, cx| {
                                        this.dropped_into(&into, window, cx);
                                    }))
                            })
                            .text_color(colors.quiet)
                            .hover(move |style| style.bg(colors.control).text_color(colors.text))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.browse(|browser| browser.go(&folder), window, cx);
                            }))
                    }),
                )
        };
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .overflow_hidden()
            .children(parts.into_iter().enumerate().map(crumb))
    }

    /// What people do most with what is selected, or else with the whole archive. The menu has the
    /// rest, and these as well.
    fn tools(
        &self,
        browser: &Browser,
        width: f32,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let can_change = self.can_change();
        let selected = browser.selected();
        let has_words = width / text::factor() >= ROOM_FOR_WORDS;
        // Icons alone don't grow.
        let grown = if has_words { text::fit(0.0, LINE) } else { 0.0 };
        let tool = |picture,
                    name: &'static str,
                    [label, keys]: [&'static str; 2],
                    action: Box<dyn Action>| {
            let is_on = name == "Preview" && self.preview_is_shown();
            let (fill, on_fill) = colors.mark(colors.selected);
            let colors = if is_on { on_fill } else { colors };
            // A tooltip that only repeats the words is of no use.
            let tip = (!has_words || !keys.is_empty()).then_some(keys);
            // GPUI would show it above a question that the button has just asked.
            let tip = tip.filter(|_| self.sheet.is_none());
            icon_button(name, picture, label, tip, colors)
                .debug_selector(move || format!("tool-{name}"))
                .when(name == "Preview", |tool| {
                    tool.aria_toggled(Toggled::from(is_on))
                })
                .when(is_on, |tool| tool.bg(fill).text_color(colors.text))
                .when(has_words, |tool| {
                    tool.w_auto()
                        .h(px(text::control()))
                        .px(px(6.0))
                        .gap(px(6.0))
                        .child(name)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    // The keys go on in the list.
                    window.focus(&this.focus, cx);
                    window.dispatch_action(action.boxed_clone(), cx);
                }))
        };
        let row = div()
            .id("tools")
            .role(Role::Toolbar)
            .aria_label("Tools")
            .flex()
            .flex_none()
            .items_start()
            .gap(px(4.0))
            .h(px(TOOLS + grown))
            // Lines the icons up with everything else.
            .px(px(EDGE))
            .when(can_change, |row| {
                let new = ["New Folder…", ""];
                let add = ["Add Files…", keys("⇧⌘A", "Ctrl+Shift+A")];
                row.child(tool("plus", "Add", add, Box::new(AddFiles)))
                    .child(tool("folder-plus", "New Folder", new, Box::new(NewFolder)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(1.0))
                            .h(px(16.0))
                            .mx(px(4.0))
                            .my(px(8.0 + grown / 2.0))
                            .bg(colors.line),
                    )
            });
        if selected == 0 {
            let test = ["Test Archive", keys("⌘T", "Ctrl+T")];
            return row
                .child(tool("shield", "Test", test, Box::new(TestArchive)))
                .child(tool(
                    "convert",
                    "Convert",
                    ["Convert…", ""],
                    Box::new(Convert),
                ));
        }
        let copy = ["Copy", keys("⌘C", "Ctrl+C")];
        row.when(selected == 1, |row| {
            let preview = ["Preview", "Space"];
            row.child(tool("eye", "Preview", preview, Box::new(super::Preview)))
        })
        .child(tool("copy", "Copy", copy, Box::new(Copy)))
        .when(can_change && selected == 1, |row| {
            row.child(tool(
                "pencil",
                "Rename",
                ["Rename…", "F2"],
                Box::new(RenameSelected),
            ))
        })
        .when(can_change, |row| {
            let delete = ["Delete…", keys("⌘⌫", "Del")];
            row.child(tool("trash", "Delete", delete, Box::new(DeleteSelected)))
        })
    }

    fn contents(
        &self,
        browser: &Browser,
        (width, reaches_right): (f32, bool),
        colors: Colors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let at_top = browser.folder.is_empty();
        let count = browser.rows.len();
        let is_search = !browser.query.trim().is_empty();
        let nothing = match is_search {
            true => "Nothing found",
            false => "This folder is empty",
        };
        // Larger names need more room, but not every name is long.
        let for_names = |others: f32| width - 2.0 * EDGE - text::fit(others, others);
        let room = Room {
            kind: for_names(KIND_WIDTH + SIZE_WIDTH + TIME_WIDTH) >= text::fit(356.0, 178.0),
            time: for_names(SIZE_WIDTH + TIME_WIDTH) >= text::fit(272.0, 136.0),
        };
        let list_width = width;
        // With very large text in a small window, the files matter more. The menu has the tools too.
        let others = text::bar() + TOOLS + text::fit(HEAD + 60.0, 3.0 * SMALL_LINE);
        let height = f32::from(frame::inside(window).height);
        let has_tools = height - others >= 3.0 * row_height();
        // The buttons of the window need some of the bar.
        let width = match reaches_right {
            true => width - f32::from(frame::all_taken(window, cx)),
            false => width,
        };

        let bar = self
            .bar(reaches_right, window, cx)
            .child(frame::on_bar(
                off_if(at_top, colors, |colors| {
                    let keys = Some(keys("⌘↑", "Alt+Up"));
                    icon_button("leave", "back", "Enclosing Folder", keys, colors)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.browse(
                        |b| {
                            b.leave();
                        },
                        window,
                        cx,
                    );
                })),
            ))
            .child(self.crumbs(browser, width, colors, cx))
            .child(
                frame::on_bar(div())
                    .key_context("Search")
                    .w(px(match width / text::factor() < 600.0 {
                        true => 140.0,
                        false => text::fit(200.0, 160.0),
                    }))
                    .flex_none()
                    .mr(px(4.0))
                    // Selecting text must not move the window.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.search.clone()),
            )
            .child(frame::on_bar(self.more_button(colors, cx)));

        let heads = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(text::fit(HEAD, SMALL_LINE)))
            // Lines up with the names in the rows.
            .pl(px(EDGE + 2.0))
            .pr(px(EDGE + 2.0))
            .bg(colors.list)
            .text_size(text::sized(SMALL))
            .text_color(colors.quiet)
            .child(head(Column::Name, "Name", browser.sort, colors, cx).flex_1())
            .when(room.kind, |heads| {
                heads.child(
                    head(Column::Kind, "Kind", browser.sort, colors, cx).w(px(column(KIND_WIDTH))),
                )
            })
            .child(head(Column::Size, "Size", browser.sort, colors, cx).w(px(column(SIZE_WIDTH))))
            .when(room.time, |heads| {
                heads.child(
                    head(Column::Modified, "Modified", browser.sort, colors, cx)
                        .w(px(column(TIME_WIDTH))),
                )
            });

        let list = div()
            .id("list")
            .role(Role::ListBox)
            .aria_label("Contents")
            .takes_several()
            .key_context("List")
            .track_focus(&self.focus)
            .tab_stop(true)
            .relative()
            .flex_1()
            .min_h_0()
            .bg(colors.list)
            .child(if count == 0 {
                empty(
                    if is_search { "search" } else { "folder-open" },
                    words("nothing", nothing).announced(),
                    colors,
                )
                .when(is_search, |place| {
                    place.child(
                        button("clear-search", "Clear Search", false, colors).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.end_search(window, cx);
                            }),
                        ),
                    )
                })
                .into_any_element()
            } else {
                let rows = uniform_list(
                    "rows",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let Some(browser) = &this.browser else {
                            return Vec::new();
                        };
                        let days = Days::now();
                        range
                            .filter_map(|i| Some((i, browser.rows.get(i)?)))
                            .map(|(i, row)| {
                                let state = State {
                                    is_selected: browser.is_selected(i),
                                    is_cut: this.is_cut(&browser.full_path(row)),
                                    // Only what is dragged is selected.
                                    is_target: row.kind == Kind::Folder
                                        && !browser.is_selected(i)
                                        && browser.archive.can_change(),
                                };
                                let into = state.is_target.then(|| browser.full_path(row));
                                let line = line(i, row, state, room, &days, colors)
                                    .aria_position_in_set(i + 1)
                                    .aria_size_of_set(count)
                                    // The list keeps the focus, and this is what is read.
                                    .when(browser.cursor() == Some(i), |line| {
                                        line.aria_active_descendant()
                                    })
                                    .on_click(cx.listener(move |this, event, window, cx| {
                                        this.clicked(i, event, window, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, event, window, cx| {
                                            this.clicked_right(i, event, window, cx);
                                        }),
                                    );
                                let line = match into {
                                    Some(folder) => line.on_drop(cx.listener(
                                        move |this, _: &Rows, window, cx| {
                                            this.dropped_into(&folder, window, cx);
                                        },
                                    )),
                                    None => line,
                                };
                                Self::draggable(line, i, cx)
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full();
                // From the right into a folder, from the left back out.
                let side = match browser.went_in {
                    Some(true) => 28.0,
                    Some(false) => -28.0,
                    None => 0.0,
                };
                let id = SharedString::from(format!("in {}", browser.folder));
                motion::slide(div().size_full().child(rows), id, side).into_any_element()
            })
            .children(self.scroll_mark(count, colors));

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .when(has_tools, |all| {
                all.child(self.tools(browser, list_width, colors, cx))
            })
            .child(heads)
            .child(list)
            .into_any_element()
    }

    pub fn open_menu(&mut self, menu: OpenMenu, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some(menu);
        self.menu_scroll.set_offset(Default::default());
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// What can be done with the archive or the selected items.
    fn menu(&self, colors: Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let kind = self.menu?;
        // Counts the lines in the order they are added.
        let lines = Cell::new(0);
        let (fill, on_fill) = colors.mark(colors.hover);
        let next = || &self.menu_lines[lines.replace(lines.get() + 1)];
        let item = |label: &'static str, keys: &'static str, action: Box<dyn Action>| {
            div()
                .id(label)
                .role(Role::MenuItem)
                .aria_label(label)
                .when(!keys.is_empty(), |line| line.aria_keyshortcuts(keys))
                .track_focus(next())
                .flex()
                .justify_between()
                .gap(px(24.0))
                .px(px(12.0))
                .h(px(text::fit(MENU_ROW, LINE)))
                .items_center()
                .rounded(px(CORNER))
                .hover(move |style| style.bg(fill).text_color(on_fill.text))
                .focus_visible(move |style| style.bg(fill).text_color(on_fill.text))
                .child(label)
                // In a contrast theme, they have the color of the label, also when it is marked.
                .child(
                    div()
                        .when(!colors.is_theme(), |keys| keys.text_color(colors.quiet))
                        .child(keys),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.menu = None;
                    window.focus(&this.focus, cx);
                    window.dispatch_action(action.boxed_clone(), cx);
                    cx.notify();
                }))
        };
        let menu = div()
            .id("menu-items")
            .role(Role::Menu)
            .aria_label("Menu")
            .key_context("Menu")
            .track_focus(&self.menu_focus)
            .occlude()
            .w(px(text::fit(280.0, 240.0)))
            .max_w(frame::inside(window).width - px(2.0 * EDGE))
            // Scrolls in a small window.
            .max_h(frame::inside(window).height - px(text::bar()))
            .overflow_y_scroll()
            .track_scroll(&self.menu_scroll)
            .p(px(4.0))
            .rounded(px(CARD_CORNER))
            .border_1()
            .border_color(colors.line)
            .bg(colors.raised)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        let can_change = self.can_change();
        let selected = self.browser.as_ref().map_or(0, Browser::selected);
        let only = self.browser.as_ref().and_then(Browser::only);
        let is_file = only.is_some_and(|row| row.kind == Kind::File);
        let hint = || scroll_hint(self.menu_scroll.clone(), true, colors);
        let changes = |menu: Stateful<Div>| {
            menu.when(can_change, |menu| {
                menu.child(item("New Folder…", "", Box::new(NewFolder)))
            })
            .when(can_change && selected == 1, |menu| {
                menu.child(item("Rename…", "F2", Box::new(RenameSelected)))
            })
            .when(can_change && selected > 0, |menu| {
                menu.child(item("Delete…", keys("⌘⌫", "Del"), Box::new(DeleteSelected)))
            })
        };
        if let OpenMenu::Items(position) = kind {
            let menu = menu
                .when(selected == 1, |menu| {
                    menu.child(item("Open", keys("⌘↓", "Enter"), Box::new(OpenSelected)))
                        .child(item("Preview", "Space", Box::new(super::Preview)))
                })
                .child(item("Extract", keys("⌘E", "Ctrl+E"), Box::new(Extract)))
                .child(item("Copy", keys("⌘C", "Ctrl+C"), Box::new(Copy)))
                .when(is_file, |menu| {
                    menu.child(item("Show Checksum", "", Box::new(ShowChecksum)))
                })
                .when(can_change, |menu| {
                    menu.child(item("Cut", keys("⌘X", "Ctrl+X"), Box::new(Cut)))
                        .child(item("Paste", keys("⌘V", "Ctrl+V"), Box::new(Paste)))
                });
            let menu = anchored()
                .position(position)
                .snap_to_window_with_margin(frame::margin(window))
                .child(motion::rise(
                    div().child(changes(menu)).child(hint()),
                    "menu-in",
                    -6.0,
                ));
            return Some(deferred(menu).into_any_element());
        }
        let is_open = self.browser.is_some();
        let has_old_names = self
            .browser
            .as_ref()
            .is_some_and(|b| b.archive.names.is_some());
        let can_mix = cx.can_select_mixed_files_and_dirs();
        let line = || {
            next();
            div()
                .h(px(1.0))
                .mx(px(12.0))
                .my(px(4.0))
                .flex_none()
                .bg(colors.line)
        };
        let menu = menu
            .child(item("Open Archive…", keys("⌘O", "Ctrl+O"), Box::new(Open)))
            .child(item(
                "Compress Files…",
                keys("⇧⌘N", "Ctrl+Shift+N"),
                Box::new(Compress),
            ))
            .when(!can_mix, |menu| {
                menu.child(item("Compress Folder…", "", Box::new(CompressFolder)))
            })
            .child(item(
                "New Window",
                keys("⌘N", "Ctrl+N"),
                Box::new(NewWindow),
            ))
            .child(line())
            .when(is_open, |menu| {
                menu.child(item(
                    "Extract To…",
                    keys("⇧⌘E", "Ctrl+Shift+E"),
                    Box::new(ExtractTo),
                ))
                .when(can_change, |menu| {
                    menu.child(item(
                        "Add Files…",
                        keys("⇧⌘A", "Ctrl+Shift+A"),
                        Box::new(AddFiles),
                    ))
                    .when(!can_mix, |menu| {
                        menu.child(item("Add Folder…", "", Box::new(AddFolder)))
                    })
                })
                .map(changes)
                .child(item(
                    "Test Archive",
                    keys("⌘T", "Ctrl+T"),
                    Box::new(TestArchive),
                ))
                .child(item("Show Checksum", "", Box::new(ShowChecksum)))
                .child(item("Convert…", "", Box::new(Convert)))
                .when(has_old_names, |menu| {
                    menu.child(item("Read File Names As…", "", Box::new(ReadNamesAs)))
                })
                .when(settings::get(cx).has_passwords, |menu| {
                    menu.child(item("Forget Saved Password", "", Box::new(ForgetPassword)))
                })
                .child(item(
                    "Select All",
                    keys("⌘A", "Ctrl+A"),
                    Box::new(SelectAll),
                ))
                .child(line())
            })
            .child(item(
                "Settings…",
                keys("⌘,", "Ctrl+,"),
                Box::new(OpenSettings),
            ))
            .when(!IS_MAC, |menu| {
                menu.child(item("Quit", "Ctrl+Q", Box::new(Quit)))
            });
        let menu = div()
            .absolute()
            .top(px(text::bar() - 6.0))
            .right(px(EDGE))
            .child(motion::rise(
                div().child(menu).child(hint()),
                "menu-in",
                -6.0,
            ));
        Some(deferred(menu).into_any_element())
    }

    /// Shows how far the list is scrolled. GPUI's lists have no scroll bar of their own.
    fn scroll_mark(&self, count: usize, colors: Colors) -> Option<Div> {
        let state = self.scroll.0.borrow();
        let shown = f32::from(state.base_handle.bounds().size.height);
        let all = count as f32 * row_height();
        if shown <= 0.0 || all <= shown {
            return None;
        }
        let height = (shown / all).max(0.06);
        let hidden = all - shown;
        let top = (-f32::from(state.base_handle.offset().y) / hidden).clamp(0.0, 1.0);
        Some(
            div()
                .absolute()
                .right(px(2.0))
                .top(relative(top * (1.0 - height)))
                .h(relative(height))
                .w(px(5.0))
                .rounded_full()
                .bg(colors.quiet.opacity(0.5)),
        )
    }

    fn clicked(
        &mut self,
        row: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let keys = event.modifiers();
        let how = if (cfg!(target_os = "macos") && keys.platform)
            || (cfg!(not(target_os = "macos")) && keys.control)
        {
            Pick::Toggle
        } else if keys.shift {
            Pick::Range
        } else {
            Pick::Only
        };
        self.browse(|browser| browser.pick(row, how), window, cx);
        if event.click_count() == 2 && how == Pick::Only {
            self.open_selected(window, cx);
        }
    }

    /// Opens a menu for the row, or for the whole selection if the row is part of it.
    fn clicked_right(
        &mut self,
        row: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.browse(
            |browser| {
                if !browser.is_selected(row) {
                    browser.pick(row, Pick::Only);
                }
            },
            window,
            cx,
        );
        // Otherwise the list, which was clicked, takes the focus from the menu.
        window.prevent_default();
        self.open_menu(OpenMenu::Items(event.position), window, cx);
    }

    /// What is shown, and the button that most people came for.
    fn action_bar(
        &self,
        browser: &Browser,
        width: f32,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = browser.selected();
        let size = |only_selected: bool| {
            let rows = browser.rows.iter().enumerate();
            let rows = rows.filter(|(i, _)| !only_selected || browser.is_selected(*i));
            printable_size(rows.fold(0, |sum, (_, r)| r.size.saturating_add(sum)))
        };
        let is_search = !browser.query.trim().is_empty();
        let (summary, extract) = match (selected, browser.rows.len()) {
            // Without a selection, it's never only what was found.
            (0, n) if is_search => (format!("{n} found"), "Extract Whole Archive"),
            (0, 1) => (format!("1 item, {}", size(false)), "Extract All"),
            (0, n) => (format!("{n} items, {}", size(false)), "Extract All"),
            (s, n) => (
                format!("{s} of {n} selected, {}", size(true)),
                "Extract Selected",
            ),
        };
        let archive = &browser.archive;
        let about = format!(
            "{} archive, {}",
            format_name(archive.format),
            printable_size(browser.on_disk)
        );
        let is_locked = archive.entries.iter().any(|entry| entry.locked);
        let to = self.where_to(archive);
        let place = file_name(&to);
        let in_words: Vec<_> = browser
            .makeup
            .iter()
            .map(|(family, share)| format!("{} {}", family_name(family), percent(*share)))
            .collect();
        // What the archive is made of, by size.
        let makeup = div()
            .id("makeup")
            .role(Role::Group)
            .aria_label(format!("Made of: {}", in_words.join(", ")))
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .child(motion::grow(
                div()
                    .flex()
                    .h(px(4.0))
                    .gap(px(2.0))
                    .children(browser.makeup.iter().map(|(family, share)| {
                        div()
                            .h_full()
                            .min_w(px(3.0))
                            .flex_basis(relative(*share))
                            .bg(colors.paint(family))
                    })),
                SharedString::from(archive.path.to_string_lossy().into_owned()),
            ));
        let legend = browser.makeup.iter().zip(in_words).take(3);
        let legend = legend.map(|((family, _), label)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.0))
                .child(div().size(px(8.0)).rounded_full().bg(colors.paint(family)))
                .child(label)
        });
        let room = width / text::factor();
        let summary = words("summary", summary)
            .debug_selector(|| "summary".into())
            .truncate()
            .font_weight(FontWeight::MEDIUM);
        let bar = div()
            .relative()
            .flex()
            .flex_none()
            .gap(px(8.0))
            .px(px(16.0))
            .child(makeup);
        // With large text, what is selected goes above the buttons, and has all the width.
        let is_narrow = room < 500.0;
        let bar = match is_narrow {
            true => bar.flex_col().pt(px(12.0)).pb(px(8.0)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(summary.min_w_0())
                    .when(room >= 400.0, |line| {
                        line.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(text::sized(SMALL))
                                .text_color(colors.quiet)
                                .when(is_locked, |about| {
                                    about.child(icon("lock", TINY_ICON, colors.quiet))
                                })
                                .child(words("about", about)),
                        )
                    }),
            ),
            false => bar
                .items_center()
                .h(px(text::fit(60.0, LINE + SMALL_LINE)))
                .pt(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(summary)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(text::sized(SMALL))
                                .text_color(colors.quiet)
                                .when(is_locked, |about| {
                                    about.child(icon("lock", TINY_ICON, colors.quiet))
                                })
                                .child(words("about", about).min_w_0().truncate())
                                .when(room >= 760.0, |about| {
                                    about.child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .gap(px(12.0))
                                            .ml(px(12.0))
                                            .children(legend),
                                    )
                                }),
                        ),
                ),
        };
        let buttons = div()
            .flex()
            // A long name of a folder gives way.
            .min_w_0()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .when(room >= 620.0, |bar| {
                bar.child(div().text_color(colors.quiet).child("Extract to"))
            })
            .child(
                folder_button("destination", "Extract to", &place, colors)
                    .debug_selector(|| "destination".into())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.change_destination(window, cx)),
                    ),
            )
            .child(
                button("extract", extract, true, colors)
                    .debug_selector(|| "extract".into())
                    .on_click(cx.listener(|this, _, window, cx| this.extract(None, window, cx))),
            );
        bar.child(buttons)
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::of(window);
        text::follow(cx);
        let width = f32::from(frame::inside(window).width);
        // Next to the list if there is room, otherwise over it.
        let is_beside = width / text::factor() >= ROOM_FOR_PREVIEW && self.preview_is_shown();
        let list_width = if is_beside { width * 0.55 } else { width };
        let main = match &self.browser {
            _ if self.quick => div().into_any_element(),
            Some(browser) => self.contents(browser, (list_width, !is_beside), colors, window, cx),
            None => self.start_screen(colors, window, cx),
        };
        let root = div().id("window").relative().size_full().flex().flex_col();
        // Without a list, something still has to receive the shortcuts.
        let root = match self.browser {
            Some(_) => root,
            None => root.track_focus(&self.focus),
        };
        let root = root
            .bg(colors.window)
            .when(self.quick, |root| root.justify_center())
            .text_color(colors.text)
            .text_size(text::sized(BODY))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_action(
                cx.listener(|this, _: &Confirm, window, cx| match this.sheet {
                    Some(_) => this.confirm(window, cx),
                    None => this.leave_search(window, cx),
                }),
            )
            .on_action(cx.listener(|this, _: &NextControl, window, cx| {
                this.next_control(Window::focus_next, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousControl, window, cx| {
                this.next_control(Window::focus_prev, window, cx);
            }))
            .when(self.sheet.is_none() && !self.quick, |root| {
                self.archive_commands(Self::commands(root, cx), cx)
            })
            // After a key press, GPUI ignores where the mouse is until it moves, and it doesn't
            // count dragged files as moving. Without this, dropping them would do nothing.
            .on_drag_move(
                cx.listener(|this, drag: &DragMoveEvent<ExternalPaths>, window, cx| {
                    this.read_incoming(cx);
                    if window.last_input_was_keyboard() {
                        let moved = PlatformInput::MouseMove(drag.event.clone());
                        window.defer(cx, |window, cx| {
                            window.dispatch_event(moved, cx);
                        });
                    }
                }),
            )
            .map(super::drag::follow_mouse)
            .on_drag_move(cx.listener(|this, drag: &DragMoveEvent<Rows>, window, cx| {
                this.drag_moved(drag.event.position, window, cx);
            }))
            .when(!self.quick, |root| {
                root.on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.dropped(paths.paths().to_vec(), window, cx);
                }))
                .when(
                    self.browser.is_some() && !self.is_dragging_out(),
                    |root| {
                        root.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(colors.drop))
                    },
                )
            })
            .child(
                div()
                    .relative()
                    .when(!self.quick, |main| main.flex_1())
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(main),
                    )
                    .children(self.preview_pane(
                        is_beside.then_some(width - list_width),
                        colors,
                        window,
                        cx,
                    )),
            )
            .children(self.job_list(colors, cx))
            .children(
                self.browser
                    .as_ref()
                    .map(|browser| self.action_bar(browser, width, colors, cx)),
            )
            .children(self.menu(colors, window, cx))
            .children(self.sheet(colors, window, cx));
        let height = if self.quick { CONTROL } else { text::bar() };
        frame::around(root, height, self.sheet.is_some(), colors, window, cx)
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.close(window, cx)))
    }
}

/// A share from 0 to 1.
fn percent(share: f32) -> String {
    match (share * 100.0).round() as u32 {
        0 => "under 1%".to_owned(),
        percent => format!("{percent}%"),
    }
}

/// The top of a column. A click sorts by it, a second click turns the order around.
fn head(
    column: Column,
    label: &'static str,
    sort: Sort,
    colors: Colors,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    let is_chosen = sort.by == column;
    let is_right = matches!(column, Column::Size | Column::Modified);
    let spoken = match (is_chosen, sort.down) {
        (true, false) => format!("{label}, sorted"),
        (true, true) => format!("{label}, sorted, reversed"),
        _ => format!("Sort by {}", label.to_lowercase()),
    };
    text_button(label, spoken, colors)
        .when(is_right, |head| head.justify_end())
        .when(is_chosen, |head| head.text_color(colors.text))
        .child(label)
        .children(is_chosen.then(|| {
            let picture = if sort.down { "down" } else { "up" };
            icon(picture, TINY_ICON, colors.text)
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.browse(
                |browser| {
                    let sort = browser.sort;
                    browser.sort_by(Sort {
                        by: column,
                        down: sort.by == column && !sort.down,
                    });
                },
                window,
                cx,
            );
        }))
}

/// Which columns fit.
#[derive(Clone, Copy)]
struct Room {
    kind: bool,
    time: bool,
}

/// Today and yesterday, to say so instead of a date.
struct Days {
    today: Option<LocalTime>,
    yesterday: Option<LocalTime>,
}

impl Days {
    fn now() -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |time| time.as_secs() as i64);
        Self {
            today: local_time(now),
            yesterday: local_time(now - 86_400),
        }
    }

    fn describe(&self, time: LocalTime) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let is = |day: &Option<LocalTime>| {
            day.as_ref()
                .is_some_and(|d| (d.year, d.month, d.day) == (time.year, time.month, time.day))
        };
        let day = if is(&self.today) {
            "Today".to_owned()
        } else if is(&self.yesterday) {
            "Yesterday".to_owned()
        } else {
            let month = usize::from(time.month).checked_sub(1);
            let month = month.and_then(|month| MONTHS.get(month)).unwrap_or(&"?");
            format!("{} {month} {}", time.day, time.year)
        };
        format!("{day}, {:02}:{:02}", time.hour, time.minute)
    }
}

#[derive(Clone, Copy)]
struct State {
    is_selected: bool,
    /// Pasting would move it.
    is_cut: bool,
    /// Whether dragged items can be dropped on it.
    is_target: bool,
}

fn line(
    index: usize,
    row: &Row,
    state: State,
    room: Room,
    days: &Days,
    colors: Colors,
) -> Stateful<Div> {
    let spoken = match row.kind {
        Kind::Folder => "folder",
        Kind::File => "file",
        Kind::Link => "link",
    };
    // What lies on the row.
    let on_row = match state.is_selected {
        true => colors.on_selected(),
        false => colors,
    };
    let (picture, color) = on_row.face(row.kind, row.ending());
    let modified = row.modified.and_then(local_time);
    let name = printable(row.name());
    let place = printable(row.place()).replace('/', " › ");
    let size = printable_size(row.size);
    let modified = modified.map(|time| days.describe(time));
    div()
        .id(index)
        .group("row")
        .role(Role::ListBoxOption)
        .aria_label(format!(
            "{name}{}, {spoken}, {size}{}",
            match place.is_empty() {
                true => String::new(),
                false => format!(" in {place}"),
            },
            if state.is_cut { ", cut" } else { "" },
        ))
        .when_some(modified.clone(), |line, modified| {
            line.aria_description(format!("Modified {modified}"))
        })
        .aria_selected(state.is_selected)
        .w_full()
        .h(px(row_height()))
        .px(px(EDGE))
        .py(px(1.0))
        .child(
            div()
                .flex()
                .items_center()
                .size_full()
                .pl(px(8.0))
                .pr(px(2.0))
                .rounded(px(CORNER))
                .when(state.is_cut, |line| line.opacity(0.5))
                .when(state.is_target, |line| {
                    line.group_drag_over::<Rows>("row", move |style| style.bg(colors.drop))
                })
                .map(|line| match state.is_selected {
                    true => line.bg(colors.selected).text_color(on_row.text),
                    false => {
                        line.group_hover("row", move |style| style.bg(colors.control.opacity(0.5)))
                    }
                })
                .child(tile(picture, color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .ml(px(8.0))
                        .flex()
                        .items_baseline()
                        .gap(px(8.0))
                        .child(div().min_w_0().truncate().child(name))
                        .when(!place.is_empty(), |line| {
                            line.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(text::sized(SMALL))
                                    .text_color(on_row.quiet)
                                    .child(place),
                            )
                        }),
                )
                .when(room.kind, |line| {
                    line.child(cell(KIND_WIDTH, row.kind_name(), on_row).text_left())
                })
                .child(cell(SIZE_WIDTH, size, on_row))
                .when(room.time, |line| {
                    line.child(cell(TIME_WIDTH, modified.unwrap_or_default(), on_row))
                }),
        )
}

fn cell(width: f32, text: String, colors: Colors) -> Div {
    div()
        .w(px(column(width)))
        .px(px(6.0))
        .flex_none()
        .text_right()
        .text_size(text::sized(SMALL))
        .text_color(colors.quiet)
        .whitespace_nowrap()
        .child(text)
}

/// A button that says which folder is used, and changes it.
pub fn folder_button(id: &'static str, what: &str, place: &str, colors: Colors) -> Stateful<Div> {
    button(id, "", false, colors)
        .aria_label(format!("{what} {place}. Change folder"))
        .flex_shrink_1()
        .min_w(px(90.0))
        .max_w(px(text::fit(230.0, 180.0)))
        .gap(px(8.0))
        .child(icon("folder", ICON, colors.face(Kind::Folder, "").1))
        .child(div().min_w_0().truncate().child(place.to_owned()))
        .child(icon("down", ICON, colors.quiet))
}

/// Asks for files and folders together where the system can. Elsewhere it is one or the other.
pub fn some_items(prompt: &'static str, folders: bool, cx: &gpui::App) -> PathPromptOptions {
    let can_mix = cx.can_select_mixed_files_and_dirs();
    PathPromptOptions {
        files: can_mix || !folders,
        directories: can_mix || folders,
        multiple: true,
        prompt: Some(prompt.into()),
    }
}

pub fn one_folder(prompt: &'static str) -> PathPromptOptions {
    PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    }
}

fn forget_recent(path: &Path, cx: &mut gpui::App) {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    settings::change(cx, |settings| {
        settings.recent.retain(|known| *known != path)
    });
}

/// With `~` for the home folder.
fn short_path(path: &Path) -> String {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    let inside = home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned));
    let text = match inside {
        Some(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Some(inside) => format!("~/{}", inside.display()),
        None => path.display().to_string(),
    };
    printable(&text)
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::Zip => "ZIP",
        Format::SevenZip => "7z",
        Format::Rar => "RAR",
        Format::Tar(None) => "TAR",
        Format::Tar(Some(Packing::Gz)) => "TAR.GZ",
        Format::Tar(Some(Packing::Bz2)) => "TAR.BZ2",
        Format::Tar(Some(Packing::Xz)) => "TAR.XZ",
        Format::Tar(Some(Packing::Zst)) => "TAR.ZST",
        Format::Packed(Packing::Gz) => "GZ",
        Format::Packed(Packing::Bz2) => "BZ2",
        Format::Packed(Packing::Xz) => "XZ",
        Format::Packed(Packing::Zst) => "ZST",
        Format::Iso => "ISO",
        Format::Cab => "CAB",
        Format::Deb => "DEB",
        Format::Rpm => "RPM",
    }
}

pub fn finished(extracted: Extracted) -> Finished {
    Finished {
        what: format!("Extracted “{}”", file_name(&extracted.path)),
        path: extracted.path,
        notes: extracted.notes,
        is_problem: false,
    }
}

pub fn made(created: Created) -> Finished {
    let parts = all_parts(&created.path);
    let size = |part: &PathBuf| std::fs::metadata(part).map_or(0, |m| m.len());
    let size = printable_size(parts.iter().map(size).sum());
    let name = file_name(&created.path);
    Finished {
        what: match parts.len() {
            0 | 1 => format!("Created “{name}”, {size}"),
            n => format!("Created “{name}” and the parts after it, {n} files, {size}"),
        },
        path: created.path,
        notes: created.notes,
        is_problem: false,
    }
}

pub fn options(settings: &Settings, password: Option<Password>) -> Options {
    Options {
        format: settings.format,
        level: settings.level,
        hide_names: settings.hide_names && password.is_some(),
        password,
        leave_out: settings.left_out(),
        if_exists: IfExists::Number,
        split: settings.split,
    }
}

pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    printable(&name.to_string_lossy())
}

/// Office documents are ZIP files too, but whoever drops one wants to compress it.
fn has_archive_name(path: &Path) -> bool {
    const NAMES: [&str; 24] = [
        "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "tbz", "tbz2", "xz", "txz", "zst", "tzst",
        "iso", "cab", "deb", "rpm", "jar", "cbz", "cbr", "cb7", "ipa", "apk", "001",
    ];
    let Some(ending) = path.extension().and_then(|ending| ending.to_str()) else {
        return false;
    };
    let ending = ending.to_lowercase();
    // `.z01`, `.r00`, `.002`: parts of a split archive.
    let is_part = ending.len() == 3
        && ending.starts_with(['z', 'r', '0'])
        && ending[1..].bytes().all(|b| b.is_ascii_digit());
    is_part || NAMES.contains(&ending.as_str())
}
