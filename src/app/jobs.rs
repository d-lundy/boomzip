//! What is going on in a window. Each job has its own progress and can be cancelled. Big jobs
//! wait for their turn, because one alone already uses every core.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use boomzip::{Error, Password, Progress, printable};
use futures::channel::oneshot;
use gpui::{
    App, Context, Div, ElementId, Global, SharedString, Stateful, SystemNotification, Window, div,
    prelude::*, px,
};

use super::look::{CARD_CORNER, Colors, SMALL, STATUS_ICON, button, icon, icon_button};
use super::sheet::{Answer, Retry};
use super::spoken::{Spoken, words};
use super::view::Shell;
use super::{motion, pile, text};
use super::{passwords, settings, updates};

/// How many big jobs work at the same time, in all windows together.
const AT_ONCE: usize = 2;
/// Work that took longer than this ends with a notification, if the window isn't in front.
const LONG: Duration = Duration::from_secs(10);
/// A screen reader says what is going on if it takes longer than this.
const TOLD: Duration = Duration::from_secs(2);

const SHOW_RESULT: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(windows) {
    "Show in Explorer"
} else {
    "Show in Files"
};

pub struct Job {
    id: u64,
    what: SharedString,
    pub progress: Arc<Progress>,
    pub state: State,
    /// Not shown before this, so that quick work doesn't flicker.
    shown_from: Instant,
    started: Instant,
}

pub enum State {
    Waiting,
    Working,
    Done {
        /// The new file or folder, for the button that shows it.
        path: PathBuf,
        notes: Vec<String>,
    },
    Failed,
}

/// What a job leaves behind for the user to read.
pub struct Finished {
    pub what: String,
    pub path: PathBuf,
    pub notes: Vec<String>,
    /// The work was done, but found something bad.
    pub is_problem: bool,
}

/// What to do if the work can't go on without asking, such as for a password.
pub struct Locked {
    /// The archive.
    pub path: PathBuf,
    pub retry: Retry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Waits until few enough others are working.
    InLine,
    /// Someone is looking at the window until this is done.
    Now,
}

impl Job {
    pub fn is_active(&self) -> bool {
        matches!(self.state, State::Waiting | State::Working)
    }

    #[cfg(all(test, feature = "app-tests"))]
    pub fn what(&self) -> &str {
        &self.what
    }
}

#[derive(Default)]
struct Line {
    working: usize,
    waiting: VecDeque<oneshot::Sender<Slot>>,
}

#[derive(Clone, Default)]
struct Queue(Rc<RefCell<Line>>);

impl Global for Queue {}

/// The right to work. The next in line gets it when it is dropped.
struct Slot(Option<Queue>);

impl Queue {
    fn join(&self) -> oneshot::Receiver<Slot> {
        let (sender, receiver) = oneshot::channel();
        self.0.borrow_mut().waiting.push_back(sender);
        self.next();
        receiver
    }

    fn next(&self) {
        loop {
            let sender = {
                let mut line = self.0.borrow_mut();
                if line.working == AT_ONCE {
                    return;
                }
                let Some(sender) = line.waiting.pop_front() else {
                    return;
                };
                line.working += 1;
                sender
            };
            // If nobody waits any more, the slot comes back and is dropped, which frees it.
            let _ = sender.send(Slot(Some(self.clone())));
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(queue) = self.0.take() {
            queue.0.borrow_mut().working -= 1;
            queue.next();
        }
    }
}

impl Shell {
    pub fn is_busy(&self) -> bool {
        self.jobs.iter().any(Job::is_active)
    }

    /// Cancels everything. Returns whether the window can close at once.
    pub fn stop_all(&mut self) -> bool {
        for job in &self.jobs {
            job.progress.cancel();
        }
        let is_working = |job: &Job| matches!(job.state, State::Working);
        !self.jobs.iter().any(is_working)
    }

    /// Does `work` in the background and shows its progress. `then` gets the result, and says
    /// what to tell the user. If the work can't go on without an answer, such as a password, finds
    /// or asks for one and does it again as `locked` says.
    #[expect(clippy::too_many_arguments, reason = "all of them describe the work")]
    pub fn start<T: Send + 'static>(
        &mut self,
        what: String,
        turn: Turn,
        work: impl FnOnce(&Progress) -> boomzip::Result<T> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Option<Finished> + 'static,
        locked: Option<Locked>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Arc<Progress> {
        // Good news from before has been read by now. Problems stay until dismissed.
        self.jobs
            .retain(|job| !matches!(job.state, State::Done { .. }));
        self.last_job += 1;
        let id = self.last_job;
        let progress = Arc::new(Progress::new());
        self.jobs.push(Job {
            id,
            what: what.into(),
            progress: progress.clone(),
            state: match turn {
                Turn::Now => State::Working,
                Turn::InLine => State::Waiting,
            },
            shown_from: match turn {
                Turn::Now => Instant::now() + Duration::from_millis(300),
                Turn::InLine => Instant::now(),
            },
            started: Instant::now(),
        });
        let my_turn = (turn == Turn::InLine).then(|| cx.default_global::<Queue>().join());
        let shared = progress.clone();
        cx.spawn_in(window, async move |this, cx| {
            let slot = match my_turn {
                Some(turn) => turn.await.ok(),
                None => None,
            };
            let set_working = this.update(cx, |this, cx| {
                if let Some(job) = this.jobs.iter_mut().find(|job| job.id == id) {
                    job.state = State::Working;
                    job.started = Instant::now();
                }
                cx.notify();
            });
            let result = match progress.check() {
                Ok(()) if set_working.is_ok() => {
                    let work = cx
                        .background_executor()
                        .spawn(async move { work(&progress) });
                    work.await
                }
                _ => Err(Error::Cancelled),
            };
            drop(slot);
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish(id, result, then, locked, window, cx);
                this.close_if_done(window, cx);
            });
        })
        .detach();
        self.watch(cx);
        shared
    }

    fn finish<T>(
        &mut self,
        id: u64,
        result: boomzip::Result<T>,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Option<Finished>,
        locked: Option<Locked>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(at) = self.jobs.iter().position(|job| job.id == id) else {
            return;
        };
        let mut job = self.jobs.remove(at);
        if result.is_err() && self.files.stop_reading(&job.progress) {
            self.preview = None;
        }
        if self.closing {
            if self.stop_all() {
                window.remove_window();
            }
            return;
        }
        match (result, locked) {
            (Ok(value), locked) => {
                if let Some(locked) = locked {
                    self.keep_password(&locked.path, cx);
                }
                let Some(finished) = then(self, value, window, cx) else {
                    return;
                };
                job.what = finished.what.into();
                job.state = match finished.is_problem {
                    true => State::Failed,
                    false => State::Done {
                        path: finished.path,
                        notes: finished.notes,
                    },
                };
            }
            (Err(Error::Cancelled), _) => return,
            (Err(error @ (Error::PasswordNeeded | Error::WrongPassword)), Some(locked)) => {
                let wrong = matches!(error, Error::WrongPassword);
                return self.unlock(locked, wrong, window, cx);
            }
            (Err(Error::TooMuchMemory), Some(locked)) => {
                return self.ask_memory(locked.path, locked.retry, window, cx);
            }
            (Err(Error::Exists(there)), Some(locked)) => {
                return self.ask_existing(there, locked.retry, window, cx);
            }
            (Err(error), _) => {
                job.what = error.to_string().into();
                job.state = State::Failed;
            }
        }
        if job.started.elapsed() > LONG && !window.is_window_active() {
            self.notified = true;
            cx.show_system_notification(SystemNotification {
                tag: format!("job-{id}").into(),
                title: match job.state {
                    State::Failed => "boomzip couldn’t finish".into(),
                    _ => "boomzip is done".into(),
                },
                body: job.what.clone(),
                actions: Vec::new(),
            });
        }
        self.jobs.insert(at.min(self.jobs.len()), job);
    }

    /// Uses the password that was kept for the archive, or asks for one.
    fn unlock(&mut self, locked: Locked, wrong: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Locked { path, retry } = locked;
        let keep = self.to_keep.take_if(|(kept, _)| *kept == path).is_some();
        if wrong || !settings::get(cx).has_passwords {
            return self.ask_password(path, wrong, keep, retry, window, cx);
        }
        self.unlocking += 1;
        let kept = passwords::read(&path, cx);
        cx.spawn_in(window, async move |this, cx| {
            let kept = kept.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.unlocking -= 1;
                match kept {
                    Some(password) => {
                        let password = Password::new(password);
                        retry(this, Answer::Password(password), window, cx);
                    }
                    None => this.ask_password(path, false, false, retry, window, cx),
                }
            });
        })
        .detach();
    }

    /// The password worked. Keeps it if the user asked for that.
    fn keep_password(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some((path, password)) = self.to_keep.take_if(|(kept, _)| kept == path) else {
            return;
        };
        let kept = passwords::keep(&path, &password, cx);
        cx.spawn(async move |this, cx| {
            let is_kept = kept.await;
            let _ = this.update(cx, |this, cx| match is_kept {
                true => settings::change(cx, |settings| settings.has_passwords = true),
                false => this.fail("The password couldn’t be saved.", cx),
            });
        })
        .detach();
    }

    /// Shows a problem that isn't about a job.
    pub fn fail(&mut self, reason: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.add_ended(reason.into(), State::Failed, cx);
    }

    /// Shows good news that isn't about a job.
    pub fn tell(&mut self, news: String, path: PathBuf, cx: &mut Context<Self>) {
        let notes = Vec::new();
        self.add_ended(news.into(), State::Done { path, notes }, cx);
    }

    fn add_ended(&mut self, what: SharedString, state: State, cx: &mut Context<Self>) {
        self.last_job += 1;
        self.jobs.push(Job {
            id: self.last_job,
            what,
            progress: Arc::new(Progress::new()),
            state,
            shown_from: Instant::now(),
            started: Instant::now(),
        });
        cx.notify();
    }

    /// Removes everything that has ended. Returns whether there was anything.
    pub fn dismiss_ended(&mut self) -> bool {
        let before = self.jobs.len();
        self.jobs.retain(Job::is_active);
        self.jobs.len() < before
    }

    /// Cancels a job, or removes what it left behind.
    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.jobs.retain(|job| {
            if job.id != id {
                return true;
            }
            job.progress.cancel();
            // One that works goes away when it has cleaned up.
            matches!(job.state, State::Working)
        });
        cx.notify();
    }

    /// Redraws the progress while anything goes on.
    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if std::mem::replace(&mut self.watching, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                let pause = Duration::from_millis(50);
                cx.background_executor().timer(pause).await;
                let goes_on = this.update(cx, |this, cx| {
                    cx.notify();
                    this.watching = this.is_busy();
                    this.watching
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// All jobs, one below the other, and what there is to say about updates.
    pub fn job_list(&self, colors: Colors, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let now = Instant::now();
        let is_shown = |job: &&Job| !job.is_active() || job.shown_from <= now;
        let mut shown = self.jobs.iter().filter(is_shown).peekable();
        let update = match self.quick {
            true => None,
            false => updates::message(colors, cx),
        };
        if shown.peek().is_none() && update.is_none() {
            return None;
        }
        Some(
            div()
                .id("jobs")
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(8.0))
                .p(px(8.0))
                .when(!self.quick, |list| {
                    list.max_h(px(200.0)).border_t_1().border_color(colors.line)
                })
                .overflow_y_scroll()
                .children(update)
                .children(shown.map(|job| {
                    // Once when it appears, and again when it ends.
                    let id = ("job-in", job.id * 2 + u64::from(job.is_active()));
                    motion::rise(self.job(job, colors, cx), id, 14.0)
                })),
        )
    }

    fn job(&self, job: &Job, colors: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = job.id;
        let line = card(("job", id), colors);
        let message = || div().flex_1().min_w_0().flex().flex_col().gap(px(2.0));
        let what = &job.what;
        let end = |label: &'static str, cx: &mut Context<Self>| {
            icon_button(
                ("end", id),
                "close",
                format!("{label}: {what}"),
                Some(""),
                colors,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.dismiss(id, cx);
                this.close_if_done(window, cx);
            }))
        };
        match &job.state {
            State::Waiting | State::Working => {
                let fraction = job.progress.fraction();
                let percent = fraction.map(|f| (f * 100.0) as u32);
                let how_far = match (&job.state, percent) {
                    (State::Waiting, _) => "Waiting for its turn".to_owned(),
                    (_, Some(100)) => "Finishing".to_owned(),
                    (_, Some(percent)) => match time_left(job.started.elapsed(), fraction) {
                        Some(left) => format!("{percent}%, {left} left"),
                        None => format!("{percent}%"),
                    },
                    _ => String::new(),
                };
                let name = |what: Stateful<Div>| what.flex_1().min_w_0().truncate();
                let label = div()
                    .flex()
                    .gap(px(12.0))
                    .child(match job.started.elapsed() > TOLD {
                        // Not for what is done before it can be said.
                        true => name(words(("working", id), what.clone()).announced()),
                        false => name(div().id(("working", id)).child(what.clone())),
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_size(text::sized(SMALL))
                            .text_color(colors.quiet)
                            .child(how_far),
                    );
                line.child(message().gap(px(8.0)).child(label).child(pile::progress(
                    ("progress", id),
                    what.clone(),
                    match job.state {
                        State::Waiting => Some(0.0),
                        _ => fraction,
                    },
                    match cx.reduce_motion() {
                        true => 0.5,
                        false => 0.5 - 0.5 * (job.started.elapsed().as_secs_f32() * 1.6).cos(),
                    },
                    colors,
                )))
                .child(end("Cancel", cx))
            }
            State::Done { path, notes } => {
                let path = path.clone();
                line.child(icon("done", STATUS_ICON, colors.good))
                    .child(
                        message()
                            .child(words(("done", id), what.clone()).announced().truncate())
                            .children(shown_notes(notes).map(|note| {
                                words(("notes", id), note)
                                    .text_size(text::sized(SMALL))
                                    .text_color(colors.quiet)
                            })),
                    )
                    .child(
                        button(("show", id), SHOW_RESULT, false, colors)
                            .on_click(move |_, _, cx: &mut App| cx.reveal_path(&path)),
                    )
                    .child(end("Dismiss", cx))
            }
            State::Failed => line
                .child(icon("alert", STATUS_ICON, colors.error))
                .child(message().child(words(("failed", id), what.clone()).announced_now()))
                .child(end("Dismiss", cx)),
        }
    }
}

/// What a message lies on.
pub fn card(id: impl Into<ElementId>, colors: Colors) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.0))
        .min_h(px(52.0))
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(CARD_CORNER))
        .border_1()
        .border_color(colors.line)
        .bg(colors.raised)
}

/// A guess, once there is enough to go by.
fn time_left(so_far: Duration, fraction: Option<f32>) -> Option<String> {
    let done = fraction.filter(|done| *done > 0.03)?;
    if so_far < Duration::from_secs(3) {
        return None;
    }
    let left = so_far.as_secs_f32() * (1.0 - done) / done;
    Some(match left as u64 {
        // Steps of five, so that it doesn't jump around.
        seconds @ 0..60 => format!("{} s", seconds / 5 * 5 + 5),
        seconds @ 60..3600 => format!("{} min", seconds.div_ceil(60)),
        seconds => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    })
}

/// The first few notes. An archive can cause thousands.
fn shown_notes(notes: &[String]) -> Option<String> {
    const MOST: usize = 3;
    if notes.is_empty() {
        return None;
    }
    let shown = notes.iter().take(MOST);
    let mut lines: Vec<_> = shown.map(|note| printable(note)).collect();
    if notes.len() > MOST {
        lines.push(format!("…and {} more.", notes.len() - MOST));
    }
    Some(lines.join("\n"))
}
