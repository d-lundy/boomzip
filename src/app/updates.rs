//! Looking for a newer boomzip, and what the windows show about it. Nothing is asked of the
//! network before the user has agreed.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use boomzip::Progress;
use boomzip::update::{Problem, Release, Source, Version};
use gpui::{AnyElement, App, Global, Role, SharedString, div, prelude::*, px};

use super::install::{self, Ready, Way};
use super::jobs::card;
use super::look::{Colors, SMALL, STATUS_ICON, button, icon, icon_button, text_button};
use super::settings;
use super::view::{Shell, words};
use super::{files, motion, pile};

const DAY: u64 = 24 * 60 * 60;

pub const PROMISE: &str = "Once a day, on GitHub. Nothing about you or your files is sent";

#[derive(Clone)]
pub enum Stage {
    Quiet,
    Looking,
    /// The user asked, and there is nothing newer.
    Newest,
    Found(Release),
    Getting(Version, Arc<Progress>),
    /// Waits until nothing else is going on.
    Ready(Version, Ready),
    Failed(SharedString),
}

pub struct Updates {
    source: Source,
    pub stage: Stage,
    /// The message was closed. Settings still tell.
    is_hidden: bool,
    /// What the end of the app starts.
    after: Option<Ready>,
}

impl Updates {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            stage: Stage::Quiet,
            is_hidden: false,
            after: None,
        }
    }
}

impl Global for Updates {}

/// Whether this boomzip can look for updates at all.
pub fn exist(cx: &App) -> bool {
    cx.has_global::<Updates>()
}

pub fn stage(cx: &App) -> Stage {
    let updates = cx.try_global::<Updates>();
    updates.map_or(Stage::Quiet, |updates| updates.stage.clone())
}

fn set(stage: Stage, cx: &mut App) {
    if exist(cx) {
        let updates = cx.global_mut::<Updates>();
        updates.stage = stage;
        updates.is_hidden = false;
        cx.refresh_windows();
    }
}

fn hide(cx: &mut App) {
    cx.global_mut::<Updates>().is_hidden = true;
    cx.refresh_windows();
}

/// Looks now and then for as long as the app runs, if the user has agreed.
pub fn start(cx: &mut App) {
    let Some(source) = Source::standard() else {
        return;
    };
    cx.set_global(Updates::new(source));
    cx.on_app_quit(|cx| {
        if let Some(ready) = cx.global_mut::<Updates>().after.take() {
            install::start_again(&ready);
        }
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        // The first window comes first.
        let mut pause = Duration::from_secs(3);
        loop {
            cx.background_executor().timer(pause).await;
            pause = Duration::from_secs(60 * 60);
            cx.update(|cx| {
                if is_due(&settings::get(cx), now()) {
                    look(false, cx);
                }
            });
        }
    })
    .detach();
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

fn is_due(settings: &settings::Settings, now: u64) -> bool {
    // A clock that was wrong before must not stop it for years.
    let is_long_ago = settings
        .looked
        .is_none_or(|last| now < last || now - last >= DAY);
    settings.updates == Some(true) && is_long_ago
}

/// The user has decided. Only for the first time, or again in the settings.
pub fn allow(yes: bool, cx: &mut App) {
    settings::change(cx, |settings| settings.updates = Some(yes));
    cx.refresh_windows();
    if yes {
        look(false, cx);
    }
}

/// Asks for the newest version. What goes wrong is only shown if the user asked for it.
pub fn look(by_user: bool, cx: &mut App) {
    let (Stage::Quiet | Stage::Newest | Stage::Failed(_) | Stage::Found(_)) = stage(cx) else {
        return;
    };
    let Some(updates) = cx.try_global::<Updates>() else {
        return;
    };
    // A message that was closed stays closed until the next start, unless the user asks.
    let was_hidden = updates.is_hidden && !by_user;
    let source = updates.source.clone();
    let before = stage(cx);
    if by_user {
        set(Stage::Looking, cx);
    }
    let found = cx.background_spawn(async move {
        let folder = files::folder()?;
        let found = source.look(&folder, &Progress::new());
        boomzip::remove_tree(&folder);
        found
    });
    cx.spawn(async move |cx| {
        let found = found.await;
        cx.update(|cx| {
            // The user may have gone on with an older answer.
            if !by_user && !matches!(stage(cx), Stage::Quiet | Stage::Newest | Stage::Found(_)) {
                return;
            }
            if found.is_ok() {
                settings::change(cx, |settings| settings.looked = Some(now()));
            }
            match found {
                Ok(Some(release)) => set(Stage::Found(release), cx),
                Ok(None) if by_user => set(Stage::Newest, cx),
                Err(problem) if by_user => set(Stage::Failed(problem.to_string().into()), cx),
                _ => set(before, cx),
            }
            if was_hidden {
                hide(cx);
            }
        });
    })
    .detach();
}

/// The one click.
pub fn update(cx: &mut App) {
    let Stage::Found(release) = stage(cx) else {
        return;
    };
    let source = cx.global::<Updates>().source.clone();
    if install::way() == Way::Page || !release.has_file() {
        cx.open_url(&source.page(release.version));
        return hide(cx);
    }
    let version = release.version;
    let progress = Arc::new(Progress::new());
    set(Stage::Getting(version, progress.clone()), cx);
    let found = release.clone();
    let ready = cx.background_spawn(async move {
        let folder = files::folder().map_err(Problem::from).map_err(Some)?;
        let download = source.download(&release, &folder, &progress);
        let download = download.map_err(|problem| match problem {
            Problem::Cancelled => None,
            other => Some(other),
        })?;
        Ok(install::prepare(&download, version))
    });
    let steps = Duration::from_millis(100);
    let redraw = cx.spawn(async move |cx| {
        while cx.update(|cx| {
            cx.refresh_windows();
            matches!(stage(cx), Stage::Getting(..))
        }) {
            cx.background_executor().timer(steps).await;
        }
    });
    cx.spawn(async move |cx| {
        let ready: Result<Result<Ready, String>, Option<Problem>> = ready.await;
        cx.update(|cx| match ready {
            Ok(Ok(ready)) => {
                set(Stage::Ready(version, ready), cx);
                wait_for_work(cx);
            }
            Ok(Err(reason)) => set(Stage::Failed(reason.into()), cx),
            Err(Some(problem)) => set(Stage::Failed(problem.to_string().into()), cx),
            Err(None) => {
                set(Stage::Found(found), cx);
                hide(cx);
            }
        });
        redraw.await;
    })
    .detach();
}

/// Whether an update would interrupt something.
fn is_busy(cx: &App) -> bool {
    let shells = cx
        .windows()
        .into_iter()
        .filter_map(|w| w.downcast::<Shell>());
    shells
        .filter_map(|shell| shell.read(cx).ok())
        .any(|shell| shell.is_busy() || shell.sheet.is_some())
}

/// Puts the update in place as soon as nothing else is going on, and starts boomzip again.
fn wait_for_work(cx: &mut App) {
    cx.spawn(async move |cx| {
        while cx.update(|cx| is_busy(cx)) {
            let pause = Duration::from_millis(300);
            cx.background_executor().timer(pause).await;
        }
        let ready = cx.update(|cx| match stage(cx) {
            Stage::Ready(_, ready) => Some(ready),
            _ => None,
        });
        let Some(ready) = ready else { return };
        let to_place = ready.clone();
        let placed = cx.background_spawn(async move { install::put_in_place(&to_place) });
        let placed = placed.await;
        cx.update(|cx| match placed {
            Ok(()) => {
                cx.global_mut::<Updates>().after = Some(ready);
                super::quit(&super::Quit, cx);
            }
            Err(reason) => set(Stage::Failed(reason.into()), cx),
        });
    })
    .detach();
}

/// The question or the message, if there is one. It looks like those of the jobs.
pub fn message(colors: Colors, cx: &App) -> Option<AnyElement> {
    let updates = cx.try_global::<Updates>()?;
    let settings = settings::get(cx);
    // Not at the first start: first people want to see what this is.
    let is_question = settings.updates.is_none() && settings.recent.len() > 1;
    let text = |what: SharedString, note: Option<&'static str>, role: Role| {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(words("update-text", what).role(role))
            .children(note.map(|note| {
                words("update-note", note)
                    .text_size(px(SMALL))
                    .text_color(colors.quiet)
            }))
    };
    let close = |label: &'static str| icon_button("update-close", "close", label, Some(""), colors);
    let closes = |label| close(label).on_click(|_, _, cx| hide(cx));
    let line = || card("update", colors);
    let line = match &updates.stage {
        _ if updates.is_hidden => return None,
        Stage::Found(release) => {
            let version = release.version;
            let page = updates.source.page(version);
            let what = format!("boomzip {version} is available");
            line()
                .child(icon("download", STATUS_ICON, colors.focus))
                .child(text(what.into(), None, Role::Status))
                .child(
                    text_button("update-news", "What’s New", colors)
                        .child("What’s New")
                        .on_click(move |_, _, cx| cx.open_url(&page)),
                )
                .child(
                    button("update-now", button_name(), false, colors)
                        .on_click(|_, _, cx| update(cx)),
                )
                .child(closes("Not Now"))
        }
        Stage::Getting(version, progress) => {
            let fraction = progress.fraction();
            let what = format!("Getting boomzip {version}");
            let progress = progress.clone();
            line()
                .child(
                    text(what.clone().into(), None, Role::Status)
                        .gap(px(8.0))
                        .child(pile::progress(
                            ("update-progress", 0),
                            SharedString::from(what),
                            Some(fraction.unwrap_or(0.0)),
                            0.5,
                            colors,
                        )),
                )
                .child(close("Cancel").on_click(move |_, _, _| progress.cancel()))
        }
        Stage::Ready(version, _) => {
            let what = format!("boomzip {version} is ready");
            let note = "boomzip starts again when the work is done";
            line()
                .child(icon("done", STATUS_ICON, colors.good))
                .child(text(what.into(), Some(note), Role::Status))
        }
        Stage::Failed(reason) => line()
            .child(icon("alert", STATUS_ICON, colors.error))
            .child(text(reason.clone(), None, Role::Alert))
            .child(closes("Dismiss")),
        _ if is_question => line()
            .child(icon("download", STATUS_ICON, colors.focus))
            .child(text(
                "Should boomzip check for updates?".into(),
                Some(PROMISE),
                Role::Status,
            ))
            .child(
                button("update-allow", "Check for Updates", false, colors)
                    .on_click(|_, _, cx| allow(true, cx)),
            )
            .child(
                text_button("update-refuse", "No, Thanks", colors)
                    .child("No, Thanks")
                    .on_click(|_, _, cx| allow(false, cx)),
            ),
        _ => return None,
    };
    Some(motion::rise(line, "update-in", 14.0).into_any_element())
}

/// It says what will happen.
pub fn button_name() -> &'static str {
    match install::way() {
        Way::Itself => "Update",
        Way::Page => "Download…",
    }
}

/// Shows something without asking the network, for tests and pictures.
#[cfg(test)]
pub fn pretend(stage: Stage, cx: &mut App) {
    if !exist(cx) {
        let key = include_str!("../../tests/samples/updates/key.pub");
        let source = Source::new("https://example.invalid", key, "0.1.0").unwrap();
        cx.set_global(Updates::new(source));
    }
    set(stage, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_a_day_and_only_if_allowed() {
        let mut settings = settings::Settings::default();
        assert!(!is_due(&settings, 1000 * DAY));
        settings.updates = Some(false);
        assert!(!is_due(&settings, 1000 * DAY));
        settings.updates = Some(true);
        assert!(is_due(&settings, 1000 * DAY));
        settings.looked = Some(1000 * DAY);
        assert!(!is_due(&settings, 1001 * DAY - 1) && is_due(&settings, 1001 * DAY));
        assert!(is_due(&settings, 999 * DAY), "the clock was wrong");
    }
}
