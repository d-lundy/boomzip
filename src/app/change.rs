//! Changing and testing the archive that is shown.

use std::path::PathBuf;
use std::sync::Arc;

use boomzip::{Archive, Change, Damage, Kind, Progress, checksum, printable};
use gpui::{Context, Window};

use super::jobs::{Finished, Locked, Turn};
use super::settings;
use super::view::{Shell, file_name, some_items};
use super::{passwords, sheet::Retry};

/// More names than this help nobody.
const MOST_NAMED: usize = 200;

impl Shell {
    /// Whether the shown archive is of a kind that can be changed.
    pub fn can_change(&self) -> bool {
        let archive = self.browser.as_ref().map(|browser| &browser.archive);
        archive.is_some_and(|archive| archive.can_change())
    }

    /// Asks which files to add to the shown folder.
    pub fn ask_additions(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let options = some_items("Add", folders, cx);
        self.ask(options, Self::add, window, cx);
    }

    /// Adds files to the shown folder.
    pub fn add(&mut self, inputs: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let settings = settings::get(cx);
        let what = match inputs.as_slice() {
            [one] => format!("Adding “{}”", file_name(one)),
            many => format!("Adding {} items", many.len()),
        };
        let change = Change::Add {
            folder: browser.folder.clone(),
            inputs,
            level: settings.level,
            leave_out: settings.left_out(),
        };
        self.change(what, change, window, cx);
    }

    /// The dragged items were dropped on a folder of their own archive.
    pub fn dropped_into(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        // They don't leave the window any more.
        self.files.stop_dragging();
        if let Some(browser) = &self.browser {
            self.move_to(browser.selected_paths(), folder, window, cx);
        }
    }

    pub fn move_to(
        &mut self,
        paths: Vec<String>,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = &self.browser else { return };
        if let Some(problem) = browser.archive.move_problem(&paths, folder) {
            return self.fail(printable(&problem), cx);
        }
        let above = |path: &String| path.rsplit_once('/').map_or("", |(above, _)| above) == folder;
        if paths.iter().all(above) {
            return;
        }
        let what = match paths.as_slice() {
            [one] => format!(
                "Moving “{}”",
                printable(one.rsplit('/').next().unwrap_or(one))
            ),
            many => format!("Moving {} items", many.len()),
        };
        let folder = folder.to_owned();
        self.change(what, Change::Move { paths, folder }, window, cx);
    }

    /// Whether the shown archive is being changed.
    pub fn is_changing(&self) -> bool {
        let is_it = |job: &super::jobs::Job| {
            let changing = self.changing.as_ref();
            job.is_active() && changing.is_some_and(|c| Arc::ptr_eq(c, &job.progress))
        };
        self.jobs.iter().any(is_it)
    }

    /// Changes the shown archive, then shows what it has become. Returns whether it has started.
    pub fn change(
        &mut self,
        what: String,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(browser) = &self.browser else {
            return false;
        };
        let archive = browser.archive.clone();
        if self.is_changing() {
            self.fail(
                "Wait until the archive has been changed, then try again.",
                cx,
            );
            return false;
        }
        self.edits.stop_saving();
        self.apply(archive, what, Arc::new(change), window, cx);
        true
    }

    fn apply(
        &mut self,
        archive: Arc<Archive>,
        what: String,
        change: Arc<Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let again = (archive.clone(), what.clone(), change.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            answer.tell(&again.0);
            this.apply(again.0, again.1, again.2, window, cx);
        });
        let path = archive.path.clone();
        let before = archive.clone();
        let done = change.clone();
        let changing = self.start(
            what,
            Turn::Now,
            move |progress| {
                let notes = archive.change(&change, progress)?;
                // The file is another one now, so this must not be cancelled any more.
                Ok((notes, archive.reopen(&Progress::new())?))
            },
            move |this, (notes, archive), window, cx| {
                let path = archive.path.clone();
                let browser = this.browser.as_mut();
                if let Some(browser) = browser.filter(|b| Arc::ptr_eq(&b.archive, &before)) {
                    browser.replace(archive);
                    let archive = browser.archive.clone();
                    this.close_preview(cx);
                    this.files.forget();
                    this.show_cursor();
                    this.edits_follow(&done, &archive, window, cx);
                }
                if this.sheet.is_none() {
                    window.focus(&this.focus, cx);
                }
                // Without notes, the list says it all.
                (!notes.is_empty()).then(|| Finished {
                    what: format!("Changed “{}”", file_name(&path)),
                    path,
                    notes,
                    is_problem: false,
                })
            },
            Some(Locked { path, retry }),
            window,
            cx,
        );
        self.changing = Some(changing);
    }

    /// Reads everything and names what is damaged.
    pub fn test_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            self.test_this(browser.archive.clone(), window, cx);
        }
    }

    fn test_this(&mut self, archive: Arc<Archive>, window: &mut Window, cx: &mut Context<Self>) {
        let path = archive.path.clone();
        let again = archive.clone();
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            answer.tell(&again);
            this.test_this(again, window, cx);
        });
        self.start(
            format!("Testing “{}”", file_name(&path)),
            Turn::InLine,
            move |progress| {
                let files = archive.entries.iter().filter(|e| e.kind != Kind::Folder);
                Ok((archive.find_damage(progress)?, files.count(), archive))
            },
            |_, (damage, count, archive), _, _| {
                Some(Finished {
                    what: tested(&file_name(&archive.path), &damage, count),
                    path: archive.path.clone(),
                    notes: Vec::new(),
                    is_problem: damage != Damage::default(),
                })
            },
            Some(Locked { path, retry }),
            window,
            cx,
        );
    }

    /// The SHA-256 of the selected file, or of the archive itself.
    pub fn find_checksum(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let file = browser.only().filter(|row| row.kind == Kind::File);
        let file = file.map(|row| browser.full_path(row));
        self.find_checksum_of(browser.archive.clone(), file, window, cx);
    }

    fn find_checksum_of(
        &mut self,
        archive: Arc<Archive>,
        file: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = archive.path.clone();
        let name = match &file {
            Some(file) => printable(file.rsplit('/').next().unwrap_or(file)),
            None => file_name(&path),
        };
        let again = (archive.clone(), file.clone());
        let retry: Retry = Box::new(move |this, answer, window, cx| {
            answer.tell(&again.0);
            this.find_checksum_of(again.0, again.1, window, cx);
        });
        self.start(
            format!("Reading “{name}”"),
            Turn::Now,
            move |progress| match &file {
                Some(file) => archive.checksum(file, progress),
                None => checksum(&archive.path, progress),
            },
            move |this, sum, window, cx| {
                this.show_checksum(name, sum, window, cx);
                None
            },
            Some(Locked { path, retry }),
            window,
            cx,
        );
    }

    pub fn forget_password(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        let path = browser.archive.path.clone();
        let forgotten = passwords::forget(&path, cx);
        cx.spawn(async move |this, cx| {
            let was_kept = forgotten.await;
            let name = file_name(&path);
            let _ = this.update(cx, |this, cx| {
                let what = match was_kept {
                    true => format!("Forgot the password for “{name}”."),
                    false => format!("No password is saved for “{name}”."),
                };
                this.tell(what, path, cx);
            });
        })
        .detach();
    }
}

fn tested(name: &str, damage: &Damage, count: usize) -> String {
    let count = match count {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    if *damage == Damage::default() {
        return format!("“{name}” is fine. Checked {count}.");
    }
    let mut lines = vec![match damage.items.len() {
        0 => format!("“{name}” is damaged."),
        1 => format!("“{name}” is damaged. This file can’t be read:"),
        n => format!("“{name}” is damaged. These {n} files can’t be read:"),
    }];
    let named = damage.items.iter().take(MOST_NAMED);
    lines.extend(named.map(|path| printable(path)));
    if let Some(more @ 1..) = damage.items.len().checked_sub(MOST_NAMED) {
        lines.push(format!("…and {more} more."));
    }
    match damage.unknown {
        0 => {}
        1 => lines.push("1 more file couldn’t be checked because of that.".into()),
        n => lines.push(format!(
            "{n} more files couldn’t be checked because of that."
        )),
    }
    lines.join("\n")
}

/// A new name for an item, checked before anything is written.
pub fn renaming(archive: &Archive, path: &str, name: &str) -> Result<Change, String> {
    match archive.rename_problem(path, name) {
        Some(problem) => Err(problem),
        None => Ok(Change::Rename {
            path: path.to_owned(),
            name: name.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_damaged_file_is_named() {
        let mut damage = Damage::default();
        assert_eq!(tested("a", &damage, 1), "“a” is fine. Checked 1 file.");
        damage.items = vec!["x/1".into(), "x/2".into()];
        damage.unknown = 3;
        assert_eq!(
            tested("a", &damage, 9),
            "“a” is damaged. These 2 files can’t be read:\nx/1\nx/2\n\
             3 more files couldn’t be checked because of that."
        );
        damage.items = vec!["y".into(); MOST_NAMED + 5];
        assert!(tested("a", &damage, 999).contains("…and 5 more."));
    }
}
