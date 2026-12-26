//! Extracting and compressing straight from a file manager. A small window shows the progress,
//! asks for a password if needed, and closes by itself unless there is something to read.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use boomzip::{IfExists, Options, create, suggested_name};
use gpui::{App, Context, Window, prelude::*, px, size};

use super::jobs::{Locked, State, Turn};
use super::look::CONTROL;
use super::settings;
use super::sheet::{Answers, Retry};
use super::trash::clear_away_after;
use super::view::{Shell, file_name, finished, made};
use super::{Request, frame};

/// When the app started.
pub static STARTED: OnceLock<Instant> = OnceLock::new();

pub fn open_window(request: Request, paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    let height = 200.0
        + if cfg!(target_os = "macos") {
            0.0
        } else {
            CONTROL
        };
    let small = size(px(440.0), px(height));
    let options = frame::options("boomzip", [small, small], true, cx);
    let window = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            let mut shell = Shell::new(window, cx);
            shell.quick = true;
            match request {
                Request::Compress => shell.quick_compress(paths, window, cx),
                _ => {
                    for path in paths {
                        shell.quick_extract(path, Answers::default(), window, cx);
                    }
                }
            }
            shell
        })
    });
    // If the system started the app only for this, its first window is not needed.
    let is_new = STARTED.get_or_init(Instant::now).elapsed() < Duration::from_secs(2);
    cx.spawn(async move |cx| {
        if window.await.is_err() || !is_new {
            return;
        }
        // That window may still be on its way.
        for _ in 0..10 {
            cx.update(|cx| {
                for window in cx.windows() {
                    let Some(shell) = window.downcast::<Shell>() else {
                        continue;
                    };
                    if shell.read(cx).is_ok_and(Shell::is_empty) {
                        let _ = shell.update(cx, |_, window, _| window.remove_window());
                    }
                }
            });
            let pause = Duration::from_millis(50);
            cx.background_executor().timer(pause).await;
        }
    })
    .detach();
    cx.activate(true);
}

impl Shell {
    pub fn quick_extract(
        &mut self,
        path: PathBuf,
        answers: Answers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = file_name(&path);
        let trash = settings::get(cx).trash;
        let again = (path.clone(), answers.clone());
        let locked = path.clone();
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            this.quick_extract(again.0, again.1.with(answer), window, cx);
        });
        self.start(
            format!("Extracting “{name}”"),
            Turn::InLine,
            move |progress| {
                let archive = answers.open(&path, progress)?;
                let to = path.parent().unwrap_or(Path::new("/"));
                let extracted = archive.extract(to, None, answers.existing, progress)?;
                Ok(clear_away_after(&archive.path, extracted, trash).0)
            },
            |_, extracted, _, _| Some(finished(extracted)),
            Some(Locked {
                path: locked,
                retry,
            }),
            window,
            cx,
        );
    }

    pub fn quick_compress(
        &mut self,
        inputs: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = settings::get(cx);
        let options = Options {
            format: settings.format,
            level: settings.level,
            leave_out: settings.left_out(),
            if_exists: IfExists::Number,
            ..Options::default()
        };
        let name = suggested_name(&inputs, options.format);
        let output = inputs[0].parent().unwrap_or(Path::new("/")).join(&name);
        self.start(
            format!("Compressing to “{}”", file_name(&output)),
            Turn::InLine,
            move |progress| create(&output, &inputs, &options, progress),
            |_, created, _, _| Some(made(created)),
            None,
            window,
            cx,
        );
    }

    /// Closes a quick window when nothing goes on and nothing has to be read.
    pub fn close_if_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_news = self.jobs.iter().any(|job| match &job.state {
            State::Done { notes, .. } => !notes.is_empty(),
            _ => true,
        });
        if !self.quick || self.closing || has_news || self.sheet.is_some() || self.unlocking > 0 {
            return;
        }
        self.closing = true;
        if !self.notified {
            return window.remove_window();
        }
        // The app may end with this window, and the system needs a moment for the notification.
        cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = cx.update(|window, _| window.remove_window());
        })
        .detach();
    }
}
