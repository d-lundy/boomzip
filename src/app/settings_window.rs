//! The settings window. Each change is kept at once.

use std::time::Duration;

use boomzip::MakeFormat;
use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, FontWeight, Role, ScrollHandle,
    SharedString, Stateful, Toggled, Window, WindowHandle, div, prelude::*, px, size,
};

use super::default_app::{self, Next, State};
use super::field::{Edited, Field};
use super::look::{
    self, BODY, CARD_CORNER, CORNER, Colors, ICON, SMALL, TITLE, button, choices, icon, off_if,
};
use super::settings::{self, Settings};
use super::sheet::{KINDS, LEAVE_OUT_EXAMPLE, LEVELS, TARS, about, kind};
use super::spoken::{Spoken, words, words_as};
use super::updates::{self, Stage};
use super::{CloseWindow, NextControl, PreviousControl, frame, text};

/// The pages, in the order of the list at the side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Compressing,
}

const PAGES: [(Page, &str, &str); 2] = [
    (Page::General, "General", "sliders"),
    (Page::Compressing, "Compressing", "archive"),
];

/// How wide the list of the pages is.
fn side_width() -> f32 {
    text::fit(188.0, 90.0)
}

/// Whether a label has too little room for a control beside it. Text can become larger while the
/// window is open, and its smallest size stays what it was.
fn is_tight(window: &Window) -> bool {
    let row = f32::from(frame::inside(window).width) - side_width() - 2.0 * (24.0 + 16.0);
    row / text::factor() < 360.0
}

/// A page has at most this many rows.
const MOST_ROWS: usize = 7;

pub struct SettingsWindow {
    pub page: Page,
    /// Whether archives open with boomzip, once the system has said so.
    pub default_app: Option<State>,
    problem: Option<String>,
    focus: FocusHandle,
    /// One for each row, to know which one Tab went to.
    rows: [FocusHandle; MOST_ROWS],
    scroll: ScrollHandle,
    leave_out: Entity<Field>,
}

/// Shows the settings, in a window that may be open already.
pub fn open(cx: &mut App) {
    let open = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<SettingsWindow>());
    if let Some(open) = open {
        let _ = open.update(cx, |_, window, _| window.activate_window());
        return;
    }
    let sizes = [size(px(680.0), px(460.0)), size(px(600.0), px(320.0))];
    let options = frame::options("Settings", sizes, false, cx);
    let opening: gpui::Task<_> = cx.open_window(options, |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    });
    cx.spawn(async move |_| -> gpui::Result<()> {
        let _: WindowHandle<SettingsWindow> = opening.await?;
        Ok(())
    })
    .detach_and_log_err(cx);
}

impl SettingsWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        look::follow_system(window, cx);
        // Shortcuts have to go somewhere when a page or a button is gone.
        cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx))
            .detach();
        // The user may have changed it in the system's own settings.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                // It may have been changed where an archive is made.
                let kept = settings::get(cx).leave_out;
                this.leave_out.update(cx, |field, _| {
                    if field.text().trim() != kept {
                        field.set(kept, 0);
                    }
                });
                this.ask_system(cx);
            }
            cx.notify();
        })
        .detach();
        let leave_out = cx.new(|cx| {
            let mut field = Field::new("Leave out by name", false, cx);
            field.placeholder = LEAVE_OUT_EXAMPLE.into();
            field.set(settings::get(cx).leave_out, 0);
            field
        });
        cx.subscribe(&leave_out, |this, field, _: &Edited, cx| {
            let text = field.read(cx).text().trim().to_owned();
            this.change(|settings| settings.leave_out = text, cx);
        })
        .detach();
        let this = Self {
            leave_out,
            page: Page::General,
            default_app: None,
            problem: None,
            focus,
            rows: std::array::from_fn(|_| cx.focus_handle()),
            scroll: ScrollHandle::new(),
        };
        this.ask_system(cx);
        this
    }

    /// Finds out what opens archives now.
    fn ask_system(&self, cx: &mut Context<Self>) {
        let state = cx.background_spawn(async { default_app::state() });
        cx.spawn(async move |this, cx| {
            let state = state.await;
            let _ = this.update(cx, |this, cx| {
                this.default_app = Some(state);
                cx.notify();
            });
        })
        .detach();
    }

    fn become_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        // The button goes away. Tab should go on from here.
        window.focus(&self.rows[0], cx);
        let made = cx.background_spawn(async { default_app::make() });
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let next = match made {
                Ok(next) => next,
                Err(reason) => {
                    let _ = this.update(cx, |this, cx| {
                        this.problem = Some(reason);
                        cx.notify();
                    });
                    return;
                }
            };
            if let Next::Open(page) = next {
                // The answer comes when the user is back in this window.
                return cx.update(|cx| cx.open_url(page));
            }
            // The system takes a moment, and may ask the user first.
            for pause in [100, 400, 1500, 4000] {
                let pause = Duration::from_millis(pause);
                cx.background_executor().timer(pause).await;
                let state = cx.background_spawn(async { default_app::state() }).await;
                let shown = this.update(cx, |this, cx| {
                    this.default_app = Some(state);
                    cx.notify();
                });
                if shown.is_err() || state == State::Yes {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            self.scroll.set_offset(Default::default());
        }
        cx.notify();
    }

    fn change(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        settings::change(cx, change);
        // The menus and the other windows show some of them too.
        super::set_menus(cx);
        cx.refresh_windows();
    }

    /// Scrolls to the row that Tab went to.
    fn show_focused_row(&self, window: &Window, cx: &mut Context<Self>) {
        let is_in = |row: &FocusHandle| row.contains_focused(window, cx);
        if let Some(row) = self.rows.iter().position(is_in) {
            self.scroll.scroll_to_item(row);
            cx.notify();
        }
    }

    fn side(&self, colors: Colors, window: &Window, cx: &mut Context<Self>) -> Div {
        let pages = PAGES.map(|(page, name, picture)| {
            let is_on = self.page == page;
            let (fill, on_fill) = colors.mark(colors.control);
            // The mark of a contrast theme stays under the pointer.
            let (color, hover) = match is_on {
                true => (on_fill.focus, colors.mark(colors.hover).0),
                false => (colors.quiet, colors.hover),
            };
            div()
                .id(name)
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(is_on)
                .focusable()
                .tab_stop(true)
                .flex()
                .items_center()
                .gap(px(8.0))
                .h(px(text::control()))
                .px(px(6.0))
                .rounded(px(CORNER))
                .border_2()
                .border_color(gpui::transparent_black())
                .focus_visible(move |style| match is_on {
                    true => colors.ring(style, colors.focus),
                    false => style.border_color(colors.focus),
                })
                .hover(move |style| style.bg(hover))
                .when(is_on, |tab| {
                    tab.bg(fill)
                        .text_color(on_fill.text)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(icon(picture, ICON, color))
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| this.show(page, cx)))
        });
        frame::round_side(div(), true, window)
            .flex()
            .flex_col()
            .flex_none()
            .w(px(side_width()))
            .border_r_1()
            .border_color(colors.line)
            .child(frame::bar(
                div().flex_none().h(px(text::bar())),
                [true, false],
                window,
                cx,
            ))
            .child(
                div()
                    .id("pages")
                    .role(Role::TabList)
                    .aria_label("Pages")
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .px(px(8.0))
                    .children(pages),
            )
    }

    fn general(
        &self,
        colors: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let settings = settings::get(cx);
        let note = match self.default_app {
            Some(State::Yes) => "They do",
            Some(State::Cannot(reason)) => reason,
            _ if cfg!(windows) => "Windows opens its settings, where you can choose boomzip",
            _ => "ZIP, 7z, RAR, TAR and the others",
        };
        let default_app = match self.default_app {
            Some(State::No) => Some(
                button("default-app", "Make Default", true, colors)
                    .on_click(cx.listener(|this, _, window, cx| this.become_default(window, cx)))
                    .into_any_element(),
            ),
            Some(State::Yes) => Some(icon("check", ICON, colors.good).into_any_element()),
            _ => None,
        };
        let trash = match cfg!(windows) {
            true => "Move archives to the Recycle Bin after extracting",
            false => "Move archives to the trash after extracting",
        };
        let has_recent = !settings.recent.is_empty();
        let looks = updates::exist(cx).then(|| {
            let is_on = settings.updates == Some(true);
            switch("Check for updates", Some(updates::PROMISE), is_on, colors)
                .on_click(cx.listener(move |_, _, _, cx| updates::allow(!is_on, cx)))
                .into_any_element()
        });
        let mut rows = vec![
            row("Open archives with boomzip", Some(note), colors)
                .when(
                    is_tight(window) && self.default_app == Some(State::No),
                    below,
                )
                .children(default_app)
                .into_any_element(),
            switch(
                trash,
                Some("Only after everything in them was extracted"),
                settings.trash,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.change(|settings| settings.trash = !settings.trash, cx);
            }))
            .into_any_element(),
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(labels("Text size", None, colors))
                .child(choices(
                    "Text size",
                    text::CHOICES,
                    settings.text,
                    |this: &mut Self, text, cx| this.change(|s| s.text = text, cx),
                    colors,
                    window,
                    cx,
                ))
                .into_any_element(),
            row(
                "Recent archives",
                Some("The start screen shows the last five"),
                colors,
            )
            .child(
                off_if(!has_recent, colors, |colors| {
                    button("clear-recent", "Clear", false, colors)
                })
                .aria_label("Clear recent archives")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.change(|settings| settings.recent.clear(), cx);
                })),
            )
            .into_any_element(),
            self.version(colors, cx),
        ];
        let last = rows.len() - 1;
        rows.splice(last..last, looks);
        rows
    }

    /// The version, and whether there is a newer one.
    fn version(&self, colors: Colors, cx: &mut Context<Self>) -> AnyElement {
        let version = env!("CARGO_PKG_VERSION");
        let stage = updates::stage(cx);
        let note: SharedString = match &stage {
            Stage::Quiet => "".into(),
            Stage::Looking => "Looking for a newer one…".into(),
            Stage::Newest => "This is the newest one".into(),
            Stage::Found(release) => format!("{} is available", release.version).into(),
            Stage::Getting(version, progress) => {
                let percent = progress.fraction().unwrap_or(0.0) * 100.0;
                format!("Getting {version}, {percent:.0}%").into()
            }
            Stage::Ready(version, _) => format!("{version} is ready").into(),
            Stage::Failed(reason) => reason.clone(),
        };
        let color = match stage {
            Stage::Failed(_) => colors.error,
            _ => colors.quiet,
        };
        let action = match stage {
            _ if !updates::exist(cx) => None,
            Stage::Quiet | Stage::Newest | Stage::Failed(_) => Some(
                button("look", "Check Now", false, colors)
                    .on_click(|_, _, cx| updates::look(true, cx)),
            ),
            Stage::Found(_) => Some(
                button("update", updates::button_name(), false, colors)
                    .on_click(|_, _, cx| updates::update(cx)),
            ),
            _ => None,
        };
        let about = div()
            .min_w_0()
            .child(words("version", format!("Version {version}")))
            .when(!note.is_empty(), |about| {
                about.child(
                    words("version-note", note)
                        .announced()
                        .text_size(text::sized(SMALL))
                        .text_color(color),
                )
            });
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(about)
            .children(action)
            .into_any_element()
    }

    fn compressing(
        &self,
        colors: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let settings = settings::get(cx);
        let about = about(settings.format).trim_end_matches('.');
        let is_tar = kind(settings.format) == MakeFormat::TarGz;
        let is_tight = is_tight(window);
        let tars = is_tar.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(labels("Compress TAR with", None, colors))
                .child(choices(
                    "Compress TAR with",
                    TARS,
                    settings.format,
                    |this: &mut Self, format, cx| this.change(|s| s.format = format, cx),
                    colors,
                    window,
                    cx,
                ))
                .into_any_element()
        });
        let mut rows = vec![
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(labels("Format", Some(about), colors))
                .child(choices(
                    "Format",
                    KINDS,
                    kind(settings.format),
                    |this: &mut Self, to, cx| {
                        this.change(
                            |s| {
                                if kind(s.format) != to {
                                    s.format = to;
                                }
                            },
                            cx,
                        );
                    },
                    colors,
                    window,
                    cx,
                ))
                .into_any_element(),
            row("Compression", None, colors)
                .when(is_tight, below)
                .child(
                    choices(
                        "Compression",
                        LEVELS,
                        settings.level,
                        |this: &mut Self, level, cx| this.change(|s| s.level = level, cx),
                        colors,
                        window,
                        cx,
                    )
                    .flex_none()
                    .map(|control| wide(control, is_tight)),
                )
                .into_any_element(),
            switch(
                "Leave out .git, node_modules and similar folders",
                None,
                settings.skip_junk,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.change(|settings| settings.skip_junk = !settings.skip_junk, cx);
            }))
            .into_any_element(),
            row("Leave out by name", None, colors)
                .when(is_tight, below)
                .child(
                    div()
                        .debug_selector(|| "leave-out".into())
                        .flex_none()
                        .map(|control| wide(control, is_tight))
                        .child(self.leave_out.clone()),
                )
                .into_any_element(),
            switch(
                "Hide file names when there is a password",
                Some(match settings.format {
                    MakeFormat::SevenZip => "Then nobody can see what is inside",
                    _ => "Only 7z can do this",
                }),
                settings.hide_names,
                colors,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.change(|settings| settings.hide_names = !settings.hide_names, cx);
            }))
            .into_any_element(),
        ];
        rows.splice(1..1, tars);
        rows
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        text::follow(cx);
        let colors = Colors::of(window);
        let (rows, help) = match self.page {
            Page::General => (self.general(colors, window, cx), None),
            Page::Compressing => (
                self.compressing(colors, window, cx),
                Some(
                    "“Compress with boomzip” in the right-click menu uses these as they are. \
                     Otherwise boomzip asks first, starts with these, and keeps what you choose.",
                ),
            ),
        };
        let title = PAGES.iter().find(|(page, ..)| *page == self.page);
        let title = title.map_or("", |(_, name, _)| name);
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(text::bar()))
            .child(
                words_as(Role::Heading, "title", title)
                    .ml(px(16.0))
                    .min_w_0()
                    .truncate()
                    .text_size(text::sized(TITLE))
                    .font_weight(FontWeight::SEMIBOLD),
            );
        let last = rows.len() - 1;
        let rows = rows.into_iter().zip(&self.rows).enumerate();
        // Each one lies directly in what scrolls, so that it can be scrolled to.
        let rows = rows.map(|(i, (row, focus))| {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .justify_center()
                .track_focus(focus)
                .min_h(px(48.0))
                .px(px(16.0))
                .py(px(8.0))
                .bg(colors.raised)
                .border_color(colors.line)
                .border_x_1()
                .border_t_1()
                .when(i == 0, |row| row.rounded_t(px(CARD_CORNER)))
                .when(i == last, |row| row.rounded_b(px(CARD_CORNER)).border_b_1())
                .child(row)
        });
        let content = frame::round_side(div(), false, window)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .bg(colors.list)
            .child(frame::bar(bar, [false, true], window, cx))
            .child(
                div()
                    .id("page")
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(24.0))
                    .pt(px(4.0))
                    .pb(px(24.0))
                    .children(rows)
                    .children(self.problem.clone().map(|problem| {
                        words("problem", problem)
                            .announced_now()
                            .pt(px(12.0))
                            .text_color(colors.error)
                    }))
                    .children(help.map(|help| {
                        words("help", help)
                            .flex_none()
                            .pt(px(12.0))
                            .text_size(text::sized(SMALL))
                            .text_color(colors.quiet)
                    })),
            );
        let root = div()
            .id("settings")
            .role(Role::Group)
            .aria_label("Settings")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .bg(colors.window)
            .text_color(colors.text)
            .text_size(text::sized(BODY))
            .on_action(cx.listener(|this, _: &NextControl, window, cx| {
                window.focus_next(cx);
                this.show_focused_row(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousControl, window, cx| {
                window.focus_prev(cx);
                this.show_focused_row(window, cx);
            }))
            .child(self.side(colors, window, cx))
            .child(content);
        frame::around(root, text::bar(), false, colors, window, cx)
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
    }
}

/// What a row is about, with a quiet line that explains it.
fn labels(label: &'static str, note: Option<&'static str>, colors: Colors) -> Div {
    div()
        .min_w_0()
        .child(words(SharedString::from(format!("label {label}")), label))
        .children(note.map(|note| {
            words(SharedString::from(format!("note {label}")), note)
                .text_size(text::sized(SMALL))
                .text_color(colors.quiet)
        }))
}

/// A label at the left. What changes it comes at the right.
fn row(label: &'static str, note: Option<&'static str>, colors: Colors) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(labels(label, note, colors))
}

/// Puts what changes a row below its label.
fn below(row: Div) -> Div {
    row.flex_col().items_start().gap(px(8.0))
}

/// The width of what changes a row: all of it below the label, and less beside it.
fn wide<T: Styled>(control: T, is_tight: bool) -> T {
    match is_tight {
        true => control.w_full(),
        false => control.w(px(text::fit(220.0, 200.0))),
    }
}

/// The whole row turns it on and off.
fn switch(
    label: &'static str,
    note: Option<&'static str>,
    is_on: bool,
    colors: Colors,
) -> Stateful<Div> {
    row(label, note, colors)
        .id(label)
        .role(Role::Switch)
        .aria_label(label)
        .when_some(note, |switch, note| switch.aria_description(note))
        .aria_toggled(Toggled::from(is_on))
        .focusable()
        .tab_stop(true)
        .rounded(px(CORNER))
        // The ring is not part of the row's width.
        .px(px(6.0))
        .mx(px(-8.0))
        .border_2()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(colors.focus))
        .child(
            div()
                .flex()
                .flex_none()
                .w(px(36.0))
                .h(px(20.0))
                .p(px(2.0))
                .rounded_full()
                .map(|track| match is_on {
                    true => track.bg(colors.accent).justify_end(),
                    false => track.bg(colors.edge),
                })
                .child(div().size(px(16.0)).rounded_full().bg(colors.knob)),
        )
}
