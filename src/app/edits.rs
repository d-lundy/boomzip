//! Files that were opened in other apps, and may be changed there. The archive only gets the
//! changes if the user agrees.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use boomzip::{Archive, Change, Kind, printable};
use gpui::{Context, Window};

use super::settings;
use super::sheet::Sheet;
use super::view::Shell;

/// How often to look for changes, while the window is in front.
const PAUSE: Duration = Duration::from_millis(500);

/// Tells one state of a file from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp(u64, Option<SystemTime>);

/// Nothing while another app is replacing the file.
fn stamp(copy: &Path) -> Option<Stamp> {
    let meta = fs::metadata(copy).ok().filter(|meta| meta.is_file())?;
    Some(Stamp(meta.len(), meta.modified().ok()))
}

struct Edit {
    /// In the archive.
    path: String,
    copy: PathBuf,
    /// What the archive has, or what the user didn't want.
    known: Stamp,
    /// The user was asked about this, and may still decide.
    asked: Option<Stamp>,
    /// What was there the last time.
    seen: Option<Stamp>,
}

impl Edit {
    fn changed(&self) -> Option<Stamp> {
        stamp(&self.copy).filter(|now| *now != self.known)
    }
}

/// What to do once the changes are in the archive, or given up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum After {
    Stay,
    Close,
    Open(PathBuf),
}

/// Changes on their way into the archive.
struct Saving {
    /// The copies as they were before.
    copies: Vec<(PathBuf, Stamp)>,
    after: After,
}

/// All opened files of the shown archive.
#[derive(Default)]
pub struct Edits {
    all: Vec<Edit>,
    saving: Option<Saving>,
    is_watching: bool,
}

impl Edits {
    /// Paths in the archive.
    fn changed(&self) -> Vec<String> {
        let changed = self.all.iter().filter(|edit| edit.changed().is_some());
        changed.map(|edit| edit.path.clone()).collect()
    }

    pub fn has_changes(&self) -> bool {
        self.all.iter().any(|edit| edit.changed().is_some())
    }

    /// The copy that another app may have open.
    pub fn copy_of(&self, path: &str) -> Option<PathBuf> {
        let edit = self.all.iter().find(|edit| edit.path == path)?;
        edit.copy.is_file().then(|| edit.copy.clone())
    }

    /// Another change of the archive starts, so nothing happens after it.
    pub fn stop_saving(&mut self) {
        self.saving = None;
    }

    /// The user doesn't want the changes of now.
    fn refuse(&mut self) {
        for edit in &mut self.all {
            edit.known = edit.changed().unwrap_or(edit.known);
        }
    }

    /// From now on changes would get lost, so other apps should offer to save elsewhere.
    fn forget(&mut self) {
        for edit in self.all.drain(..) {
            lock(&edit.copy);
        }
        self.saving = None;
    }

    /// The archive was changed, and is this one now.
    fn follow(&mut self, change: &Change, archive: &Archive) {
        if let Change::Rename { path, name } = change {
            let new = match path.rsplit_once('/') {
                Some((folder, _)) => format!("{folder}/{name}"),
                None => name.clone(),
            };
            for edit in &mut self.all {
                match edit.path.strip_prefix(path.as_str()) {
                    Some("") => edit.path = new.clone(),
                    Some(rest) if rest.starts_with('/') => edit.path = format!("{new}{rest}"),
                    _ => {}
                }
            }
        }
        let is_there = |edit: &mut Edit| {
            let mut files = archive.entries.iter().filter(|e| e.kind == Kind::File);
            let is_there = files.any(|entry| entry.path == edit.path);
            if !is_there {
                lock(&edit.copy);
            }
            is_there
        };
        self.all.retain_mut(is_there);
    }
}

/// Makes a copy read-only.
pub fn lock(copy: &Path) {
    if let Ok(meta) = fs::metadata(copy) {
        let mut permissions = meta.permissions();
        permissions.set_readonly(true);
        let _ = fs::set_permissions(copy, permissions);
    }
}

/// The other app may save. The archive can say that a file is read-only.
pub fn unlock(copy: &Path) {
    if let Ok(meta) = fs::metadata(copy) {
        let mut permissions = meta.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(permissions.mode() | 0o600);
        }
        #[cfg(not(unix))]
        #[allow(
            clippy::permissions_set_readonly_false,
            reason = "this is about Windows"
        )]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(copy, permissions);
    }
}

impl Shell {
    /// Another app has this copy open now, and may change it.
    pub fn follow_edits(
        &mut self,
        path: String,
        copy: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(known) = stamp(&copy) else { return };
        self.edits.all.retain(|edit| edit.path != path);
        self.edits.all.push(Edit {
            path,
            copy,
            known,
            asked: None,
            seen: None,
        });
        if std::mem::replace(&mut self.edits.is_watching, true) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(PAUSE).await;
                let goes_on = this.update_in(cx, |this, window, cx| {
                    if window.is_window_active() {
                        this.look_for_edits(window, cx);
                    }
                    this.edits.is_watching = !this.edits.all.is_empty();
                    this.edits.is_watching
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Asks about files that have changed since the last question.
    fn look_for_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() || self.is_changing() || self.closing {
            return;
        }
        let mut has_news = false;
        for edit in &mut self.edits.all {
            let now = edit.changed();
            // The other app may still be writing.
            let is_done = now == edit.seen;
            edit.seen = now;
            has_news |= now.is_some() && is_done && now != edit.asked;
        }
        if has_news {
            self.ask_update(After::Stay, window, cx);
        }
    }

    fn ask_update(&mut self, after: After, window: &mut Window, cx: &mut Context<Self>) {
        for edit in &mut self.edits.all {
            edit.asked = edit.changed();
        }
        let files = self.edits.changed();
        self.show_sheet_first(Sheet::Update { files, after }, window, cx);
    }

    /// Whether the shown archive can be left now. Otherwise asks first, or waits, and then does
    /// `after` by itself.
    pub fn may_leave(&mut self, after: After, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_changing()
            && let Some(saving) = &mut self.edits.saving
        {
            saving.after = after;
            return false;
        }
        if !self.edits.has_changes() {
            return true;
        }
        if let Some(Sheet::Update { after: before, .. }) = &mut self.sheet {
            *before = after;
        } else {
            self.ask_update(after, window, cx);
        }
        false
    }

    /// The answer was yes.
    pub fn save_edits(&mut self, after: After, window: &mut Window, cx: &mut Context<Self>) {
        // They may have changed again since the question.
        let changed = self.edits.all.iter().filter_map(|edit| {
            let now = edit.changed()?;
            Some((edit.path.clone(), edit.copy.clone(), now))
        });
        let changed: Vec<_> = changed.collect();
        if changed.is_empty() {
            return self.go_on(after, window, cx);
        }
        let what = match changed.as_slice() {
            [(path, ..)] => {
                let name = path.rsplit('/').next().unwrap_or_default();
                format!("Updating “{}”", printable(name))
            }
            many => format!("Updating {} files", many.len()),
        };
        let files = changed.iter();
        let change = Change::Update {
            files: files
                .map(|(p, copy, _)| (p.clone(), copy.clone()))
                .collect(),
            level: settings::get(cx).level,
        };
        if self.change(what, change, window, cx) {
            let copies = changed.into_iter().map(|(_, copy, now)| (copy, now));
            self.edits.saving = Some(Saving {
                copies: copies.collect(),
                after,
            });
        }
    }

    /// The answer was no.
    pub fn refuse_edits(&mut self, after: After, window: &mut Window, cx: &mut Context<Self>) {
        self.edits.refuse();
        self.go_on(after, window, cx);
    }

    /// The shown archive was changed.
    pub fn edits_follow(
        &mut self,
        change: &Change,
        archive: &Arc<Archive>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edits.follow(change, archive);
        let Some(saving) = self.edits.saving.take() else {
            return;
        };
        for edit in &mut self.edits.all {
            let saved = saving.copies.iter().find(|(copy, _)| *copy == edit.copy);
            edit.known = saved.map_or(edit.known, |(_, stamp)| *stamp);
        }
        self.go_on(saving.after, window, cx);
    }

    fn go_on(&mut self, after: After, window: &mut Window, cx: &mut Context<Self>) {
        match after {
            After::Stay => {}
            // Not now: this window is in use.
            After::Close => cx.defer_in(window, |this, window, cx| this.close(window, cx)),
            After::Open(path) => self.open(path, window, cx),
        }
    }

    /// Another archive is shown now, or none.
    pub fn forget_edits(&mut self) {
        self.edits.forget();
    }
}
