//! The sheets that lie over the window and ask something.

use std::path::{Path, PathBuf};

use boomzip::{
    Archive, Change, Existing, Level, MakeFormat, Password, Progress, printable, suggested_name,
};
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, Focusable, Pixels, Role,
    ScrollHandle, SharedString, Stateful, Toggled, Window, canvas, deferred, div, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, size,
};

use super::change::renaming;
use super::edits::After;
use super::field::{Edited, Field};
use super::frame;
use super::look::{
    CARD_CORNER, CONTROL, Colors, ICON, INNER_CORNER, MARK_CORNER, SMALL, TINY_ICON, TITLE, button,
    choices, icon, icon_button, text_button, tip,
};
use super::passwords::KEEP;
use super::settings::{self, Settings};
use super::view::{Shell, file_name, folder_button, one_folder, words};

/// What the user answered when some work couldn't go on without asking.
pub enum Answer {
    Password(Password),
    /// The archive may use as much memory as the computer has.
    MoreMemory,
    /// What to do with something that is where the result should go.
    Existing(Existing),
}

impl Answer {
    /// Tells an open archive.
    pub fn tell(self, archive: &Archive) {
        match self {
            Self::Password(password) => archive.unlock(password),
            Self::MoreMemory => archive.allow_memory(),
            Self::Existing(_) => {}
        }
    }
}

/// All answers so far, for work that starts with opening the archive.
#[derive(Clone)]
pub struct Answers {
    password: Option<Password>,
    more_memory: bool,
    pub existing: Existing,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            password: None,
            more_memory: false,
            existing: Existing::Fail,
        }
    }
}

impl Answers {
    pub fn with(mut self, answer: Answer) -> Self {
        match answer {
            Answer::Password(password) => self.password = Some(password),
            Answer::MoreMemory => self.more_memory = true,
            Answer::Existing(existing) => self.existing = existing,
        }
        self
    }

    pub fn open(&self, path: &Path, progress: &Progress) -> boomzip::Result<Archive> {
        if self.more_memory {
            progress.allow_memory();
        }
        Archive::open(path, self.password.as_ref(), progress)
    }
}

/// Does the work again, now with an answer.
pub type Retry = Box<dyn FnOnce(&mut Shell, Answer, &mut Window, &mut Context<Shell>)>;

pub enum Sheet {
    Password {
        field: Entity<Field>,
        /// The archive.
        path: PathBuf,
        /// The last password didn't work.
        wrong: bool,
        /// Keep the password for next time.
        keep: bool,
        retry: Retry,
    },
    Compress {
        inputs: Vec<PathBuf>,
        /// GZ and the like are offered only then.
        is_one_file: bool,
        settings: Settings,
        /// The password.
        field: Entity<Field>,
        /// The name of the new archive, without the ending.
        name: Entity<Field>,
        /// Where to save it.
        folder: PathBuf,
        /// Shows the options that few people need.
        more: bool,
        problem: Option<&'static str>,
    },
    /// The archive needs a lot of memory.
    Memory { path: PathBuf, retry: Retry },
    /// Something is where the result should go.
    Exists { there: PathBuf, retry: Retry },
    /// The path of a program in the shown archive that should be opened.
    Program { path: String },
    /// Files were dropped on an archive that can be changed.
    Add { inputs: Vec<PathBuf> },
    /// Files in the shown archive that were changed in other apps.
    Update { files: Vec<String>, after: After },
    /// Paths in the shown archive.
    Delete { paths: Vec<String> },
    Rename {
        path: String,
        field: Entity<Field>,
        problem: Option<String>,
    },
}

impl Sheet {
    fn field(&self) -> Option<&Entity<Field>> {
        match self {
            Sheet::Password { field, .. }
            | Sheet::Compress { field, .. }
            | Sheet::Rename { field, .. } => Some(field),
            _ => None,
        }
    }
}

/// The first choice. TAR and single files can be compressed in several ways, which is the second.
pub const KINDS: [(MakeFormat, &str); 3] = [
    (MakeFormat::Zip, "ZIP"),
    (MakeFormat::SevenZip, "7z"),
    (MakeFormat::TarGz, "TAR"),
];

pub const TARS: [(MakeFormat, &str); 5] = [
    (MakeFormat::TarGz, "GZ"),
    (MakeFormat::TarXz, "XZ"),
    (MakeFormat::TarZst, "ZST"),
    (MakeFormat::TarBz2, "BZ2"),
    (MakeFormat::Tar, "None"),
];

const SINGLES: [(MakeFormat, &str); 4] = [
    (MakeFormat::Gz, "GZ"),
    (MakeFormat::Xz, "XZ"),
    (MakeFormat::Zst, "ZST"),
    (MakeFormat::Bz2, "BZ2"),
];

/// The first choice that a format belongs to.
pub fn kind(format: MakeFormat) -> MakeFormat {
    match format {
        MakeFormat::Zip | MakeFormat::SevenZip => format,
        single if single.is_single() => MakeFormat::Gz,
        _ => MakeFormat::TarGz,
    }
}

pub fn about(format: MakeFormat) -> &'static str {
    match format {
        MakeFormat::Zip => "Opens on every computer without extra software.",
        MakeFormat::SevenZip => {
            "Usually the smallest. Some computers need extra software to open it."
        }
        MakeFormat::TarGz => "The usual choice for macOS and Linux.",
        MakeFormat::TarXz => "Smaller than GZ, but slower to make.",
        MakeFormat::TarZst => "The fastest to make. Some computers need extra software to open it.",
        MakeFormat::TarBz2 => "For older software that asks for it. XZ is smaller.",
        MakeFormat::Tar => "Puts everything into one file without making it smaller.",
        MakeFormat::Gz | MakeFormat::Xz | MakeFormat::Zst | MakeFormat::Bz2 => {
            "Only what is in the file. Permissions and tags are not kept."
        }
    }
}

pub const LEVELS: [(Level, &str); 3] = [
    (Level::Fast, "Fast"),
    (Level::Normal, "Normal"),
    (Level::Best, "Smallest"),
];

/// Common limits: e-mail, chat, and disks that hold no larger files.
const PARTS: [(Option<u64>, &str); 5] = [
    (None, "Don’t split"),
    (Some(25_000_000), "25 MB"),
    (Some(100_000_000), "100 MB"),
    (Some(1_000_000_000), "1 GB"),
    (Some(4_000_000_000), "4 GB"),
];

impl Shell {
    pub fn ask_password(
        &mut self,
        path: PathBuf,
        wrong: bool,
        keep: bool,
        retry: Retry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| Field::new("Password", true, cx));
        self.show_sheet(
            Sheet::Password {
                field,
                path,
                wrong,
                keep,
                retry,
            },
            window,
            cx,
        );
    }

    /// Asks how to compress, starting with the choices from last time.
    pub fn ask_how(&mut self, inputs: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if inputs.is_empty() {
            return;
        }
        let field = cx.new(|cx| {
            let mut field = Field::new("Password (optional)", true, cx);
            field.placeholder = "Optional".into();
            field
        });
        let settings = settings::get(cx);
        let folder = inputs[0].parent().unwrap_or(Path::new("/")).to_owned();
        let suggested = suggested_name(&inputs, settings.format);
        let stem = suggested.trim_end_matches(settings.format.ending());
        let is_one_file = matches!(&inputs[..], [only] if only.symlink_metadata().is_ok_and(|meta| meta.is_file()));
        let name = cx.new(|cx| {
            let mut field = Field::new("Name", false, cx);
            field.set(printable(stem), 0);
            field
        });
        cx.subscribe(&name, |this, _, _: &Edited, cx| {
            if let Some(Sheet::Compress { problem, .. }) = &mut this.sheet {
                *problem = None;
            }
            cx.notify();
        })
        .detach();
        // Nothing that is on should be out of sight.
        let more = settings.level != Level::Normal || settings.skip_junk;
        self.show_sheet(
            Sheet::Compress {
                inputs,
                is_one_file,
                settings,
                field,
                name,
                folder,
                more,
                problem: None,
            },
            window,
            cx,
        );
    }

    /// Files were dropped on the shown archive. They may be meant for it, or for a new one.
    pub fn ask_where(&mut self, inputs: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_sheet(Sheet::Add { inputs }, window, cx);
    }

    /// Asks what an archive needs that some work couldn't go on without.
    pub fn ask_memory(
        &mut self,
        path: PathBuf,
        retry: Retry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_sheet(Sheet::Memory { path, retry }, window, cx);
    }

    pub fn ask_existing(
        &mut self,
        there: PathBuf,
        retry: Retry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_sheet(Sheet::Exists { there, retry }, window, cx);
    }

    pub fn ask_program(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_sheet(Sheet::Program { path }, window, cx);
    }

    pub fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.browser.as_ref().map(|b| b.selected_paths());
        if let Some(paths) = paths.filter(|paths| !paths.is_empty()) {
            self.show_sheet(Sheet::Delete { paths }, window, cx);
        }
    }

    pub fn ask_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let Some(row) = browser.only() else { return };
        let name = row.name().to_owned();
        let path = browser.full_path(row);
        // Most people want to keep the ending.
        let stem = match name.rfind('.') {
            Some(dot @ 1..) if row.kind == boomzip::Kind::File => dot,
            _ => name.len(),
        };
        let field = cx.new(|cx| {
            let mut field = Field::new("Name", false, cx);
            field.set(name, stem);
            field
        });
        let problem = None;
        self.show_sheet(
            Sheet::Rename {
                path,
                field,
                problem,
            },
            window,
            cx,
        );
    }

    fn focus_sheet(&self, sheet: &Sheet, window: &mut Window, cx: &mut Context<Self>) {
        self.sheet_scroll.set_offset(Default::default());
        match sheet {
            Sheet::Password { field, .. } | Sheet::Rename { field, .. } => {
                window.focus(&field.focus_handle(cx), cx);
            }
            // Return does it at once.
            _ => window.focus(&self.confirm, cx),
        }
    }

    fn show_sheet(&mut self, sheet: Sheet, window: &mut Window, cx: &mut Context<Self>) {
        // What the sheet says depends on whether there is a password.
        if let Some(field) = sheet.field() {
            cx.subscribe(field, |_, _, _: &Edited, cx| cx.notify())
                .detach();
        }
        cx.notify();
        if self.sheet.is_some() {
            return self.later.push_back(sheet);
        }
        self.menu = None;
        self.focus_sheet(&sheet, window, cx);
        self.sheet = Some(sheet);
    }

    /// The same, but it doesn't wait for the one that is shown.
    pub fn show_sheet_first(&mut self, sheet: Sheet, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(before) = self.sheet.take() {
            self.later.push_front(before);
        }
        self.show_sheet(sheet, window, cx);
    }

    pub fn close_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Sheet> {
        let sheet = self.sheet.take()?;
        window.focus(&self.focus, cx);
        self.sheet = self.later.pop_front();
        if let Some(next) = &self.sheet {
            self.focus_sheet(next, window, cx);
        }
        cx.notify();
        Some(sheet)
    }

    /// The main button of the sheet.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_empty = |field: &Entity<Field>| field.read(cx).text().is_empty();
        if matches!(&self.sheet, Some(Sheet::Password { field, .. }) if is_empty(field)) {
            return;
        }
        if let Some(Sheet::Compress {
            inputs,
            settings,
            name,
            problem,
            ..
        }) = &mut self.sheet
            && !(settings.separate && inputs.len() > 1)
        {
            *problem = name_problem(name.read(cx).text());
            if problem.is_some() {
                return cx.notify();
            }
        }
        // A name that can't be used is not worth starting over.
        let archive = self.browser.as_ref().map(|browser| browser.archive.clone());
        if let (
            Some(Sheet::Rename {
                path,
                field,
                problem,
            }),
            Some(archive),
        ) = (&mut self.sheet, archive)
        {
            *problem = renaming(&archive, path, field.read(cx).text()).err();
            if problem.is_some() {
                return cx.notify();
            }
        }
        match self.close_sheet(window, cx) {
            Some(Sheet::Password {
                field,
                path,
                keep,
                retry,
                ..
            }) => {
                let text = field.read(cx).text().to_owned();
                self.to_keep = keep.then(|| (path, text.clone()));
                retry(self, Answer::Password(Password::new(text)), window, cx);
            }
            Some(Sheet::Memory { retry, .. }) => retry(self, Answer::MoreMemory, window, cx),
            Some(Sheet::Exists { retry, .. }) => {
                retry(self, Answer::Existing(Existing::KeepBoth), window, cx);
            }
            Some(Sheet::Program { path }) => self.open_program(path, window, cx),
            Some(Sheet::Add { inputs }) => self.add(inputs, window, cx),
            Some(Sheet::Update { after, .. }) => self.save_edits(after, window, cx),
            Some(Sheet::Delete { paths }) => {
                let what = match paths.as_slice() {
                    [one] => format!("Deleting “{}”", last_name(one)),
                    many => format!("Deleting {} items", many.len()),
                };
                self.change(what, Change::Delete(paths), window, cx);
            }
            Some(Sheet::Rename { path, field, .. }) => {
                let name = field.read(cx).text().to_owned();
                if name != last_name(&path) {
                    let what = format!("Renaming “{}”", last_name(&path));
                    self.change(what, Change::Rename { path, name }, window, cx);
                }
            }
            Some(Sheet::Compress {
                inputs,
                settings,
                field,
                name,
                folder,
                ..
            }) => {
                let name = with_ending(name.read(cx).text(), settings.format);
                let password = field.read(cx).text();
                let password = (settings.format.can_have_password() && !password.is_empty())
                    .then(|| Password::new(password));
                settings::change(cx, |kept| {
                    if !settings.format.is_single() {
                        kept.format = settings.format;
                    }
                    kept.level = settings.level;
                    kept.hide_names = settings.hide_names;
                    kept.skip_junk = settings.skip_junk;
                });
                self.compress(inputs, &settings, (folder, name), password, window, cx);
            }
            None => {}
        }
    }

    /// Asks where to save the new archive. The sheet stays open.
    fn ask_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(one_folder("Choose"));
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, _, cx| match answer {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => {
                    if let Some(Sheet::Compress { folder, .. }) = &mut this.sheet {
                        *folder = paths.remove(0);
                        cx.notify();
                    }
                }
                Ok(Err(error)) => this.fail(error.to_string(), cx),
                _ => {}
            });
        })
        .detach();
    }

    fn choose(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        if let Some(Sheet::Compress { settings, .. }) = &mut self.sheet {
            change(settings);
        }
        cx.notify();
    }

    pub fn sheet(
        &self,
        colors: Colors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let sheet = self.sheet.as_ref()?;
        let (title, content, confirm) = match sheet {
            Sheet::Password {
                field,
                path,
                wrong,
                keep,
                ..
            } => (
                format!("“{}” needs a password", short(file_name(path))),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(password_row(field, colors, cx))
                    .children(wrong.then(|| {
                        words("wrong", "That password didn’t work. Try again.")
                            .role(Role::Alert)
                            .text_color(colors.error)
                    }))
                    .child(
                        check(KEEP, *keep, colors).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(Sheet::Password { keep, .. }) = &mut this.sheet {
                                *keep = !*keep;
                            }
                            cx.notify();
                        })),
                    ),
                "Open",
            ),
            Sheet::Memory { path, .. } => (
                format!("“{}” needs a lot of memory", short(file_name(path))),
                div().child(words(
                    "memory",
                    "Opening it takes more than 1 GB. Other apps may get slow until it is done.",
                )),
                "Open Anyway",
            ),
            Sheet::Exists { there, .. } => (
                format!("“{}” already exists", short(file_name(there))),
                div().child(words(
                    "exists",
                    if cfg!(windows) {
                        "Keep both, or move the old one to the Recycle Bin?"
                    } else {
                        "Keep both, or move the old one to the trash?"
                    },
                )),
                "Keep Both",
            ),
            Sheet::Program { path } => (
                format!("Open the program “{}”?", short(printable(last_name(path)))),
                div().child(words(
                    "program",
                    "Programs can harm your computer. Open it only if you trust where the archive \
                     came from. If it needs other files from the archive, extract everything first.",
                )),
                "Open",
            ),
            Sheet::Add { inputs } => (
                match inputs.as_slice() {
                    [one] => format!("Add “{}” to this archive?", short(file_name(one))),
                    many => format!("Add {} items to this archive?", many.len()),
                },
                div().child(words("add-where", self.where_to_add())),
                "Add",
            ),
            Sheet::Update { files, .. } => (
                match files.as_slice() {
                    [one] => format!("Update “{}” in this archive?", short(printable(last_name(one)))),
                    many => format!("Update {} files in this archive?", many.len()),
                },
                div().child(words(
                    "update-what",
                    match files.as_slice() {
                        [_] => "It was changed in another app. Without updating, the change is lost.",
                        _ => "They were changed in other apps. Without updating, the changes are lost.",
                    },
                )),
                "Update",
            ),
            Sheet::Delete { paths } => (
                match paths.as_slice() {
                    [one] => format!("Delete “{}” from this archive?", short(printable(last_name(one)))),
                    many => format!("Delete {} items from this archive?", many.len()),
                },
                div().child(words("delete-what", "This can’t be undone.")),
                "Delete",
            ),
            Sheet::Rename {
                path,
                field,
                problem,
            } => (
                format!("Rename “{}”", short(printable(last_name(path)))),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(field.clone())
                    .children(problem.as_ref().map(|problem| {
                        words("name-problem", printable(problem))
                            .role(Role::Alert)
                            .text_color(colors.error)
                    })),
                "Rename",
            ),
            Sheet::Compress { inputs, .. } => (
                match inputs.as_slice() {
                    [one] => format!("Compress “{}”", short(file_name(one))),
                    many => format!("Compress {} items", many.len()),
                },
                div()
                    .flex() // The first and last row's space is part of the space around them.
                    .my(-ROW_SPACE)
                    .flex_col()
                    .children(
                        self.compress_options(sheet, colors, cx)
                            .into_iter()
                            .zip(&self.sheet_rows)
                            .map(|(row, focus)| {
                                div()
                                    .flex_none()
                                    .py(ROW_SPACE)
                                    .track_focus(focus)
                                    .child(row)
                            }),
                    ),
                "Compress",
            ),
        };
        let main = match sheet {
            Sheet::Delete { .. } => colors.with_main(colors.danger),
            _ => colors,
        };
        // Return opened this question, and pressing it twice must not start a program.
        let is_risky = matches!(sheet, Sheet::Program { .. });
        let card = div()
            .id("sheet")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .key_context("Sheet")
            .track_focus(&self.sheet_focus)
            .occlude()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w(px(460.0))
            .max_h_full()
            .p(px(20.0))
            .rounded(px(CARD_CORNER))
            .border_1()
            .border_color(colors.line)
            .bg(colors.raised)
            .shadow_xl()
            .child(
                words("sheet-title", title)
                    .role(Role::Heading)
                    .text_size(px(TITLE))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .flex_none(),
            )
            .child(
                // Scrolls in a small window.
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(
                        content
                            .id("sheet-content")
                            // Room for the ring around what has the focus.
                            .mx(-RING)
                            .px(RING)
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.sheet_scroll),
                    )
                    .child(scroll_hint(self.sheet_scroll.clone(), false, colors)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .gap(px(8.0))
                    .when(matches!(sheet, Sheet::Add { .. }), |buttons| {
                        buttons
                            .child(button("sheet-new", "New Archive…", false, colors).on_click(
                                cx.listener(|this, _, window, cx| {
                                    if let Some(Sheet::Add { inputs }) =
                                        this.close_sheet(window, cx)
                                    {
                                        this.ask_how(inputs, window, cx);
                                    }
                                }),
                            ))
                            .child(div().flex_1())
                    })
                    .when(matches!(sheet, Sheet::Exists { .. }), |buttons| {
                        buttons
                            .child(button("sheet-replace", "Replace", false, colors).on_click(
                                cx.listener(|this, _, window, cx| {
                                    if let Some(Sheet::Exists { retry, .. }) =
                                        this.close_sheet(window, cx)
                                    {
                                        let replace = Existing::Replace(super::trash::trash);
                                        retry(this, Answer::Existing(replace), window, cx);
                                    }
                                }),
                            ))
                            .child(div().flex_1())
                    })
                    .when(matches!(sheet, Sheet::Update { .. }), |buttons| {
                        buttons
                            .child(
                                button("sheet-refuse", "Don’t Update", false, colors).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        if let Some(Sheet::Update { after, .. }) =
                                            this.close_sheet(window, cx)
                                        {
                                            this.refuse_edits(after, window, cx);
                                        }
                                    }),
                                ),
                            )
                            .child(div().flex_1())
                    })
                    .child(
                        button("sheet-cancel", "Cancel", is_risky, colors)
                            .when(is_risky, |cancel| cancel.track_focus(&self.confirm))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_sheet(window, cx);
                                this.close_if_done(window, cx);
                            })),
                    )
                    .child(
                        button("sheet-confirm", confirm, !is_risky, main)
                            .when(!is_risky, |main| main.track_focus(&self.confirm))
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            );
        // Covers the window, so that nothing behind the sheet reacts.
        let cover = frame::round(div(), window)
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            // Not over the buttons of the window.
            .map(|cover| match self.quick {
                false if frame::has_bar(window) => cover.pt(px(frame::COVERED)),
                true if frame::has_bar(window) && !cfg!(target_os = "macos") => {
                    cover.pt(px(CONTROL))
                }
                _ => cover,
            })
            .bg(gpui::black().opacity(0.4))
            .child(super::motion::rise(card, "sheet-in", 16.0));
        Some(deferred(super::motion::fade(cover, "cover-in")).into_any_element())
    }
}

/// A long name without its middle, so that a question is never cut off before its end.
fn short(name: String) -> String {
    const START: usize = 24;
    const END: usize = 14;
    let count = name.chars().count();
    if count <= START + END + 1 {
        return name;
    }
    let start = name.chars().take(START);
    let end = name.chars().skip(count - END);
    start.chain(['…']).chain(end).collect()
}

#[test]
fn long_names_keep_their_start_and_end() {
    assert_eq!(short("a.zip".into()), "a.zip");
    assert_eq!(short("é".repeat(39)), "é".repeat(39));
    let long = short(format!("{}-2026.zip", "é".repeat(200)));
    assert_eq!(long.chars().count(), 39);
    assert!(long.starts_with('é') && long.contains('…') && long.ends_with("-2026.zip"));
}

/// The name in a path from an archive.
fn last_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Why a new archive can't have this name, if it can't.
fn name_problem(name: &str) -> Option<&'static str> {
    const NOT_ON_WINDOWS: [char; 8] = ['\\', ':', '*', '?', '"', '<', '>', '|'];
    if name.trim().is_empty() {
        Some("The archive needs a name.")
    } else if name.contains('/') || name.contains(char::is_control) {
        Some("The name can’t contain slashes.")
    } else if cfg!(windows) && name.contains(NOT_ON_WINDOWS) {
        Some("The name can’t contain \\ : * ? \" < > or |.")
    } else {
        None
    }
}

/// Some people type the ending as well.
fn with_ending(name: &str, format: MakeFormat) -> String {
    let name = name.trim();
    if MakeFormat::from_name(name) == Some(format) || name.to_lowercase().ends_with(format.ending())
    {
        return name.to_owned();
    }
    format!("{name}{}", format.ending())
}

impl Shell {
    /// One element for each row.
    fn compress_options(
        &self,
        sheet: &Sheet,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Sheet::Compress {
            inputs,
            is_one_file,
            settings,
            field,
            name,
            folder,
            more,
            problem,
        } = sheet
        else {
            return Vec::new();
        };
        let format = settings.format;
        let has_password = !field.read(cx).text().is_empty();
        // With a password, the warning below says the opposite.
        let about = (!(format == MakeFormat::Zip && has_password)).then(|| about(format));
        let choose_kind = |this: &mut Self, to: MakeFormat, cx: &mut Context<Self>| {
            this.choose(
                |s| {
                    // Choosing TAR again doesn't change how it is compressed.
                    if kind(s.format) != to {
                        s.format = to;
                    }
                },
                cx,
            );
        };
        let choose = |this: &mut Self, format, cx: &mut Context<Self>| {
            this.choose(|s| s.format = format, cx);
        };
        let formats = if *is_one_file {
            let [zip, seven, tar] = KINDS;
            let all = [zip, seven, tar, (MakeFormat::Gz, "Single file")];
            choices("Format", all, kind(format), choose_kind, colors, cx)
        } else {
            choices("Format", KINDS, kind(format), choose_kind, colors, cx)
        };
        const PACKING: &str = "Compress with";
        let packing = match kind(format) {
            MakeFormat::TarGz => Some(choices(PACKING, TARS, format, choose, colors, cx)),
            MakeFormat::Gz => Some(choices(PACKING, SINGLES, format, choose, colors, cx)),
            _ => None,
        };
        let warning = match format {
            MakeFormat::Zip if has_password => Some(
                "File names stay visible. Use 7z to hide them. Archive Utility on macOS and \
                 Explorer on Windows may not be able to open this file.",
            ),
            MakeFormat::SevenZip if has_password && !settings.hide_names => {
                Some("File names stay visible.")
            }
            _ => None,
        };
        let is_separate = settings.separate && inputs.len() > 1;
        let place = file_name(folder);
        let folder = folder_button("save-in", "Save in", &place, colors)
            .on_click(cx.listener(|this, _, window, cx| this.ask_folder(window, cx)));
        let mut rows = vec![
            row(if is_separate { "Save in" } else { "Save as" }, colors)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .when(!is_separate, |line| {
                            line.child(div().flex_1().min_w_0().child(name.clone()))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(colors.quiet)
                                        .child(format.ending()),
                                )
                        })
                        .child(folder),
                )
                .children(problem.map(|problem| {
                    words("name-problem", problem)
                        .role(Role::Alert)
                        .text_color(colors.error)
                }))
                .into_any_element(),
            row("Format", colors)
                .child(formats)
                .children(
                    about
                        .filter(|_| packing.is_none())
                        .map(|a| note("about", a, colors)),
                )
                .into_any_element(),
        ];
        if let Some(packing) = packing {
            rows.push(
                row(PACKING, colors)
                    .child(packing)
                    .children(about.map(|about| note("about", about, colors)))
                    .into_any_element(),
            );
        }
        if format.can_have_password() {
            rows.push(
                row("Password", colors)
                    .child(password_row(field, colors, cx))
                    .children(warning.map(|warning| note("warning", warning, colors)))
                    .into_any_element(),
            );
        }
        if format.can_hide_names() && has_password {
            rows.push(
                check("Hide file names too", settings.hide_names, colors)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.choose(|s| s.hide_names = !s.hide_names, cx);
                    }))
                    .into_any_element(),
            );
        }
        if inputs.len() > 1 {
            rows.push(
                check(
                    "Make a separate archive for each item",
                    settings.separate,
                    colors,
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.choose(|s| s.separate = !s.separate, cx)),
                )
                .into_any_element(),
            );
        }
        rows.push(more_options(*more, rows.len(), colors, cx).into_any_element());
        if *more {
            if format != MakeFormat::Tar {
                rows.push(
                    row("Compression", colors)
                        .child(choices(
                            "Compression",
                            LEVELS,
                            settings.level,
                            |this: &mut Self, level, cx| this.choose(|s| s.level = level, cx),
                            colors,
                            cx,
                        ))
                        .into_any_element(),
                );
            }
            rows.push(
                row("Split into parts", colors)
                    .child(choices(
                        "Split into parts",
                        PARTS,
                        settings.split,
                        |this: &mut Self, split, cx| this.choose(|s| s.split = split, cx),
                        colors,
                        cx,
                    ))
                    .into_any_element(),
            );
            rows.push(
                check(
                    "Leave out .git, node_modules and similar folders",
                    settings.skip_junk,
                    colors,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.choose(|s| s.skip_junk = !s.skip_junk, cx);
                }))
                .into_any_element(),
            );
        }
        rows
    }

    /// Scrolls to the row of the sheet that Tab went to.
    pub fn show_focused_row(&self, window: &Window, cx: &mut Context<Self>) {
        let is_in = |row: &FocusHandle| row.contains_focused(window, cx);
        if let Some(row) = self.sheet_rows.iter().position(is_in) {
            self.sheet_scroll.scroll_to_item(row);
        } else if let Some(line) = self.menu_lines.iter().position(is_in) {
            self.menu_scroll.scroll_to_item(line);
        }
        cx.notify();
    }
}

/// Above and below each row of a sheet that can scroll.
const ROW_SPACE: Pixels = px(8.0);

/// How far a ring reaches out, so that what it surrounds lines up with the rest.
const RING: Pixels = px(6.0);

/// Shows that there is more above or below. It is painted after the rows, so it knows their size.
/// `inside` is for something with an edge of its own, which stays visible.
pub fn scroll_hint(scroll: ScrollHandle, inside: bool, colors: Colors) -> impl IntoElement {
    let paint = move |_, (), window: &mut Window, _: &mut App| {
        let mut area = scroll.bounds();
        // Past the round corners, and the bar over the space at the side. The space above the
        // first item and below the last is nothing to look for.
        let (corner, bar, least) = match inside {
            true => (px(CARD_CORNER), px(-6.0), px(6.0)),
            false => (px(0.0), px(4.0), px(1.0)),
        };
        if inside {
            area = area.inset(px(1.0));
        }
        let (shown, hidden) = (area.size.height, scroll.max_offset().y);
        if hidden < px(1.0) {
            return;
        }
        let above = (-scroll.offset().y).clamp(px(0.0), hidden);
        // Barely reaches over the space around a row, to not cover the row Tab went to.
        let edge = px(10.0);
        let mut shade = |top, angle| {
            let clear = colors.raised.opacity(0.0);
            let colors = linear_gradient(
                angle,
                linear_color_stop(clear, 0.0),
                linear_color_stop(colors.raised, 1.0),
            );
            let place = point(area.left() + corner, top);
            let place = Bounds::new(place, size(area.size.width - corner * 2.0, edge));
            window.paint_quad(fill(place, colors));
        };
        if above >= least {
            shade(area.top(), 0.0);
        }
        if hidden - above >= least {
            shade(area.bottom() - edge, 180.0);
        }
        let shown = shown - corner * 2.0;
        let height = shown * (shown / (shown + hidden)).max(0.1);
        let top = area.top() + corner + (shown - height) * (above / hidden);
        let place = Bounds::new(point(area.right() + bar, top), size(px(5.0), height));
        window.paint_quad(fill(place, colors.quiet.opacity(0.5)).corner_radii(px(2.5)));
    };
    canvas(|_, _, _| (), paint).absolute().size_full()
}

/// Shows or hides the options below it. `row` is its own place in the sheet.
fn more_options(is_open: bool, row: usize, colors: Colors, cx: &mut Context<Shell>) -> Div {
    let button = text_button("more-options", "More options", colors)
        .aria_expanded(is_open)
        .ml(-RING)
        .child(icon(
            if is_open { "down" } else { "next" },
            ICON,
            colors.quiet,
        ))
        .child("More options")
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(Sheet::Compress { more, .. }) = &mut this.sheet {
                *more = !*more;
                if *more {
                    // In a small window, they would open out of sight.
                    this.sheet_scroll.scroll_to_item(row + 1);
                }
            }
            cx.notify();
        }));
    div().flex().child(button)
}

fn row(label: &'static str, colors: Colors) -> Div {
    div().flex().flex_col().gap(px(4.0)).child(
        div()
            .text_size(px(SMALL))
            .text_color(colors.quiet)
            .child(label),
    )
}

fn note(id: &'static str, text: impl Into<SharedString>, colors: Colors) -> Stateful<Div> {
    words(id, text)
        .text_size(px(SMALL))
        .text_color(colors.quiet)
}

fn password_row(field: &Entity<Field>, colors: Colors, cx: &mut Context<Shell>) -> Div {
    let secret = field.read(cx).secret;
    let toggled = field.clone();
    let look = |secret| match secret {
        true => ("eye", "Show password"),
        false => ("eye-off", "Hide password"),
    };
    let (picture, label) = look(secret);
    let shown = field.clone();
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w_0().child(field.clone()))
        .child(
            icon_button("show-password", picture, label, None, colors)
                .tooltip(move |_, cx| tip(look(shown.read(cx).secret).1, cx))
                .on_click(move |_, _, cx| {
                    toggled.update(cx, |field, cx| {
                        field.secret = !field.secret;
                        cx.emit(Edited);
                        cx.notify();
                    });
                }),
        )
}

fn check(label: &'static str, on: bool, colors: Colors) -> Stateful<Div> {
    div()
        .id(label)
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(Toggled::from(on))
        .focusable()
        .tab_stop(true)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .px(px(4.0))
        .mx(-RING)
        .border_2()
        .border_color(gpui::transparent_black())
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .rounded(px(MARK_CORNER))
                .border_1()
                .map(|mark| match on {
                    true => mark
                        .bg(colors.accent)
                        .border_color(colors.accent)
                        .child(icon("check", TINY_ICON, colors.on_accent)),
                    false => mark.bg(colors.list).border_color(colors.edge),
                }),
        )
        .child(label)
        .rounded(px(INNER_CORNER))
        .focus_visible(move |style| style.border_color(colors.focus))
}
