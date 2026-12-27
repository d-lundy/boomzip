//! What the app remembers between starts. Never passwords.

use std::path::PathBuf;

use boomzip::{LeaveOut, Level, MakeFormat};
use gpui::{App, Global};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub format: MakeFormat,
    pub level: Level,
    pub hide_names: bool,
    pub skip_junk: bool,
    /// Names to leave out as well, such as `*.log, temp`.
    pub leave_out: String,
    /// Moves an archive to the trash after everything in it was extracted.
    pub trash: bool,
    /// Whether a password was ever kept. Until then, the system's store is left alone.
    pub has_passwords: bool,
    /// Whether to look for new versions, once the user has said so, and when that was last, in
    /// seconds since 1970.
    pub updates: Option<bool>,
    pub looked: Option<u64>,
    /// How large text is, in percent. Without it, as large as the system says.
    pub text: Option<u16>,
    /// The archives that were opened last, newest first.
    pub recent: Vec<PathBuf>,
    /// Size of the parts. Only for one time, like the next one.
    pub split: Option<u64>,
    /// One archive for each item.
    pub separate: bool,
}

const MOST_RECENT: usize = 5;

const LEVELS: [(&str, Level); 3] = [
    ("fast", Level::Fast),
    ("normal", Level::Normal),
    ("best", Level::Best),
];

impl Settings {
    /// Lines of `name=value`. Anything unknown keeps its default, so old and damaged files work.
    fn parse(text: &str) -> Self {
        let mut all = Self::default();
        for (name, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let (name, value) = (name.trim(), value.trim());
            match name {
                "format" => {
                    // One for a single file is never kept, because it doesn't fit most things.
                    let format = MakeFormat::from_name(value).filter(|f| !f.is_single());
                    all.format = format.unwrap_or_default();
                }
                "level" => {
                    let level = LEVELS.iter().find(|(name, _)| *name == value);
                    all.level = level.map_or_else(Level::default, |(_, level)| *level);
                }
                "hide_names" => all.hide_names = value == "yes",
                "skip_junk" => all.skip_junk = value == "yes",
                "leave_out" => all.leave_out = value.into(),
                "trash" => all.trash = value == "yes",
                "updates" => all.updates = Some(value == "yes"),
                "text" => {
                    let mut known = super::text::CHOICES.iter().filter_map(|(size, _)| *size);
                    all.text = known.find(|size| size.to_string() == value);
                }
                "looked" => all.looked = value.parse().ok(),
                "has_passwords" => all.has_passwords = value == "yes",
                "recent" if all.recent.len() < MOST_RECENT => all.recent.push(value.into()),
                _ => {}
            }
        }
        all
    }

    pub fn left_out(&self) -> LeaveOut {
        LeaveOut {
            junk: self.skip_junk,
            names: LeaveOut::names_in(&self.leave_out),
        }
    }

    /// Puts an archive at the top of the recent ones.
    pub fn remember(&mut self, path: PathBuf) {
        self.recent.retain(|known| *known != path);
        self.recent.insert(0, path);
        self.recent.truncate(MOST_RECENT);
    }

    fn print(&self) -> String {
        let yes = |yes| if yes { "yes" } else { "no" };
        let level = LEVELS.iter().find(|(_, level)| *level == self.level);
        let mut text = format!(
            "format={}\nlevel={}\nhide_names={}\nskip_junk={}\ntrash={}\nhas_passwords={}\n",
            self.format.ending(),
            level.map_or("normal", |(name, _)| name),
            yes(self.hide_names),
            yes(self.skip_junk),
            yes(self.trash),
            yes(self.has_passwords),
        );
        if let Some(updates) = self.updates {
            text.push_str(&format!("updates={}\n", yes(updates)));
        }
        if let Some(percent) = self.text {
            text.push_str(&format!("text={percent}\n"));
        }
        if let Some(looked) = self.looked {
            text.push_str(&format!("looked={looked}\n"));
        }
        if !self.leave_out.trim().is_empty() {
            text.push_str(&format!("leave_out={}\n", self.leave_out.trim()));
        }
        // A name that isn't one line of text can't be kept.
        let recent = self.recent.iter().filter_map(|path| path.to_str());
        for path in recent.filter(|path| !path.contains(['\n', '\r']) && path.trim() == *path) {
            text.push_str(&format!("recent={path}\n"));
        }
        text
    }
}

/// The settings and where they are kept. Tests have no file.
#[derive(Default)]
struct Kept {
    settings: Settings,
    file: Option<PathBuf>,
}

impl Global for Kept {}

/// Reads the settings file. Without this call, settings last only until the app ends.
pub fn load(cx: &mut App) {
    let file = folder().map(|folder| folder.join("settings"));
    let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
    let settings = Settings::parse(&text.unwrap_or_default());
    cx.set_global(Kept { settings, file });
}

pub fn get(cx: &App) -> Settings {
    cx.try_global::<Kept>()
        .map(|kept| kept.settings.clone())
        .unwrap_or_default()
}

pub fn change(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let kept = cx.default_global::<Kept>();
    let before = kept.settings.clone();
    change(&mut kept.settings);
    if kept.settings == before {
        return;
    }
    if let Some(file) = &kept.file {
        // Losing a preference is not worth an error message.
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, kept.settings.print());
    }
}

fn folder() -> Option<PathBuf> {
    let from = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = |inside| Some(PathBuf::from(from("HOME")?).join(inside));
    let base = if cfg!(target_os = "macos") {
        home("Library/Application Support")
    } else if cfg!(windows) {
        from("APPDATA").map(PathBuf::from)
    } else {
        match from("XDG_CONFIG_HOME") {
            Some(folder) => Some(folder.into()),
            None => home(".config"),
        }
    };
    Some(base?.join("boomzip"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_being_saved() {
        for format in MakeFormat::ALL {
            for (_, level) in LEVELS {
                let settings = Settings {
                    format,
                    level,
                    hide_names: true,
                    skip_junk: true,
                    leave_out: "*.log, a = b".into(),
                    trash: true,
                    has_passwords: true,
                    updates: Some(true),
                    looked: Some(1_800_000_000),
                    text: Some(150),
                    recent: vec!["/a = b/c.zip".into(), "/é.7z".into()],
                    ..Settings::default()
                };
                assert_eq!(Settings::parse(&settings.print()), settings);
            }
        }
        assert_eq!(
            Settings::parse("format=.rar\nlevel\n=\0\n"),
            Settings::default()
        );
        let mut settings = Settings::default();
        for name in ["a", "b", "c", "b", "d\n", "e", "f"] {
            settings.remember(name.into());
        }
        let names = |all: &Settings| all.recent.iter().map(|p| p.display().to_string()).collect();
        let kept: Vec<String> = names(&settings);
        assert_eq!(kept, ["f", "e", "d\n", "b", "c"]);
        let kept: Vec<String> = names(&Settings::parse(&settings.print()));
        assert_eq!(kept, ["f", "e", "b", "c"]);
    }
}
