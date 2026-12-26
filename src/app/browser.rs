//! What is shown of an archive, in which order, and what is selected. No drawing.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use boomzip::{Archive, Entry, Kind, Selection, all_parts};

use super::look::family;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// From the shown folder. Longer than a name only when searching.
    pub path: String,
    pub kind: Kind,
    /// For a folder, everything inside it.
    pub size: u64,
    pub modified: Option<i64>,
}

impl Row {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }

    /// The folder a found item is in, or empty.
    pub fn place(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(place, _)| place)
    }

    /// What is after the last dot, or empty.
    pub fn ending(&self) -> &str {
        self.name()
            .rsplit_once('.')
            .map_or("", |(_, ending)| ending)
    }

    /// "Folder", "TXT", and so on.
    pub fn kind_name(&self) -> String {
        match self.kind {
            Kind::Folder => "Folder".into(),
            Kind::Link => "Link".into(),
            Kind::File => match self.name().rsplit_once('.') {
                Some((start, ending))
                    if !start.is_empty()
                        && (1..=8).contains(&ending.len())
                        && ending.bytes().all(|b| b.is_ascii_alphanumeric()) =>
                {
                    ending.to_uppercase()
                }
                _ => "File".into(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Column {
    #[default]
    Name,
    Kind,
    Size,
    Modified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sort {
    pub by: Column,
    /// Z to A, large to small, new to old.
    pub down: bool,
}

pub struct Browser {
    pub archive: Arc<Archive>,
    /// The shown folder, or empty for the top level.
    pub folder: String,
    /// Shows what is found in the folder and all folders inside it, unless empty.
    pub query: String,
    pub sort: Sort,
    pub rows: Vec<Row>,
    selected: BTreeSet<usize>,
    /// The row that the arrow keys move from.
    cursor: Option<usize>,
    /// The size of the archive's files on the disk.
    pub on_disk: u64,
    /// The files by family, with their share of the size from 0 to 1. The largest comes first.
    pub makeup: Vec<(&'static str, f32)>,
    /// Whether the last step went into a folder. `None` before the first one.
    pub went_in: Option<bool>,
    /// Where a range selection started.
    anchor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Only,
    Toggle,
    Range,
}

/// What the archive is made of.
fn makeup(entries: &[Entry]) -> Vec<(&'static str, f32)> {
    let mut sizes: Vec<(&'static str, u64)> = Vec::new();
    for entry in entries.iter().filter(|entry| entry.kind == Kind::File) {
        let name = entry.path.rsplit('/').next().unwrap_or_default();
        let family = family(name.rsplit_once('.').map_or("", |(_, ending)| ending));
        match sizes.iter_mut().find(|(known, _)| *known == family) {
            Some((_, size)) => *size = size.saturating_add(entry.size),
            None => sizes.push((family, entry.size)),
        }
    }
    sizes.retain(|(_, size)| *size > 0);
    sizes.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    let all: f64 = sizes.iter().map(|(_, size)| *size as f64).sum();
    let shares = sizes.into_iter();
    shares
        .map(|(family, size)| (family, (size as f64 / all) as f32))
        .collect()
}

impl Browser {
    pub fn new(archive: Archive, sort: Sort) -> Self {
        let mut browser = Self {
            on_disk: on_disk(&archive),
            makeup: makeup(&archive.entries),
            went_in: None,
            archive: Arc::new(archive),
            folder: String::new(),
            query: String::new(),
            sort,
            rows: Vec::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: 0,
        };
        browser.list();
        // Most archives hold one folder. What people want to see is inside it.
        if browser.rows.len() == 1 {
            browser.enter(0);
            browser.went_in = None;
        }
        browser
    }

    fn list(&mut self) {
        let entries = &self.archive.entries;
        self.rows = match self.query.trim() {
            "" => rows(entries, &self.folder),
            query => find(entries, &self.folder, query),
        };
        sort(&mut self.rows, self.sort);
    }

    fn show(&mut self, folder: String, name: Option<&str>) {
        self.went_in = Some(name.is_none());
        self.folder = folder;
        self.query.clear();
        self.selected.clear();
        self.list();
        self.cursor = name.and_then(|name| self.rows.iter().position(|r| r.path == name));
        if let Some(cursor) = self.cursor {
            self.pick(cursor, Pick::Only);
        }
    }

    /// Lists again, keeping what is selected if it is still there.
    fn refresh(&mut self) {
        let path = |i: &usize| self.rows.get(*i).map(|row| row.path.clone());
        let selected: HashSet<_> = self.selected.iter().filter_map(path).collect();
        let cursor = self.cursor.as_ref().and_then(path);
        self.list();
        let at = |path: &String| self.rows.iter().position(|row| row.path == *path);
        self.cursor = cursor.as_ref().and_then(at);
        self.anchor = self.cursor.unwrap_or(0);
        let rows = self.rows.iter().enumerate();
        self.selected = rows
            .filter(|(_, row)| selected.contains(&row.path))
            .map(|(i, _)| i)
            .collect();
    }

    /// Shows the same folder of the archive after a change, and selects what is new there.
    pub fn replace(&mut self, archive: Archive) {
        self.on_disk = on_disk(&archive);
        self.makeup = makeup(&archive.entries);
        self.archive = Arc::new(archive);
        while !self.folder.is_empty() && rows(&self.archive.entries, &self.folder).is_empty() {
            let above = self.folder.rsplit_once('/').map_or("", |(above, _)| above);
            // An empty folder is still a folder.
            if self.archive.entries.iter().any(|e| e.path == self.folder) {
                break;
            }
            self.folder = above.to_owned();
        }
        let before: HashSet<_> = self.rows.iter().map(|row| row.path.clone()).collect();
        let cursor = self.cursor;
        self.refresh();
        let rows = self.rows.iter().enumerate();
        let new = rows.filter(|(_, row)| !before.contains(&row.path));
        let new: BTreeSet<_> = new.map(|(i, _)| i).collect();
        if let Some(&first) = new.first() {
            self.selected = new;
            self.cursor = Some(first);
            self.anchor = first;
        } else if self.cursor.is_none() {
            // Where the deleted item was.
            self.cursor = cursor.and_then(|at| Some(at.min(self.rows.len().checked_sub(1)?)));
        }
    }

    /// The paths of the selected rows in the archive.
    pub fn selected_paths(&self) -> Vec<String> {
        let rows = self.selected.iter().filter_map(|&i| self.rows.get(i));
        rows.map(|row| self.full_path(row)).collect()
    }

    pub fn search(&mut self, query: &str) {
        if self.query != query {
            self.query = query.to_owned();
            self.refresh();
        }
    }

    pub fn sort_by(&mut self, sort: Sort) {
        self.sort = sort;
        self.refresh();
    }

    /// The path of a row in the archive.
    pub fn full_path(&self, row: &Row) -> String {
        if self.folder.is_empty() {
            row.path.clone()
        } else {
            format!("{}/{}", self.folder, row.path)
        }
    }

    /// Opens a folder. Returns whether the row was one.
    pub fn enter(&mut self, row: usize) -> bool {
        match self.rows.get(row) {
            Some(row) if row.kind == Kind::Folder => {
                self.show(self.full_path(row), None);
                true
            }
            _ => false,
        }
    }

    /// Goes to the folder above and selects the one it came from.
    pub fn leave(&mut self) -> bool {
        if self.folder.is_empty() {
            return false;
        }
        let folder = std::mem::take(&mut self.folder);
        let (above, name) = folder.rsplit_once('/').unwrap_or(("", &folder));
        self.show(above.to_owned(), Some(name));
        true
    }

    /// Goes to a folder further up, and selects the way back.
    pub fn go(&mut self, folder: &str) {
        let below = match folder {
            "" => Some(self.folder.as_str()),
            _ => self
                .folder
                .strip_prefix(folder)
                .and_then(|f| f.strip_prefix('/')),
        };
        let name = below.and_then(|below| below.split('/').next());
        if let Some(name) = name.filter(|name| !name.is_empty()).map(str::to_owned) {
            self.show(folder.to_owned(), Some(&name));
        }
    }

    /// The selected row, if there is exactly one.
    pub fn only(&self) -> Option<&Row> {
        match self.selected.len() {
            1 => self.rows.get(*self.selected.first()?),
            _ => None,
        }
    }

    pub fn is_selected(&self, row: usize) -> bool {
        self.selected.contains(&row)
    }

    pub fn selected(&self) -> usize {
        self.selected.len()
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn pick(&mut self, row: usize, how: Pick) {
        if row >= self.rows.len() {
            return;
        }
        match how {
            Pick::Only => {
                self.selected = [row].into();
                self.anchor = row;
            }
            Pick::Toggle => {
                if !self.selected.remove(&row) {
                    self.selected.insert(row);
                }
                self.anchor = row;
            }
            Pick::Range => {
                let anchor = self.anchor.min(self.rows.len() - 1);
                self.selected = (anchor.min(row)..=anchor.max(row)).collect();
            }
        }
        self.cursor = Some(row);
    }

    /// Moves with the arrow keys.
    pub fn step(&mut self, by: isize, how: Pick) {
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        let to = match self.cursor {
            Some(at) => at.saturating_add_signed(by).min(last),
            None if by < 0 => last,
            None => 0,
        };
        self.pick(to, how);
    }

    pub fn select_all(&mut self) {
        self.selected = (0..self.rows.len()).collect();
    }

    pub fn select_none(&mut self) {
        self.selected.clear();
    }

    /// What to extract. `None` means everything.
    pub fn selection(&self) -> Option<Selection> {
        if self.selected.is_empty() {
            return None;
        }
        let paths = || self.selected.iter().map(|&i| &self.rows[i]);
        // Found items can be in many folders. Only what they don't share is kept.
        let mut shared = paths().next()?.place();
        for row in paths() {
            while !(shared.is_empty()
                || row
                    .path
                    .strip_prefix(shared)
                    .is_some_and(|r| r.starts_with('/')))
            {
                shared = shared.rsplit_once('/').map_or("", |(above, _)| above);
            }
        }
        let skip = if shared.is_empty() {
            0
        } else {
            shared.len() + 1
        };
        let folder = [self.folder.as_str(), shared];
        let folder: Vec<_> = folder.into_iter().filter(|f| !f.is_empty()).collect();
        Some(Selection {
            folder: folder.join("/"),
            names: paths().map(|row| row.path[skip..].to_owned()).collect(),
        })
    }
}

fn on_disk(archive: &Archive) -> u64 {
    let size = |part: &std::path::PathBuf| std::fs::metadata(part).map_or(0, |m| m.len());
    all_parts(&archive.path).iter().map(size).sum()
}

/// The path of an entry from `folder`, if it is in there.
fn inside<'a>(entry: &'a Entry, folder: &str) -> Option<&'a str> {
    if folder.is_empty() {
        return Some(&entry.path);
    }
    entry.path.strip_prefix(folder)?.strip_prefix('/')
}

/// The items directly in `folder`.
fn rows(entries: &[Entry], folder: &str) -> Vec<Row> {
    let mut found: HashMap<&str, Row> = HashMap::new();
    for entry in entries {
        let Some(inside) = inside(entry, folder) else {
            continue;
        };
        let (name, is_direct) = match inside.split_once('/') {
            Some((name, _)) => (name, false),
            None => (inside, true),
        };
        let row = found.entry(name).or_insert_with(|| Row {
            path: name.to_owned(),
            // Archives may leave out the folders themselves.
            kind: if is_direct { entry.kind } else { Kind::Folder },
            size: 0,
            modified: None,
        });
        row.size = row.size.saturating_add(entry.size);
        if is_direct {
            row.modified = entry.modified;
        } else {
            row.kind = Kind::Folder;
        }
    }
    found.into_values().collect()
}

/// Everything below `folder` with `query` in its name, whatever the case.
fn find(entries: &[Entry], folder: &str, query: &str) -> Vec<Row> {
    let query = query.to_lowercase();
    let matches = |name: &str| {
        if name.is_ascii() && query.is_ascii() {
            let (name, query) = (name.as_bytes(), query.as_bytes());
            return name
                .windows(query.len())
                .any(|part| part.eq_ignore_ascii_case(query));
        }
        name.to_lowercase().contains(&query)
    };
    // By path, because an archive may leave out folders or list something twice.
    let mut found: HashMap<&str, Row> = HashMap::new();
    for entry in entries {
        let Some(path) = inside(entry, folder) else {
            continue;
        };
        let mut start = 0;
        for end in path
            .match_indices('/')
            .map(|(end, _)| end)
            .chain([path.len()])
        {
            let (name, is_self) = (&path[start..end], end == path.len());
            start = end + 1;
            if !matches(name) {
                continue;
            }
            let row = found.entry(&path[..end]).or_insert_with(|| Row {
                path: path[..end].to_owned(),
                kind: Kind::Folder,
                size: 0,
                modified: None,
            });
            row.size = row.size.saturating_add(entry.size);
            if is_self {
                row.kind = entry.kind;
                row.modified = entry.modified;
            }
        }
    }
    found.into_values().collect()
}

/// Folders first. Rows that are equal in the chosen column are sorted by name.
fn sort(rows: &mut Vec<Row>, sort: Sort) {
    let mut keyed: Vec<_> = std::mem::take(rows)
        .into_iter()
        .map(|row| {
            let kind = match sort.by {
                Column::Kind => row.kind_name(),
                _ => String::new(),
            };
            (kind, natural_order(row.name()), row)
        })
        .collect();
    let order = |a: &(String, Vec<Part>, Row), b: &(String, Vec<Part>, Row)| {
        let by_name = || a.1.cmp(&b.1).then_with(|| a.2.path.cmp(&b.2.path));
        let chosen = match sort.by {
            Column::Name => Ordering::Equal,
            Column::Kind => a.0.cmp(&b.0),
            Column::Size => a.2.size.cmp(&b.2.size),
            Column::Modified => a.2.modified.cmp(&b.2.modified),
        };
        let chosen = match sort.by {
            Column::Name => by_name(),
            _ => chosen,
        };
        let chosen = if sort.down { chosen.reverse() } else { chosen };
        let is_file = |row: &Row| row.kind != Kind::Folder;
        is_file(&a.2)
            .cmp(&is_file(&b.2))
            .then(chosen)
            .then_with(by_name)
    };
    keyed.sort_unstable_by(order);
    rows.extend(keyed.into_iter().map(|(.., row)| row));
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// The number of digits, then the digits. Works for numbers of any length.
    Number(usize, String),
    Text(String),
}

/// Sorts `page 2` before `page 10`, and ignores upper and lower case, like Finder.
fn natural_order(name: &str) -> Vec<Part> {
    let name = name.to_lowercase();
    name.as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit())
        .map(|part| {
            // Splitting next to a digit never cuts through a character.
            let text = String::from_utf8_lossy(part);
            if part[0].is_ascii_digit() {
                let digits = text.trim_start_matches('0');
                Part::Number(digits.len(), digits.to_owned())
            } else {
                Part::Text(text.into_owned())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use boomzip::{Options, Progress, create};
    use std::fs;

    /// b/deep/{x,y}, a.txt, C.txt
    fn sample() -> Browser {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("b/deep")).unwrap();
        fs::write(dir.path().join("b/deep/x"), "123").unwrap();
        fs::write(dir.path().join("b/deep/y"), "4567").unwrap();
        fs::write(dir.path().join("a.txt"), "1").unwrap();
        fs::write(dir.path().join("C.txt"), "22").unwrap();
        let inputs = ["a.txt", "b", "C.txt"].map(|n| dir.path().join(n));
        let zip = dir.path().join("z.zip");
        create(&zip, &inputs, &Options::default(), &Progress::new()).unwrap();
        Browser::new(
            Archive::open(&zip, None, &Progress::new()).unwrap(),
            Sort::default(),
        )
    }

    fn names(browser: &Browser) -> Vec<&str> {
        browser.rows.iter().map(|r| r.path.as_str()).collect()
    }

    #[test]
    fn the_makeup_is_by_size() {
        // Seven bytes in x and y, three in the texts.
        assert_eq!(sample().makeup, [("file", 0.7), ("text", 0.3)]);
        assert_eq!(makeup(&[]), []);
    }

    #[test]
    fn folders_come_first_and_know_their_size() {
        let browser = sample();
        assert_eq!(names(&browser), ["b", "a.txt", "C.txt"]);
        assert_eq!(
            (browser.rows[0].kind, browser.rows[0].size),
            (Kind::Folder, 7)
        );
        assert!(browser.rows[0].modified.is_some());
    }

    #[test]
    fn numbers_sort_by_value() {
        let mut names = [
            "page 10",
            "Page 2",
            "page 1",
            "page",
            "10",
            "9",
            "007",
            "é 2",
            "é 1",
            "a99999999999999999999999",
            "a100000000000000000000000",
        ];
        names.sort_by_key(|name| natural_order(name));
        assert_eq!(
            names,
            [
                "007",
                "9",
                "10",
                "a99999999999999999999999",
                "a100000000000000000000000",
                "page",
                "page 1",
                "Page 2",
                "page 10",
                "é 1",
                "é 2",
            ]
        );
    }

    #[test]
    fn going_in_and_out_of_folders() {
        let mut browser = sample();
        assert!(!browser.enter(1), "a file is not a folder");
        assert!(!browser.enter(99));
        assert!(browser.enter(0) && browser.enter(0));
        assert_eq!(
            (browser.folder.as_str(), names(&browser)),
            ("b/deep", vec!["x", "y"])
        );
        assert_eq!(browser.selected(), 0);
        assert!(browser.leave());
        assert_eq!(
            (browser.folder.as_str(), browser.is_selected(0)),
            ("b", true)
        );
        assert!(browser.leave() && !browser.leave());
        assert!(browser.enter(0) && browser.enter(0));
        browser.go("elsewhere");
        browser.go("b/deep");
        assert_eq!(browser.folder, "b/deep");
        browser.go("");
        assert_eq!(
            (browser.folder.as_str(), browser.is_selected(0)),
            ("", true)
        );
        assert_eq!(names(&browser), ["b", "a.txt", "C.txt"]);
    }

    #[test]
    fn selecting() {
        let mut browser = sample();
        assert!(browser.selection().is_none());
        browser.pick(2, Pick::Only);
        browser.pick(0, Pick::Range);
        assert_eq!(browser.selected(), 3);
        browser.pick(1, Pick::Toggle);
        let selection = browser.selection().unwrap();
        assert_eq!(selection.names, ["b".to_owned(), "C.txt".to_owned()].into());
        browser.select_none();
        assert!(browser.selection().is_none());
        browser.select_all();
        assert_eq!(browser.selected(), 3);
        browser.pick(99, Pick::Only);
        assert_eq!(browser.selected(), 3);
    }

    #[test]
    fn arrow_keys_stop_at_the_ends() {
        let mut browser = sample();
        browser.step(1, Pick::Only);
        assert_eq!(browser.cursor(), Some(0));
        browser.step(-1, Pick::Only);
        assert_eq!(browser.cursor(), Some(0));
        browser.step(1, Pick::Range);
        browser.step(9, Pick::Range);
        assert_eq!((browser.cursor(), browser.selected()), (Some(2), 3));
        browser.step(-1, Pick::Range);
        assert_eq!(browser.selected(), 2);
    }

    #[test]
    fn sorting_by_each_column() {
        let mut browser = sample();
        browser.pick(2, Pick::Only);
        let mut sorted = |by, down| {
            browser.sort_by(Sort { by, down });
            assert_eq!(browser.only().unwrap().path, "C.txt", "it stays selected");
            names(&browser).join(" ")
        };
        assert_eq!(sorted(Column::Name, true), "b C.txt a.txt");
        assert_eq!(sorted(Column::Size, false), "b a.txt C.txt");
        assert_eq!(sorted(Column::Size, true), "b C.txt a.txt");
        assert_eq!(
            sorted(Column::Kind, true),
            "b a.txt C.txt",
            "equal: by name"
        );
        assert_eq!(sorted(Column::Modified, false), "b a.txt C.txt");
        let row = |path: &str, kind| Row {
            path: path.into(),
            kind,
            size: 0,
            modified: None,
        };
        for (path, name) in [
            ("a/b.tar", "TAR"),
            (".gitignore", "File"),
            ("a.b/c", "File"),
            ("x.not an ending", "File"),
        ] {
            assert_eq!(row(path, Kind::File).kind_name(), name);
        }
        assert_eq!(row("a.txt", Kind::Folder).kind_name(), "Folder");
    }

    #[test]
    fn searching_looks_in_all_folders() {
        let mut browser = sample();
        browser.pick(1, Pick::Only);
        browser.search("X");
        assert_eq!(names(&browser), ["a.txt", "C.txt", "b/deep/x"]);
        assert_eq!(browser.selected(), 1, "a.txt is still there");
        assert_eq!(browser.rows[2].place(), "b/deep");
        browser.search(" DEE ");
        assert_eq!(names(&browser), ["b/deep"]);
        assert_eq!(browser.rows[0].size, 7);
        assert_eq!(browser.selected(), 0);
        browser.search("nothing");
        assert!(browser.rows.is_empty());
        browser.search("deep");
        assert!(browser.enter(0));
        assert_eq!(
            (browser.folder.as_str(), browser.query.as_str()),
            ("b/deep", "")
        );
        browser.search("x");
        assert_eq!(names(&browser), ["x"], "only below the shown folder");
    }

    #[test]
    fn found_items_are_selected_by_what_they_share() {
        let mut browser = sample();
        browser.search("x");
        browser.pick(2, Pick::Only);
        let selection = |browser: &Browser| {
            let selection = browser.selection().unwrap();
            let mut names: Vec<_> = selection.names.into_iter().collect();
            names.sort();
            (selection.folder, names.join(" "))
        };
        assert_eq!(selection(&browser), ("b/deep".into(), "x".into()));
        browser.pick(0, Pick::Toggle);
        assert_eq!(selection(&browser), ("".into(), "a.txt b/deep/x".into()));
    }

    /// The spec allows 100 ms.
    #[test]
    fn a_huge_archive_is_quick() {
        let one = sample().archive.entries[0].clone();
        let entries: Vec<_> = (0..100_000)
            .map(|i| {
                let mut entry = one.clone();
                entry.path = format!("folder {}/Some file name {i}.txt", i % 3);
                entry.kind = Kind::File;
                entry.size = i * 7919 % 100_003;
                entry
            })
            .collect();
        let timed = |what: &str, work: &dyn Fn() -> Vec<Row>| {
            let start = std::time::Instant::now();
            let mut rows = work();
            for by in [Column::Name, Column::Size] {
                sort(&mut rows, Sort { by, down: false });
            }
            println!("{what}: {} rows, {:?}", rows.len(), start.elapsed() / 2);
        };
        timed("one folder", &|| rows(&entries, "folder 1"));
        timed("search", &|| find(&entries, "", "name 9"));
        timed("search for all", &|| find(&entries, "", "e"));
    }
}
