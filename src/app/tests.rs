//! Drives the window with keys, clicks and dropped files.

use std::fs;
use std::path::{Path, PathBuf};

use boomzip::{Archive, Level, MakeFormat, Options, Password, Progress, create};
use gpui::{
    Entity, ExternalPaths, FileDropEvent, TestAppContext, VisualTestContext, point, px, size,
};
use tempfile::{TempDir, tempdir};

use super::browser::Pick;
use super::jobs::State;
use super::look::BAR;
use super::preview::Content;
use super::sheet::Sheet;
use super::view::{HEAD, MENU_ROW, ROW, Shell, TOOLS};
use super::*;

/// What `s.zip` shows at first.
const INSIDE: [&str; 3] = ["in", "a.txt", "b.txt"];

struct Test {
    dir: TempDir,
}

impl Test {
    /// `s.zip` with `s/a.txt`, `s/b.txt` and `s/in/c.txt`.
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let tree = dir.path().join("s");
        fs::create_dir_all(tree.join("in")).unwrap();
        for name in ["a.txt", "b.txt", "in/c.txt"] {
            fs::write(tree.join(name), name).unwrap();
        }
        let test = Self { dir };
        create(
            &test.path("s.zip"),
            &[tree],
            &Options::default(),
            &Progress::new(),
        )
        .unwrap();
        test
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|item| item.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(set_up);
    let (shell, cx) = cx.add_window_view(Shell::new);
    cx.simulate_resize(size(px(640.0), px(440.0)));
    cx.run_until_parked();
    (shell, cx)
}

/// `cmd` stands for Ctrl outside macOS.
fn keys(cx: &mut VisualTestContext, keys: &str) {
    let keys = if cfg!(target_os = "macos") {
        keys.to_owned()
    } else {
        keys.replace("cmd", "ctrl")
    };
    cx.simulate_keystrokes(&keys);
}

/// Presses Return and lets it go. Buttons react to the second.
fn press_return(cx: &mut VisualTestContext) {
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

/// Lets background work finish.
fn wait(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    for _ in 0..100 {
        if !matches!(shell.read_with(cx, |s, _| status(s)).as_str(), "working") {
            return;
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(60));
        cx.run_until_parked();
    }
    panic!("the work never ended");
}

fn status(shell: &Shell) -> String {
    if shell.is_busy() {
        return "working".into();
    }
    match shell.jobs.last() {
        None => "idle".into(),
        Some(job) => match &job.state {
            State::Done { path, .. } => format!("done {}", name(path)),
            _ => format!("failed {}", job.what()),
        },
    }
}

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

fn state(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |shell, _| status(shell))
}

fn rows(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        let browser = shell.browser.as_ref().expect("an archive is open");
        browser.rows.iter().map(|row| row.path.clone()).collect()
    })
}

fn open(shell: &Entity<Shell>, path: PathBuf, cx: &mut VisualTestContext) {
    shell.update_in(cx, |shell, window, cx| shell.open(path, window, cx));
    wait(shell, cx);
}

fn drop_files(shell: &Entity<Shell>, paths: &[PathBuf], cx: &mut VisualTestContext) {
    let position = point(px(300.0), px(150.0));
    let paths = ExternalPaths(paths.iter().cloned().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    wait(shell, cx);
}

/// Everything a screen reader can find. Also checks that it can make sense of it.
fn spoken(cx: &mut VisualTestContext) -> String {
    let all = tree(cx);
    let nodes: serde_json::Value = serde_json::from_str(&all).unwrap();
    for (id, node) in nodes["nodes"].as_object().unwrap() {
        let about = &node["aria"];
        let says = |what: &str| about[what].as_str().is_some_and(|text| !text.is_empty());
        let can = |what: &str| {
            let actions = about["on_action"].as_array();
            actions.is_some_and(|actions| actions.iter().any(|action| action == what))
        };
        match about["role"].as_str().unwrap() {
            // Windows and Linux take the name of a label from its value.
            "Label" => assert!(says("value"), "says nothing: {node}"),
            _ if can("Click") || can("Focus") => assert!(says("label"), "no name: {node}"),
            _ => {}
        }
        if nodes["gpui_focus"] == id.as_str() {
            assert!(says("label"), "has the focus, but no name: {node}");
        }
    }
    all
}

fn tree(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, _| window.debug_a11y_tree_json())
        .unwrap()
}

/// What is on in each group of choices, the last in the alphabet first.
fn chosen(cx: &mut VisualTestContext) -> Vec<String> {
    let all: serde_json::Value = serde_json::from_str(&spoken(cx)).unwrap();
    let nodes = all["nodes"].as_object().unwrap();
    let mut groups: Vec<_> = nodes
        .values()
        .filter(|node| node["aria"]["role"] == "RadioGroup")
        .filter_map(|group| {
            let choices = group["children"].as_array()?;
            let about = |id: &serde_json::Value| &nodes[id.as_str().unwrap()]["aria"];
            let on = choices.iter().map(about).find(|c| c["toggled"] == "True")?;
            Some((&group["aria"]["label"], on["label"].as_str()?.to_owned()))
        })
        .collect();
    groups.sort_by_key(|(name, _)| std::cmp::Reverse(name.as_str()));
    groups.into_iter().map(|(_, on)| on).collect()
}

/// What a screen reader reads after a key was pressed.
fn read_out(cx: &mut VisualTestContext) -> String {
    let all: serde_json::Value = serde_json::from_str(&spoken(cx)).unwrap();
    let at = match &all["active_descendant_focus"] {
        serde_json::Value::Null => &all["gpui_focus"],
        at => at,
    };
    let node = &all["nodes"][at.as_str().unwrap_or("nothing has the focus")]["aria"];
    node["label"].as_str().unwrap_or_default().to_owned()
}

#[gpui::test]
fn keys_browse_and_extract_a_selection(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    assert_eq!(rows(&shell, cx), INSIDE, "a single folder is opened");
    keys(cx, "cmd-up");
    assert_eq!(rows(&shell, cx), ["s"]);
    keys(cx, "enter down down cmd-e");
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done a.txt");
    assert_eq!(fs::read(test.path("a.txt")).unwrap(), b"a.txt");

    // Everything, next to the folder that is already there.
    keys(cx, "escape");
    assert_eq!(state(&shell, cx), "idle");
    keys(cx, "escape cmd-e");
    wait(&shell, cx);
    assert!(spoken(cx).contains("“s” already exists"));
    assert_eq!(test.names(), ["a.txt", "s", "s.zip"]);
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done s 2");
    assert_eq!(fs::read(test.path("s 2/in/c.txt")).unwrap(), b"in/c.txt");
    assert_eq!(test.names(), ["a.txt", "s", "s 2", "s.zip"]);

    // Escape leaves everything as it is.
    fs::write(test.path("s/old"), "old").unwrap();
    keys(cx, "cmd-e");
    wait(&shell, cx);
    keys(cx, "escape");
    wait(&shell, cx);
    assert!(test.path("s/old").exists());
    assert!(!sheet_is_open(&shell, cx));
    // The other button replaces it.
    keys(cx, "cmd-e");
    wait(&shell, cx);
    keys(cx, "tab");
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done s");
    assert!(!test.path("s/old").exists());
    assert_eq!(fs::read(test.path("s/in/c.txt")).unwrap(), b"in/c.txt");
    assert_eq!(test.names(), ["a.txt", "s", "s 2", "s.zip"]);
}

#[gpui::test]
fn extracting_to_a_chosen_folder(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::create_dir(test.path("other")).unwrap();
    let (shell, cx) = window(cx);
    keys(cx, "cmd-shift-e");
    assert!(
        !cx.did_prompt_for_paths(),
        "there is nothing to extract yet"
    );
    open(&shell, test.path("s.zip"), cx);

    keys(cx, "cmd-shift-e");
    cx.simulate_path_prompt_response(|_| None);
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "idle");

    keys(cx, "cmd-shift-e");
    let other = test.path("other");
    cx.simulate_path_prompt_response(move |_| Some(vec![other]));
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done s");
    assert!(test.path("other/s/a.txt").exists());
}

#[gpui::test]
fn dropped_files_are_compressed(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    drop_files(&shell, &[test.path("s/a.txt"), test.path("s/in")], cx);
    assert!(spoken(cx).contains("Compress 2 items"));
    // The name comes first, and all of it is replaced by typing.
    keys(cx, "tab cmd-a");
    cx.simulate_input("a/b");
    keys(cx, "enter");
    assert!(spoken(cx).contains("can’t contain slashes"));
    keys(cx, "cmd-a");
    cx.simulate_input(" ");
    keys(cx, "enter");
    assert!(spoken(cx).contains("needs a name"));
    // Into another folder.
    keys(cx, "tab");
    press_return(cx);
    let folder = test.path("");
    cx.simulate_path_prompt_response(move |_| Some(vec![folder]));
    cx.run_until_parked();
    keys(cx, "shift-tab cmd-a");
    cx.simulate_input("new");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done new.zip");
    let archive = Archive::open(&test.path("new.zip"), None, &Progress::new()).unwrap();
    let paths: Vec<_> = archive.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["a.txt", "in", "in/c.txt"]);
    assert!(spoken(cx).contains("Created “new.zip”"));

    // Nothing is replaced. The ending may be typed as well.
    let before = fs::read(test.path("new.zip")).unwrap();
    drop_files(&shell, &[test.path("s")], cx);
    keys(cx, "tab cmd-a");
    cx.simulate_input("new.zip");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done new 2.zip");
    assert_eq!(fs::read(test.path("new.zip")).unwrap(), before);
}

#[gpui::test]
fn a_dropped_archive_is_opened(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    drop_files(&shell, &[test.path("s.zip")], cx);
    assert_eq!(rows(&shell, cx), INSIDE);

    // An office document is a ZIP file, but people think of it as a file.
    fs::copy(test.path("s.zip"), test.path("report.docx")).unwrap();
    drop_files(&shell, &[test.path("report.docx")], cx);
    // Not into the shown archive, but into a new one.
    assert!(spoken(cx).contains("Add “report.docx” to this archive?"));
    keys(cx, "tab");
    press_return(cx);
    assert!(spoken(cx).contains("Compress “report.docx”"));
    keys(cx, "escape");
    assert_eq!(state(&shell, cx), "idle");
}

#[gpui::test]
fn problems_are_shown_and_can_be_dismissed(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::write(test.path("bad.zip"), "not an archive").unwrap();
    let (shell, cx) = window(cx);
    open(&shell, test.path("bad.zip"), cx);
    assert!(state(&shell, cx).starts_with("failed This is not an archive"));
    let spoken = spoken(cx);
    assert!(spoken.contains("This is not an archive"));
    keys(cx, "escape");
    assert_eq!(state(&shell, cx), "idle");
    open(&shell, test.path("s.zip"), cx);
    assert_eq!(rows(&shell, cx), INSIDE);
}

#[gpui::test]
fn clicking_rows(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let row = |i: usize| point(px(200.0), px(BAR + TOOLS + HEAD + ROW * (i as f32 + 0.5)));
    let selected = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| shell.browser.as_ref().unwrap().selected())
    };
    cx.simulate_click(row(0), Default::default());
    assert_eq!(selected(cx), 1);
    cx.simulate_click(row(0), Default::default());
    cx.simulate_click(row(2), gpui::Modifiers::shift());
    assert_eq!(selected(cx), 3);
    let toggle = if cfg!(target_os = "macos") {
        gpui::Modifiers::command()
    } else {
        gpui::Modifiers::control()
    };
    cx.simulate_click(row(1), toggle);
    assert_eq!(selected(cx), 2);
    let spoken = spoken(cx);
    assert!(spoken.contains("a.txt, file, 5 bytes"), "{spoken}");
    assert!(spoken.contains("Extract Selected"));
}

#[gpui::test]
fn every_button_has_a_name_and_works_with_the_keyboard(cx: &mut TestAppContext) {
    let (_, cx) = window(cx);
    let spoken = spoken(cx);
    for name in ["Compress Files…", "Open Archive…"] {
        assert!(spoken.contains(name), "{name}");
    }
    keys(cx, "tab");
    cx.update(|window, cx| {
        window.blur(cx);
        // After the menu.
        window.focus_next(cx);
        window.focus_next(cx);
    });
    press_return(cx);
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
}

#[gpui::test]
fn closing_while_working_cancels_and_cleans_up(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let before = test.names();
    // Both in one step, so the work can't be finished yet.
    shell.update_in(cx, |shell, window, cx| {
        shell.extract(None, window, cx);
        shell.close(window, cx);
        assert_eq!(status(shell), "working", "the window waits for the cleanup");
    });
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(test.names(), before);
}

#[gpui::test]
fn quitting_closes_every_window(cx: &mut TestAppContext) {
    let (_, cx) = window(cx);
    keys(cx, "cmd-n");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    keys(cx, "cmd-q");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn files_from_finder_use_an_empty_window_first(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let paths = vec![test.path("s.zip"), test.path("s.zip")];
    // Outside of any window, as when Finder sends them.
    let app: &mut TestAppContext = cx;
    app.update(|cx| open_files(paths, cx));
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), INSIDE);
    assert_eq!(cx.windows().len(), 2);
}

#[gpui::test]
fn the_windows_own_menu(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let set = |shell: &mut Shell, cx: &mut gpui::Context<Shell>| {
        shell.menu = Some(super::view::OpenMenu::Main);
        cx.notify();
    };
    shell.update(cx, set);
    assert!(spoken(cx).contains("Extract To…, ") || spoken(cx).contains("Select All"));
    keys(cx, "escape");
    assert!(!spoken(cx).contains("Select All"), "Escape closes it");
    // With the mouse. The tenth item is "Select All", below one line.
    // On Windows, the window's own buttons come after it.
    let taken = cx.update(|window, cx| super::frame::all_taken(window, cx));
    let at = point(px(614.0) - taken, px(BAR / 2.0));
    cx.simulate_click(at, Default::default());
    cx.run_until_parked();
    let top = BAR - 6.0 + 5.0 + 9.0;
    cx.simulate_click(
        point(px(500.0), px(top + MENU_ROW * 9.5)),
        Default::default(),
    );
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.menu.is_none());
        assert_eq!(shell.browser.as_ref().unwrap().selected(), 3);
    });
}

#[gpui::test]
fn a_long_menu_follows_the_keyboard(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    cx.simulate_resize(size(px(500.0), px(300.0)));
    keys(cx, "down");
    shell.update_in(cx, |shell, window, cx| {
        shell.open_menu(super::view::OpenMenu::Main, window, cx);
    });
    cx.run_until_parked();
    let offset = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.menu_scroll.offset().y);
    assert_eq!(offset(cx), px(0.0));
    // Up goes to the last item at once.
    keys(cx, "up");
    cx.run_until_parked();
    let hidden = shell.read_with(cx, |s, _| s.menu_scroll.max_offset().y);
    assert!(
        hidden > px(20.0) && offset(cx) < px(8.0) - hidden,
        "{:?}",
        offset(cx)
    );
    keys(cx, "down");
    cx.run_until_parked();
    assert!(offset(cx) > px(-8.0), "{:?}", offset(cx));
}

#[cfg(unix)]
#[test]
fn finder_addresses_become_paths() {
    let path = |url| file_path(url).map(|p| p.to_string_lossy().into_owned());
    assert_eq!(
        path("file:///a%20b/%C3%A9.zip").as_deref(),
        Some("/a b/é.zip")
    );
    assert_eq!(path("file://localhost/a").as_deref(), Some("/a"));
    assert_eq!(path("file:///100%").as_deref(), Some("/100%"));
    assert_eq!(path("https://example.com/a.zip"), None);
}

fn locked(test: &Test, name: &str, hide_names: bool) -> PathBuf {
    let options = Options {
        format: MakeFormat::from_name(name).unwrap(),
        password: Some(Password::new("pa ss")),
        hide_names,
        ..Options::default()
    };
    let path = test.path(name);
    create(&path, &[test.path("s")], &options, &Progress::new()).unwrap();
    path
}

#[gpui::test]
fn a_password_is_asked_until_it_is_right(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    // Its names are hidden, so it can't even be shown.
    open(&shell, locked(&test, "hidden.7z", true), cx);
    assert!(spoken(cx).contains("“hidden.7z” needs a password"));
    keys(cx, "enter");
    assert!(shell.read_with(cx, |s, _| s.sheet.is_some()), "it is empty");
    cx.simulate_input("wrong");
    keys(cx, "enter");
    wait(&shell, cx);
    assert!(spoken(cx).contains("didn’t work"));
    assert!(
        !spoken(cx).contains("wrong\""),
        "a password is never spoken"
    );
    cx.simulate_input("pa ss");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), INSIDE);
    keys(cx, "cmd-e");
    wait(&shell, cx);
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done s 2", "it is asked only once");

    // The names are visible, so it is asked when extracting.
    keys(cx, "escape");
    open(&shell, locked(&test, "locked.zip", false), cx);
    assert_eq!(rows(&shell, cx), INSIDE);
    keys(cx, "down down cmd-e");
    wait(&shell, cx);
    assert!(shell.read_with(cx, |s, _| s.sheet.is_some()));
    keys(cx, "cmd-e escape");
    assert_eq!(state(&shell, cx), "idle");
    assert!(shell.read_with(cx, |s, _| s.sheet.is_none()));
    keys(cx, "cmd-e");
    wait(&shell, cx);
    cx.simulate_input("pa ss");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done a.txt");
}

#[gpui::test]
fn compress_options_are_used_and_remembered(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::create_dir(test.path("s/node_modules")).unwrap();
    let (shell, cx) = window(cx);
    drop_files(&shell, &[test.path("s")], cx);
    // From the main button around, past name and folder, to the formats, and on to 7z.
    keys(cx, "tab tab tab right");
    assert!(spoken(cx).contains("Usually the smallest"));
    keys(cx, "tab");
    cx.simulate_input("pa ss");
    assert!(spoken(cx).contains("File names stay visible"));
    keys(cx, "tab tab");
    press_return(cx);
    assert!(!spoken(cx).contains("File names stay visible"));
    assert!(!spoken(cx).contains("Split into parts"));
    keys(cx, "tab");
    press_return(cx);
    assert!(spoken(cx).contains("Split into parts"));
    // "Smallest", the third level. The arrows go around.
    keys(cx, "tab left left");
    // Past the sizes of parts.
    keys(cx, "tab tab");
    press_return(cx);
    keys(cx, "tab");
    cx.simulate_input("B.*, x");
    keys(cx, "tab tab");
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done s.7z");
    let progress = Progress::new();
    let opened = |password: Option<&str>| {
        let password = password.map(Password::new);
        Archive::open(&test.path("s.7z"), password.as_ref(), &progress)
    };
    assert!(opened(None).is_err(), "names are hidden");
    let entries = opened(Some("pa ss")).unwrap().entries;
    assert!(entries.iter().all(|e| !e.path.contains("node_modules")));
    assert!(entries.iter().any(|e| e.path == "s/a.txt"));
    assert!(entries.iter().all(|e| e.path != "s/b.txt"));

    drop_files(&shell, &[test.path("s")], cx);
    shell.read_with(cx, |shell, cx| {
        let Some(Sheet::Compress {
            settings,
            field,
            more,
            ..
        }) = &shell.sheet
        else {
            panic!("no sheet");
        };
        assert_eq!(settings.format, MakeFormat::SevenZip);
        assert_eq!(settings.level, Level::Best);
        assert!(settings.hide_names && settings.skip_junk);
        assert_eq!(settings.leave_out, "B.*, x");
        assert!(more, "what is on can be seen");
        assert_eq!(field.read(cx).text(), "", "a password is not remembered");
    });
}

#[gpui::test]
fn tab_stays_inside_a_sheet(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, locked(&test, "hidden.7z", true), cx);
    for _ in 0..9 {
        keys(cx, "tab");
        let inside = |s: &mut Shell, w: &mut gpui::Window, cx: &mut gpui::Context<Shell>| {
            s.sheet_focus.contains_focused(w, cx)
        };
        assert!(shell.update_in(cx, inside));
    }
}

#[gpui::test]
fn tab_scrolls_a_sheet_in_a_small_window(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    cx.simulate_resize(size(px(500.0), px(380.0)));
    shell.update_in(cx, |s, w, cx| s.ask_how(vec![test.path("s")], w, cx));
    cx.run_until_parked();
    let hidden = shell.read_with(cx, |s, _| s.sheet_scroll.max_offset().y);
    assert!(hidden > px(0.0), "this sheet has to be too tall");
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..24 {
        keys(cx, "tab");
        cx.run_until_parked();
        shell.update_in(cx, |s, w, cx| {
            let is_in = |row: &gpui::FocusHandle| row.contains_focused(w, cx);
            let Some(row) = s.sheet_rows.iter().position(is_in) else {
                return;
            };
            seen.insert(row);
            let area = s.sheet_scroll.bounds();
            let place = s.sheet_scroll.bounds_for_item(row).unwrap();
            let top = place.top() + s.sheet_scroll.offset().y;
            assert!(top >= area.top() - px(0.5), "row {row}");
            assert!(
                top + place.size.height <= area.bottom() + px(0.5),
                "row {row}"
            );
        });
    }
    assert_eq!(seen.len(), 4, "name, format, password and more options");

    // The options it opens don't stay out of sight.
    shell.update_in(cx, |s, w, cx| w.focus(&s.sheet_rows[3], cx));
    keys(cx, "tab");
    press_return(cx);
    shell.read_with(cx, |s, _| {
        let place = s.sheet_scroll.bounds_for_item(4).expect("it is open");
        let bottom = place.bottom() + s.sheet_scroll.offset().y;
        assert!(bottom <= s.sheet_scroll.bounds().bottom() + px(0.5));
    });
}

#[gpui::test]
fn editing_text(cx: &mut TestAppContext) {
    cx.update(set_up);
    let (field, cx) = cx.add_window_view(|window, cx| {
        let field = field::Field::new("Test", false, cx);
        window.focus(&gpui::Focusable::focus_handle(&field, cx), cx);
        field
    });
    let text = |cx: &VisualTestContext| field.read_with(cx, |f, _| f.text().to_owned());
    let word = if cfg!(target_os = "macos") {
        "alt"
    } else {
        "ctrl"
    };
    cx.simulate_input("héllo 👩‍👩‍👧 wörld");
    keys(cx, &format!("{word}-left backspace backspace"));
    assert_eq!(text(cx), "héllo wörld", "a family is one character");
    keys(cx, &format!("{word}-backspace"));
    assert_eq!(text(cx), "wörld");
    keys(
        cx,
        "end shift-left shift-left cmd-c home cmd-v right delete",
    );
    assert_eq!(text(cx), "ldwrld");
    keys(cx, "cmd-a cmd-x");
    assert_eq!(text(cx), "");
    keys(cx, "backspace delete left right cmd-v");
    assert_eq!(text(cx), "ldwrld");
    // The clipboard never gets a hidden password.
    field.update(cx, |field, _| field.secret = true);
    cx.simulate_input("é");
    keys(cx, "home shift-end cmd-c cmd-x end left delete");
    assert_eq!(text(cx), "ldwrld");
    let copied = cx.update(|_, cx| cx.read_from_clipboard()).unwrap();
    assert_eq!(copied.text().unwrap(), "ldwrld");
}

#[gpui::test]
fn searching_and_sorting(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    keys(cx, "cmd-f");
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "cmd-f");
    cx.simulate_input("TXT");
    assert_eq!(rows(&shell, cx), ["a.txt", "b.txt", "in/c.txt"]);
    assert!(spoken(cx).contains("c.txt in in, file"));
    // Down goes to the results, and a found file can be extracted by itself.
    keys(cx, "down down down cmd-e");
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done c.txt");
    assert!(test.path("c.txt").is_file());
    keys(cx, "escape");
    assert_eq!(rows(&shell, cx), INSIDE, "Escape ends the search");
    keys(cx, "cmd-f");
    cx.simulate_input("nope");
    assert!(spoken(cx).contains("Nothing found"));
    // The button below that brings everything back. Other clicks here do nothing.
    let is_back = (20..48).any(|y| {
        cx.simulate_click(point(px(320.0), px(y as f32 * 8.0)), Default::default());
        cx.run_until_parked();
        !rows(&shell, cx).is_empty()
    });
    assert!(is_back, "Clear Search was not found");
    assert_eq!(rows(&shell, cx), INSIDE);

    // A search ends when a found folder is opened.
    keys(cx, "cmd-f");
    cx.simulate_input("in");
    keys(cx, "enter enter");
    assert_eq!(rows(&shell, cx), ["c.txt"]);
    shell.read_with(cx, |s, cx| assert_eq!(s.search.read(cx).text(), ""));
    keys(cx, "cmd-up");

    // The "Name" column, right below the bar.
    for expected in [["in", "b.txt", "a.txt"], INSIDE] {
        cx.simulate_click(
            point(px(30.0), px(BAR + TOOLS + HEAD / 2.0)),
            Default::default(),
        );
        assert_eq!(rows(&shell, cx), expected);
    }
    assert!(spoken(cx).contains("Name, sorted"));
}

#[gpui::test]
fn previewing_with_the_space_bar(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let seen = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let shown = shell.preview.as_ref().and_then(|p| p.shown.as_ref());
            let content = shown.map(|s| &s.content);
            match content {
                None => "none".to_owned(),
                Some(Content::Text { lines, .. }) => lines.join("|"),
                Some(other) => format!("{other:?}"),
            }
        })
    };
    keys(cx, "space");
    assert_eq!(seen(cx), "none", "nothing is selected");
    keys(cx, "down space");
    assert_eq!(seen(cx), "Other", "a folder");
    keys(cx, "down");
    wait(&shell, cx);
    assert_eq!(seen(cx), "a.txt");
    assert!(spoken(cx).contains("Preview of a.txt"));
    // Fast changes: only the last one counts.
    keys(cx, "down up down");
    wait(&shell, cx);
    assert_eq!(seen(cx), "b.txt");
    keys(cx, "space");
    assert_eq!(seen(cx), "none");
    keys(cx, "space");
    wait(&shell, cx);
    keys(cx, "escape");
    assert_eq!(seen(cx), "none");
    assert_eq!(
        test.names(),
        ["s", "s.zip"],
        "nothing is left next to the archive"
    );

    open(&shell, locked(&test, "locked.zip", false), cx);
    keys(cx, "down down space");
    wait(&shell, cx);
    assert_eq!(seen(cx), "none");
    cx.simulate_input("pa ss");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(seen(cx), "a.txt", "it is shown after the password");
}

#[gpui::test]
fn opening_files_in_other_apps(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::write(test.path("s/Setup.EXE"), "x").unwrap();
    symlink_if_possible("a.txt", &test.path("s/z-link"));
    let archive = test.path("t.zip");
    create(
        &archive,
        &[test.path("s")],
        &Options::default(),
        &Progress::new(),
    )
    .unwrap();
    let (shell, cx) = window(cx);
    open(&shell, archive, cx);
    let opened = || files::OPENED.with_borrow_mut(std::mem::take);
    opened();
    keys(cx, "down down enter");
    wait(&shell, cx);
    let copy = opened().pop().unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"a.txt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let own = copy.parent().unwrap().parent().unwrap().parent().unwrap();
        assert_eq!(
            fs::metadata(own).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    keys(cx, "down down enter");
    wait(&shell, cx);
    assert!(spoken(cx).contains("Open the program “Setup.EXE”?"));
    keys(cx, "escape");
    wait(&shell, cx);
    assert!(opened().is_empty(), "the answer was no");
    // Pressing Return twice must not be enough.
    keys(cx, "enter");
    press_return(cx);
    wait(&shell, cx);
    assert!(!sheet_is_open(&shell, cx) && opened().is_empty());
    keys(cx, "enter tab");
    press_return(cx);
    wait(&shell, cx);
    let copy = opened().pop().unwrap();
    assert_eq!(name(&copy), "Setup.EXE");
    assert!(fs::metadata(&copy).unwrap().permissions().readonly());
    if cfg!(unix) {
        keys(cx, "down enter");
        assert!(state(&shell, cx).starts_with("failed “z-link” is a link"));
    }
    assert!(opened().is_empty());
}

/// Opens `a.txt` in another app and returns its copy.
fn open_elsewhere(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> PathBuf {
    files::OPENED.with_borrow_mut(Vec::clear);
    let browser = |shell: &mut Shell, _: &mut gpui::Context<Shell>| {
        let browser = shell.browser.as_mut().unwrap();
        let row = browser.rows.iter().position(|row| row.name() == "a.txt");
        browser.pick(row.unwrap(), Pick::Only);
    };
    shell.update(cx, browser);
    shell.update_in(cx, |shell, window, cx| shell.open_selected(window, cx));
    wait(shell, cx);
    files::OPENED.with_borrow_mut(|opened| opened.pop().unwrap())
}

/// Long enough to notice what other apps have changed.
fn let_time_pass(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        let pause = std::time::Duration::from_millis(600);
        cx.executor().advance_clock(pause);
        cx.run_until_parked();
    }
}

fn read(archive: &Path, path: &str) -> Vec<u8> {
    let to = tempdir().unwrap();
    let archive = Archive::open(archive, None, &Progress::new()).unwrap();
    let quiet = Progress::new();
    archive
        .extract(to.path(), None, boomzip::Existing::KeepBoth, &quiet)
        .unwrap();
    fs::read(to.path().join(path)).unwrap()
}

#[gpui::test]
fn edited_files_go_back_into_the_archive(cx: &mut TestAppContext) {
    let test = Test::new();
    let zip = test.path("s.zip");
    let (shell, cx) = window(cx);
    cx.update(|window, _| window.activate_window());
    open(&shell, zip.clone(), cx);
    let copy = open_elsewhere(&shell, cx);
    assert!(!fs::metadata(&copy).unwrap().permissions().readonly());
    let_time_pass(cx);
    assert!(!sheet_is_open(&shell, cx), "nothing has changed");
    assert_eq!(open_elsewhere(&shell, cx), copy, "it is still the same one");

    fs::write(&copy, "new text").unwrap();
    let_time_pass(cx);
    assert!(spoken(cx).contains("Update “a.txt” in this archive?"));
    // Escape is not an answer, but the question doesn't come back by itself.
    keys(cx, "escape");
    let_time_pass(cx);
    assert!(!sheet_is_open(&shell, cx));
    fs::write(&copy, "newer text").unwrap();
    let_time_pass(cx);
    assert!(sheet_is_open(&shell, cx));
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(read(&zip, "s/a.txt"), b"newer text");
    assert_eq!(read(&zip, "s/b.txt"), b"b.txt");
    let_time_pass(cx);
    assert!(!sheet_is_open(&shell, cx), "the archive has it now");

    // The other app keeps the file open, and the name may change meanwhile.
    keys(cx, "f2 cmd-a z enter");
    wait(&shell, cx);
    assert!(
        rows(&shell, cx).iter().any(|row| row == "z"),
        "{:?}",
        rows(&shell, cx)
    );
    fs::write(&copy, "once more").unwrap();
    let_time_pass(cx);
    assert!(spoken(cx).contains("Update “z” in this archive?"));
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(read(&zip, "s/z"), b"once more");
}

#[gpui::test]
fn edits_are_not_lost_when_the_archive_is_left(cx: &mut TestAppContext) {
    let test = Test::new();
    let (zip, other) = (test.path("s.zip"), test.path("o.zip"));
    fs::copy(&zip, &other).unwrap();
    let (shell, cx) = window(cx);
    open(&shell, zip.clone(), cx);
    let shown = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| name(&s.browser.as_ref().unwrap().archive.path))
    };
    let copy = open_elsewhere(&shell, cx);
    fs::write(&copy, "one").unwrap();
    // Another archive waits for the answer.
    open(&shell, other.clone(), cx);
    assert!(sheet_is_open(&shell, cx) && shown(cx) == "s.zip");
    keys(cx, "escape");
    wait(&shell, cx);
    assert_eq!(shown(cx), "s.zip");
    open(&shell, other.clone(), cx);
    press_return(cx);
    wait(&shell, cx);
    wait(&shell, cx);
    assert_eq!(shown(cx), "o.zip");
    assert_eq!(read(&zip, "s/a.txt"), b"one");
    // Now the other app has to save it elsewhere.
    assert!(fs::metadata(&copy).unwrap().permissions().readonly());

    // So does closing the window. If the archive can't be written, it stays open.
    let copy = open_elsewhere(&shell, cx);
    fs::write(&copy, "two").unwrap();
    keys(cx, "cmd-w");
    cx.run_until_parked();
    assert!(sheet_is_open(&shell, cx));
    let broken = fs::read(&other).unwrap();
    fs::write(&other, "something else").unwrap();
    press_return(cx);
    wait(&shell, cx);
    assert!(state(&shell, cx).starts_with("failed"));
    fs::write(&other, broken).unwrap();
    keys(cx, "cmd-w");
    cx.run_until_parked();
    assert!(sheet_is_open(&shell, cx), "the change is still there");
    keys(cx, "escape");
    open(&shell, other.clone(), cx);
    keys(cx, "tab");
    let refuse = |shell: &mut Shell, window: &mut gpui::Window, cx: &mut gpui::Context<Shell>| {
        shell.close_sheet(window, cx);
        shell.refuse_edits(super::edits::After::Close, window, cx);
    };
    shell.update_in(cx, refuse);
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(read(&other, "s/a.txt"), b"a.txt");
}

#[gpui::test]
fn closing_waits_for_the_update(cx: &mut TestAppContext) {
    let test = Test::new();
    let zip = test.path("s.zip");
    let (shell, cx) = window(cx);
    open(&shell, zip.clone(), cx);
    let copy = open_elsewhere(&shell, cx);
    fs::write(&copy, "new").unwrap();
    shell.update_in(cx, |shell, window, cx| {
        shell.save_edits(super::edits::After::Stay, window, cx);
        shell.close(window, cx);
        assert!(shell.is_changing() && !shell.closing);
    });
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(read(&zip, "s/a.txt"), b"new");
}

#[gpui::test]
fn the_settings_window(cx: &mut TestAppContext) {
    use super::default_app::{State, tests::NOW};
    use super::settings_window::{Page, SettingsWindow};
    *NOW.lock().unwrap() = None;
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "cmd-,");
    cx.run_until_parked();
    keys(cx, "cmd-,");
    cx.run_until_parked();
    let found = cx.windows().into_iter();
    let found: Vec<_> = found
        .filter_map(|w| w.downcast::<SettingsWindow>())
        .collect();
    let [settings] = found.as_slice() else {
        panic!("{} settings windows", found.len());
    };
    let settings = *settings;
    let shown = settings.root(cx).unwrap();
    let mut cx = VisualTestContext::from_window(settings.into(), cx);
    let cx = &mut cx;
    let has = |cx: &VisualTestContext| shown.read_with(cx, |s, _| s.default_app);
    assert_eq!(has(cx), Some(State::No));
    assert!(spoken(cx).contains("Open archives with boomzip"));
    // The two pages, then the button.
    keys(cx, "tab tab tab");
    press_return(cx);
    let_time_pass(cx);
    assert_eq!(has(cx), Some(State::Yes));
    assert!(!spoken(cx).contains("Make Default"));
    let of = |cx: &mut VisualTestContext| cx.update(|_, cx| super::settings::get(cx));
    assert!(!of(cx).trash && !of(cx).recent.is_empty());
    keys(cx, "tab");
    press_return(cx);
    // The arrow keys choose the size of the text.
    keys(cx, "tab right right");
    assert_eq!(of(cx).text, super::text::CHOICES[2].0);
    assert_eq!(
        super::text::factor(),
        if cfg!(target_os = "macos") { 1.5 } else { 1.25 }
    );
    keys(cx, "left left");
    assert_eq!((of(cx).text, super::text::factor()), (None, 1.0));
    keys(cx, "tab");
    press_return(cx);
    assert!(of(cx).trash && of(cx).recent.is_empty());

    shown.update(cx, |s, cx| {
        s.page = Page::Compressing;
        cx.notify();
    });
    cx.run_until_parked();
    let now = spoken(cx);
    assert!(
        now.contains("Compression") && !now.contains("Recent archives"),
        "{now}"
    );
    assert!(!now.contains("Compress TAR with"));
    // What changes a row goes below its label if larger text leaves too little room beside it.
    let field = |cx: &mut VisualTestContext, percent| {
        cx.update(|window, cx| {
            settings::change(cx, |s| s.text = percent);
            window.refresh();
        });
        cx.run_until_parked();
        f32::from(cx.debug_bounds("leave-out").unwrap().size.width)
    };
    cx.simulate_resize(size(px(680.0), px(460.0)));
    assert_eq!(field(cx, None), 220.0);
    assert!(field(cx, Some(150)) > 340.0);
    assert_eq!(field(cx, None), 220.0);
    cx.update(|_, cx| settings::change(cx, |s| s.format = MakeFormat::TarBz2));
    shown.update(cx, |_, cx| cx.notify());
    // Format, Compression and Compress TAR with.
    assert_eq!(chosen(cx)[0], "TAR");
    assert_eq!(chosen(cx)[2], "BZ2");
    keys(cx, "cmd-w");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "only the archive is left");
}

#[gpui::test]
fn updates_are_offered_and_never_forced(cx: &mut TestAppContext) {
    use super::updates::{self, Stage};
    use boomzip::update::Release;
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let of = |cx: &mut VisualTestContext| cx.update(|_, cx| settings::get(cx).updates);
    let show = |stage: Stage, cx: &mut VisualTestContext| {
        cx.update(|_, cx| updates::pretend(stage, cx));
        spoken(cx)
    };
    const QUESTION: &str = "Should boomzip check for updates?";
    assert!(!spoken(cx).contains(QUESTION), "built without a key");
    assert!(
        !show(Stage::Quiet, cx).contains(QUESTION),
        "the first start"
    );
    let twice = vec![test.path("s.zip"), test.path("t.zip")];
    cx.update(|_, cx| settings::change(cx, |s| s.recent = twice));
    assert!(spoken(cx).contains(QUESTION) && of(cx).is_none());
    cx.update(|_, cx| updates::allow(false, cx));
    assert!(!spoken(cx).contains(QUESTION));
    assert_eq!(of(cx), Some(false));

    let found = Stage::Found(Release::pretend("9.9.9").unwrap());
    let now = show(found.clone(), cx);
    assert!(now.contains("boomzip 9.9.9 is available") && now.contains("What’s New"));
    // This copy can't replace itself, so the page opens, and nothing else happens.
    assert!(now.contains("Download…"));
    cx.update(|_, cx| updates::update(cx));
    assert!(!spoken(cx).contains("is available"));
    assert_eq!(
        cx.opened_url().unwrap(),
        "https://example.invalid/tag/v9.9.9"
    );
    assert!(cx.update(|_, cx| matches!(updates::stage(cx), Stage::Found(_))));

    let progress = std::sync::Arc::new(Progress::new());
    let version = boomzip::update::Version::parse("9.9.9").unwrap();
    let now = show(Stage::Getting(version, progress.clone()), cx);
    assert!(now.contains("Getting boomzip 9.9.9") && progress.check().is_ok());
    assert!(show(Stage::Failed("No way.".into()), cx).contains("No way."));
    // Windows that are only there for one job have no room for it.
    shell.update(cx, |s, cx| {
        s.quick = true;
        cx.notify();
    });
    assert!(!spoken(cx).contains("No way."));
}

/// The buttons that Windows and Linux windows have, and what is around them.
#[gpui::test]
fn windows_with_their_own_title_bar(cx: &mut TestAppContext) {
    use super::frame::PRETEND;
    let test = Test::new();
    let (shell, cx) = window(cx);
    for system in ["windows", "linux"] {
        PRETEND.set(Some(system));
        open(&shell, test.path("s.zip"), cx);
        for sheet in [false, true] {
            if sheet {
                keys(cx, "down cmd-backspace");
                cx.run_until_parked();
                assert!(sheet_is_open(&shell, cx));
            }
            let now = spoken(cx);
            for button in ["Minimize", "Maximize", "Close window"] {
                let label = format!("\"label\": \"{button}\"");
                assert_eq!(now.matches(&label).count(), 1, "{system}: {button}");
            }
        }
        keys(cx, "escape");
    }
    // The window of Linux has a shadow around it, so its button is further in.
    cx.simulate_click(
        point(px(640.0 - 12.0 - 8.0 - 18.0), px(12.0 + BAR / 2.0)),
        Default::default(),
    );
    cx.run_until_parked();
    PRETEND.set(None);
    assert!(cx.windows().is_empty(), "it closes the window");
}

#[gpui::test]
fn copying_and_pasting_files(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    // Without an archive, it is the same as dropping the files.
    let clip = |paths: &[PathBuf], cx: &mut VisualTestContext| {
        let paths = ExternalPaths(paths.iter().cloned().collect());
        let entries = vec![gpui::ClipboardEntry::ExternalPaths(paths)];
        cx.write_to_clipboard(gpui::ClipboardItem { entries });
    };
    let files = |cx: &mut VisualTestContext| {
        let item = cx.read_from_clipboard().unwrap();
        match &item.entries[..] {
            [gpui::ClipboardEntry::ExternalPaths(paths)] => paths.paths().to_vec(),
            other => panic!("{other:?}"),
        }
    };
    clip(&[test.path("s.zip")], cx);
    keys(cx, "cmd-v");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), INSIDE);

    // Copies survive everything that happens to the archive later.
    keys(cx, "down shift-down cmd-c");
    wait(&shell, cx);
    let mut copied = files(cx);
    copied.sort();
    let names: Vec<_> = copied.iter().map(|path| name(path)).collect();
    assert_eq!(names, ["a.txt", "in"]);
    assert_eq!(fs::read(&copied[0]).unwrap(), b"a.txt");
    assert_eq!(fs::read(copied[1].join("c.txt")).unwrap(), b"in/c.txt");
    assert!(files::copies().was_dragged(&copied[0]));

    // Into a folder of the same archive.
    keys(cx, "escape up up enter cmd-v");
    wait(&shell, cx);
    let mut inside = rows(&shell, cx);
    inside.sort();
    assert_eq!(inside, ["a.txt", "c.txt", "in"]);
    assert_eq!(read(&test.path("s.zip"), "s/in/in/c.txt"), b"in/c.txt");

    // Text is not for the list, and files are not lost on a field.
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a.t".into()));
    keys(cx, "cmd-v");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx).len(), 3);
    keys(cx, "cmd-f cmd-v");
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["a.txt"]);

    // An archive that can't be changed is left alone.
    keys(cx, "escape");
    let gz = test.path("a.txt.gz");
    fs::write(&gz, GZ).unwrap();
    open(&shell, gz, cx);
    assert!(!shell.read_with(cx, |shell, _| shell.can_change()));
    clip(&[test.path("s")], cx);
    keys(cx, "cmd-v");
    cx.run_until_parked();
    assert!(spoken(cx).contains("Compress “s”"));
}

/// "a", compressed with gzip.
const GZ: &[u8] = b"\x1f\x8b\x08\0\0\0\0\0\0\x03\x4b\x04\0\x43\xbe\xb7\xe8\x01\0\0\0";

fn symlink_if_possible(target: &str, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    let _ = (target, at);
}

#[gpui::test]
fn dragging_out(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let drag = |cx: &mut VisualTestContext, row| {
        let label = shell.update_in(cx, |s, window, cx| s.begin_drag(row, window, cx));
        cx.run_until_parked();
        let mut files = shell.read_with(cx, |s, _| s.dragged_files()).unwrap();
        files.sort();
        (label, files)
    };
    let (label, files) = drag(cx, 0);
    assert_eq!((label.as_str(), files.len()), ("in", 1));
    assert_eq!(fs::read(files[0].join("c.txt")).unwrap(), b"in/c.txt");

    // A row that is part of a selection brings all of it, without a folder around it.
    keys(cx, "cmd-a");
    let (label, files) = drag(cx, 1);
    assert_eq!(label, "3 items");
    let names: Vec<_> = files.iter().map(|path| name(path)).collect();
    assert_eq!(names, ["a.txt", "b.txt", "in"]);
    assert_eq!(drag(cx, 2).1, files, "they are ready already");
    fs::remove_file(&files[0]).unwrap();
    assert_ne!(drag(cx, 2).1, files, "one was moved away");
    assert_eq!(test.names(), ["s", "s.zip"]);
}

/// On every system, a row has to notice the mouse itself.
#[gpui::test]
fn dragging_a_row_with_the_mouse(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let row = point(px(200.0), px(BAR + TOOLS + HEAD + ROW * 1.5));
    let left = gpui::MouseButton::Left;
    cx.simulate_mouse_down(row, left, Default::default());
    assert!(shell.read_with(cx, |s, _| s.dragged_files()).is_none());
    for step in [4.0, 20.0] {
        let at = row + point(px(step), px(step));
        cx.simulate_mouse_move(at, left, Default::default());
    }
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    let pointer = row + point(px(20.0), px(20.0));
    let away = cx.debug_bounds("drag-label").unwrap().origin - pointer;
    assert!(away.x > px(0.0) && away.x < px(20.0), "{away:?}");
    assert!(away.y > px(0.0) && away.y < px(20.0), "{away:?}");
    let files = shell.read_with(cx, |s, _| s.dragged_files()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(name(&files[0]), "a.txt");
    assert!(super::files::copies().was_dragged(&files[0]));
}

#[gpui::test]
fn moving_items(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let zip = test.path("s.zip");
    open(&shell, zip.clone(), cx);
    let left = gpui::MouseButton::Left;
    let center = |row: f32| point(px(200.0), px(BAR + TOOLS + HEAD + ROW * (row + 0.5)));
    let drag = |from: gpui::Point<gpui::Pixels>,
                to: gpui::Point<gpui::Pixels>,
                cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(from, left, Default::default());
        for at in [from + point(px(4.0), px(4.0)), to, to] {
            cx.simulate_mouse_move(at, left, Default::default());
        }
        cx.simulate_mouse_up(to, left, Default::default());
        wait(&shell, cx);
    };
    // Onto a file, or onto itself.
    let before = fs::read(&zip).unwrap();
    drag(center(1.0), center(2.0), cx);
    drag(center(0.0), center(0.0) + point(px(40.0), px(0.0)), cx);
    assert_eq!(fs::read(&zip).unwrap(), before);
    assert_eq!(rows(&shell, cx), INSIDE);

    drag(center(1.0), center(0.0), cx);
    assert_eq!(rows(&shell, cx), ["in", "b.txt"]);
    assert_eq!(read(&zip, "s/in/a.txt"), b"a.txt");

    // Back out over the way to the folder. A narrow window only shows the end of it, and on Windows
    // the system's buttons take some of the width.
    cx.simulate_resize(size(px(900.0), px(440.0)));
    keys(cx, "home up enter");
    assert_eq!(rows(&shell, cx), ["a.txt", "c.txt"]);
    let crumb = cx.debug_bounds("crumb-1").unwrap().center();
    drag(center(0.0), crumb, cx);
    assert_eq!(rows(&shell, cx), ["c.txt"]);
    assert_eq!(read(&zip, "s/a.txt"), b"a.txt");

    // The same with the keyboard.
    keys(cx, "backspace");
    assert_eq!(rows(&shell, cx), INSIDE);
    let is_cut = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.is_cut("s/b.txt"));
    let cut_b = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, _| s.browser.as_mut().unwrap().pick(2, Pick::Only));
        keys(cx, "cmd-x");
    };
    cut_b(cx);
    assert!(is_cut(cx));
    // Where it is already.
    keys(cx, "cmd-v");
    assert!(!is_cut(cx));
    cut_b(cx);
    shell.update(cx, |s, _| s.browser.as_mut().unwrap().enter(0));
    keys(cx, "cmd-v");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["b.txt", "c.txt"]);

    // Something else was copied since, so nothing moves.
    keys(cx, "cmd-a cmd-x");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("else".into()));
    keys(cx, "cmd-up cmd-v");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["in", "a.txt"]);
}

#[gpui::test]
fn converting_an_archive(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    // This is for files on the disk. An archive is converted as it is.
    cx.update(|_, cx| {
        settings::change(cx, |s| (s.skip_junk, s.leave_out) = (true, "*.txt".into()));
    });
    open(&shell, locked(&test, "locked.zip", false), cx);
    cx.dispatch_action(super::Convert);
    cx.run_until_parked();
    let all = spoken(cx);
    assert!(all.contains("Convert “locked.zip”"));
    assert!(all.contains("Usually the smallest"), "not the kind it is");
    assert!(!all.contains("Leave out"));
    press_return(cx);
    cx.run_until_parked();
    wait(&shell, cx);
    cx.simulate_input("pa ss");
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(state(&shell, cx), "done locked.7z");
    let made = Archive::open(&test.path("locked.7z"), None, &Progress::new()).unwrap();
    assert!(made.entries.iter().any(|e| e.path.ends_with(".txt")));
    // Now the password is known.
    cx.dispatch_action(super::Convert);
    cx.run_until_parked();
    assert!(spoken(cx).contains("The old password isn’t kept."));
}

#[gpui::test]
fn checksums(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let zip = test.path("s.zip");
    open(&shell, zip.clone(), cx);
    shell.update(cx, |s, _| s.browser.as_mut().unwrap().pick(1, Pick::Only));
    cx.dispatch_action(super::ShowChecksum);
    wait(&shell, cx);
    assert!(spoken(cx).contains("Checksum of “a.txt”"));
    press_return(cx);
    let copied = cx.read_from_clipboard().unwrap().text().unwrap();
    let file = boomzip::checksum(&test.path("s").join("a.txt"), &Progress::new());
    assert_eq!(copied, file.unwrap());

    // Without a selected file, that of the archive.
    shell.update(cx, |s, _| s.browser.as_mut().unwrap().pick(0, Pick::Only));
    cx.dispatch_action(super::ShowChecksum);
    wait(&shell, cx);
    assert!(spoken(cx).contains("Checksum of “s.zip”"));
    keys(cx, "shift-tab shift-tab cmd-v");
    assert!(spoken(cx).contains("They are different."));
    let own = boomzip::checksum(&zip, &Progress::new()).unwrap();
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!("{own}  s.zip")));
    keys(cx, "cmd-a cmd-v");
    assert!(spoken(cx).contains("They are the same."));
}

#[gpui::test]
fn making_a_folder(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let zip = test.path("s.zip");
    open(&shell, zip.clone(), cx);
    cx.dispatch_action(super::NewFolder);
    cx.run_until_parked();
    assert!(spoken(cx).contains("New folder in “s”"));
    keys(cx, "i n enter");
    assert!(spoken(cx).contains("“in” already exists here."));
    keys(cx, "2 enter");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["in", "in2", "a.txt", "b.txt"]);
    let only = shell.read_with(cx, |s, _| s.browser.as_ref().unwrap().only().cloned());
    assert_eq!(only.unwrap().name(), "in2");
    keys(cx, "enter");
    assert!(rows(&shell, cx).is_empty());
}

/// On X11, GPUI may bring no files, or only the first ones.
#[gpui::test]
fn dropped_files_that_gpui_missed(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let mut drop = |read: Vec<PathBuf>, given: Vec<PathBuf>| {
        shell.update_in(cx, |s, window, cx| {
            s.files.incoming = Some(gpui::Task::ready(read));
            s.dropped(given, window, cx);
        });
        cx.run_until_parked();
        shell.update_in(cx, |s, _, _| {
            assert!(s.files.incoming.is_none());
            s.sheet.take().is_some()
        })
    };
    let file = test.path("s.zip").with_file_name("new.txt");
    std::fs::write(&file, "new").unwrap();
    assert!(drop(vec![file.clone()], vec![]));
    assert!(drop(vec![], vec![file]));
    assert!(!drop(vec![], vec![]));
}

#[gpui::test]
fn several_jobs_at_once(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let states = |shell: &Shell| -> String {
        let states = shell.jobs.iter().map(|job| match job.state {
            State::Waiting => 'w',
            State::Working => 'x',
            State::Done { .. } => 'd',
            State::Failed => 'f',
        });
        states.collect()
    };
    shell.update_in(cx, |shell, window, cx| {
        for _ in 0..4 {
            shell.extract(None, window, cx);
        }
        assert_eq!(states(shell), "wwww");
        // One that still waits is gone at once.
        shell.jobs[2].progress.cancel();
    });
    assert!(
        spoken(cx).contains("Cancel: Extracting “s.zip”")
            || !shell.read_with(cx, |s, _| s.is_busy())
    );
    wait(&shell, cx);
    // The folder is there already. Each one asks, one after the other.
    for _ in 0..3 {
        press_return(cx);
    }
    assert!(!sheet_is_open(&shell, cx));
    wait(&shell, cx);
    assert_eq!(test.names(), ["s", "s 2", "s 3", "s 4", "s.zip"]);
    // The next job takes their place. A problem stays.
    shell.update(cx, |shell, cx| shell.fail("A problem", cx));
    keys(cx, "cmd-e");
    wait(&shell, cx);
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(shell.read_with(cx, |s, _| states(s)), "fd");
    keys(cx, "escape");
    assert_eq!(shell.read_with(cx, |s, _| states(s)), "");
}

/// Opens a quick window, waits until it has nothing left to do, and says whether it closed.
fn quick(request: Request, paths: Vec<PathBuf>, cx: &mut TestAppContext) -> bool {
    cx.update(set_up);
    cx.update(|cx| quick::open_window(request, paths, cx));
    cx.executor().allow_parking();
    settle(cx)
}

/// Waits until no window has anything to do, and says whether all are closed.
fn settle(cx: &mut TestAppContext) -> bool {
    for _ in 0..500 {
        cx.run_until_parked();
        let is_busy = cx.update(|cx| {
            let shells = cx
                .windows()
                .into_iter()
                .filter_map(|w| w.downcast::<Shell>());
            let mut shells = shells.filter_map(|shell| shell.read(cx).ok());
            shells.any(|shell| shell.is_busy())
        });
        if !is_busy {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
    }
    cx.run_until_parked();
    cx.update(|cx| cx.windows().is_empty())
}

#[gpui::test]
fn quick_extract_and_compress(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::copy(test.path("s.zip"), test.path("t.zip")).unwrap();
    let both = vec![test.path("s.zip"), test.path("t.zip")];
    fs::remove_dir_all(test.path("s")).unwrap();
    let one = vec![test.path("s.zip")];
    assert!(quick(Request::Extract, one, cx), "it closes by itself");
    assert_eq!(test.names(), ["s", "s.zip", "t.zip"]);
    assert!(!quick(Request::Extract, both, cx), "it has to ask");
    let window = cx.update(|cx| cx.windows()[0]);
    let window = &mut VisualTestContext::from_window(window, cx);
    press_return(window);
    press_return(window);
    assert!(settle(cx));
    assert_eq!(test.names(), ["s", "s 2", "s 3", "s.zip", "t.zip"]);

    // The name is taken, so the new archive gets a number.
    let zip = fs::read(test.path("s.zip")).unwrap();
    assert!(quick(Request::Compress, vec![test.path("s")], cx));
    assert!(test.path("s 2.zip").is_file());
    assert_eq!(fs::read(test.path("s.zip")).unwrap(), zip);

    // Something to read keeps the window open.
    fs::write(test.path("bad.zip"), "no archive").unwrap();
    assert!(!quick(Request::Extract, vec![test.path("bad.zip")], cx));
}

#[gpui::test]
fn quick_extract_asks_for_a_password(cx: &mut TestAppContext) {
    let test = Test::new();
    let locked = locked(&test, "locked.zip", false);
    fs::remove_dir_all(test.path("s")).unwrap();
    assert!(!quick(Request::Extract, vec![locked], cx));
    let window = cx.update(|cx| cx.windows()[0]);
    let cx = &mut VisualTestContext::from_window(window, cx);
    assert!(spoken(cx).contains("“locked.zip” needs a password"));
    // Giving up closes the window.
    let escape = gpui::Keystroke::parse("escape").unwrap();
    let cx = &mut cx.cx.clone();
    let _ =
        cx.update(|cx| window.update(cx, |_, window, cx| window.dispatch_keystroke(escape, cx)));
    cx.run_until_parked();
    assert!(cx.update(|cx| cx.windows().is_empty()));
}

#[gpui::test]
fn the_archive_can_go_to_the_trash(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "down cmd-e");
    wait(&shell, cx);
    cx.dispatch_action(ToggleTrash);
    keys(cx, "cmd-e");
    wait(&shell, cx);
    assert!(test.path("s.zip").exists(), "only a part was extracted");
    keys(cx, "escape escape cmd-e");
    wait(&shell, cx);
    press_return(cx);
    wait(&shell, cx);
    assert!(!test.path("s.zip").exists());
    assert!(state(&shell, cx).starts_with("done"));
    shell.read_with(cx, |shell, _| assert!(shell.browser.is_none()));

    // Nothing is thrown away if something was left out.
    if cfg!(unix) {
        symlink_if_possible("../../../outside", &test.path("s/z-link"));
        let archive = test.path("t.tar.gz");
        let options = Options {
            format: MakeFormat::TarGz,
            ..Options::default()
        };
        create(&archive, &[test.path("s")], &options, &Progress::new()).unwrap();
        open(&shell, archive.clone(), cx);
        keys(cx, "cmd-e");
        wait(&shell, cx);
        press_return(cx);
        wait(&shell, cx);
        assert!(archive.exists());
        assert!(spoken(cx).contains("not moved to the trash"));
    }
}

fn sheet_is_open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| shell.sheet.is_some())
}

fn delete_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-backspace"
    } else {
        "delete"
    }
}

#[gpui::test]
fn renaming_and_deleting_with_keys(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);

    // The ending is not selected, so typing keeps it.
    keys(cx, "down down f2");
    cx.simulate_input("new");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["in", "b.txt", "new.txt"]);
    let selected = shell.read_with(cx, |s, _| s.browser.as_ref().unwrap().selected_paths());
    assert_eq!(selected, ["s/new.txt"]);

    // A name that is taken keeps the question open.
    keys(cx, "f2");
    cx.simulate_input("b");
    keys(cx, "enter");
    assert!(sheet_is_open(&shell, cx));
    assert!(spoken(cx).contains("already exists here"));
    keys(cx, "escape");
    assert!(!sheet_is_open(&shell, cx));

    // Nothing happens before the question is answered.
    let before = fs::read(test.path("s.zip")).unwrap();
    keys(cx, delete_key());
    assert!(spoken(cx).contains("Delete “new.txt” from this archive?"));
    keys(cx, "escape");
    wait(&shell, cx);
    assert_eq!(fs::read(test.path("s.zip")).unwrap(), before);
    keys(cx, delete_key());
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["in", "b.txt"]);
    assert_eq!(state(&shell, cx), "idle");
    assert_eq!(test.names(), ["s", "s.zip"]);

    // The folder that is shown can go too.
    keys(cx, "cmd-up");
    keys(cx, delete_key());
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), [""; 0]);
}

#[gpui::test]
fn dropped_files_are_added_to_the_shown_folder(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::write(test.path("new.txt"), "new").unwrap();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "down enter");
    drop_files(&shell, &[test.path("new.txt")], cx);
    assert!(spoken(cx).contains("Add “new.txt” to this archive?"));
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["c.txt", "new.txt"]);
    let archive = Archive::open(&test.path("s.zip"), None, &Progress::new()).unwrap();
    archive.test(&Progress::new()).unwrap();
    assert!(archive.entries.iter().any(|e| e.path == "s/in/new.txt"));

    // Through the panel.
    keys(cx, "cmd-shift-a");
    let more = test.path("s/a.txt");
    cx.simulate_path_prompt_response(move |_| Some(vec![more]));
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["a.txt", "c.txt", "new.txt"]);
}

#[gpui::test]
fn other_archives_cannot_be_changed(cx: &mut TestAppContext) {
    let test = Test::new();
    // A single packed file, which has no room for a second one.
    let archive = test.path("notes.txt.gz");
    const GZ: &[u8] = b"\x1f\x8b\x08\0\0\0\0\0\0\x03\x03\0\0\0\0\0\0\0\0\0";
    std::fs::write(&archive, GZ).unwrap();
    let (shell, cx) = window(cx);
    open(&shell, archive, cx);
    keys(cx, "down f2");
    keys(cx, delete_key());
    assert!(!sheet_is_open(&shell, cx));
    keys(cx, "cmd-shift-a");
    assert!(!cx.did_prompt_for_paths());
    // Dropped files become a new archive.
    drop_files(&shell, &[test.path("s")], cx);
    assert!(spoken(cx).contains("Compress “s”"));
}

#[gpui::test]
fn tar_files_can_be_changed(cx: &mut TestAppContext) {
    let test = Test::new();
    let options = Options {
        format: MakeFormat::TarGz,
        ..Options::default()
    };
    let archive = test.path("s.tar.gz");
    create(&archive, &[test.path("s")], &options, &Progress::new()).unwrap();
    fs::write(test.path("new.txt"), "new").unwrap();
    let (shell, cx) = window(cx);
    open(&shell, archive.clone(), cx);
    drop_files(&shell, &[test.path("new.txt")], cx);
    assert!(spoken(cx).contains("Add “new.txt” to this archive?"));
    press_return(cx);
    wait(&shell, cx);
    let archive = Archive::open(&archive, None, &Progress::new()).unwrap();
    assert!(archive.entries.iter().any(|e| e.path.ends_with("new.txt")));
}

#[gpui::test]
fn testing_names_the_damaged_file(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "cmd-t");
    wait(&shell, cx);
    assert!(spoken(cx).contains("“s.zip” is fine. Checked 3 files."));

    let mut bytes = fs::read(test.path("s.zip")).unwrap();
    let at = bytes.windows(5).position(|w| w == b"b.txt").unwrap();
    // The contents are the same as the name, and come right after the header.
    let at = at
        + 5
        + bytes[at + 5..]
            .windows(5)
            .position(|w| w == b"b.txt")
            .unwrap();
    bytes[at] = b'B';
    fs::write(test.path("bad.zip"), bytes).unwrap();
    open(&shell, test.path("bad.zip"), cx);
    keys(cx, "cmd-t");
    wait(&shell, cx);
    let state = state(&shell, cx);
    assert_eq!(
        state,
        "failed “bad.zip” is damaged. This file can’t be read:\ns/b.txt"
    );
}

#[gpui::test]
fn a_kept_password_is_used_until_forgotten(cx: &mut TestAppContext) {
    let test = Test::new();
    let options = Options {
        format: MakeFormat::SevenZip,
        password: Some(Password::new("pw")),
        hide_names: true,
        ..Options::default()
    };
    let archive = test.path("k.7z");
    create(&archive, &[test.path("s")], &options, &Progress::new()).unwrap();
    let (shell, cx) = window(cx);
    let set_keep = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update(cx, |shell, _| match &mut shell.sheet {
            Some(Sheet::Password { keep, .. }) => *keep = true,
            _ => panic!("no question"),
        });
    };

    // A wrong one is not kept, but the box stays ticked.
    open(&shell, archive.clone(), cx);
    set_keep(&shell, cx);
    cx.simulate_input("wrong");
    keys(cx, "enter");
    wait(&shell, cx);
    let kept = |cx: &mut VisualTestContext| cx.update(|_, cx| settings::get(cx).has_passwords);
    assert!(!kept(cx));
    cx.simulate_input("pw");
    keys(cx, "enter");
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), INSIDE);
    assert!(kept(cx));

    open(&shell, archive.clone(), cx);
    assert!(!sheet_is_open(&shell, cx), "nobody is asked again");
    assert_eq!(rows(&shell, cx), INSIDE);

    cx.dispatch_action(ForgetPassword);
    cx.run_until_parked();
    assert!(spoken(cx).contains("Forgot the password for “k.7z”."));
    open(&shell, archive, cx);
    assert!(sheet_is_open(&shell, cx));
}

#[gpui::test]
fn one_archive_for_each_item(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::create_dir(test.path("out")).unwrap();
    let (shell, cx) = window(cx);
    let items = [test.path("s/a.txt"), test.path("s/b.txt")];
    drop_files(&shell, &items, cx);
    assert!(spoken(cx).contains("Make a separate archive for each item"));
    shell.update(cx, |shell, _| match &mut shell.sheet {
        Some(Sheet::Compress {
            settings, folder, ..
        }) => {
            settings.separate = true;
            *folder = test.path("out");
        }
        _ => panic!("no question"),
    });
    press_return(cx);
    wait(&shell, cx);
    let mut made: Vec<_> = fs::read_dir(test.path("out"))
        .unwrap()
        .map(|item| item.unwrap().file_name().into_string().unwrap())
        .collect();
    made.sort();
    assert_eq!(made, ["a.txt.zip", "b.txt.zip"]);
    // It was meant for this time only.
    assert!(!cx.update(|_, cx| settings::get(cx).separate));
}

#[gpui::test]
fn a_right_click_opens_a_menu_for_the_item(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let position = point(px(100.0), px(BAR + TOOLS + HEAD + ROW * 1.5));
    cx.simulate_mouse_down(position, gpui::MouseButton::Right, Default::default());
    cx.simulate_mouse_up(position, gpui::MouseButton::Right, Default::default());
    cx.run_until_parked();
    let selected = shell.read_with(cx, |s, _| s.browser.as_ref().unwrap().selected_paths());
    assert_eq!(selected, ["s/a.txt"]);
    let all = spoken(cx);
    for item in ["Preview", "Show Checksum", "Delete…"] {
        assert!(all.contains(item), "{item}");
    }
    keys(cx, "escape");
    assert!(!spoken(cx).contains("Show Checksum"));

    // With the arrow keys: Open, Preview, Extract, Copy, Checksum, Cut, Paste, New Folder, Rename.
    cx.simulate_mouse_down(position, gpui::MouseButton::Right, Default::default());
    cx.simulate_mouse_up(position, gpui::MouseButton::Right, Default::default());
    keys(cx, &["down"; 9].join(" "));
    press_return(cx);
    assert!(spoken(cx).contains("Rename “a.txt”"));
}

#[gpui::test]
fn the_tools_fit_what_is_selected(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let tools = |cx: &mut VisualTestContext| {
        let all = spoken(cx);
        let has = |name: &&str| all.contains(&format!("\"{name}\""));
        [
            "Add Files…",
            "New Folder…",
            "Test Archive",
            "Convert…",
            "Preview",
            "Copy",
            "Rename…",
            "Delete…",
        ]
        .into_iter()
        .filter(has)
        .collect::<Vec<_>>()
        .join(" ")
    };
    assert_eq!(tools(cx), "", "nothing is open");
    open(&shell, test.path("s.zip"), cx);
    assert_eq!(tools(cx), "Add Files… New Folder… Test Archive Convert…");
    keys(cx, "down down");
    let one = "Add Files… New Folder… Preview Copy Rename… Delete…";
    assert_eq!(tools(cx), one);
    // A narrow window leaves out the words, not the tools.
    cx.simulate_resize(size(px(500.0), px(380.0)));
    assert_eq!(tools(cx), one);
    let press = |cx: &mut VisualTestContext, name: &'static str| {
        let at = cx.debug_bounds(name).unwrap();
        assert!(at.right() <= px(500.0), "{name} is inside of the window");
        cx.simulate_click(at.center(), Default::default());
        cx.run_until_parked();
    };
    let is_previewed = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.preview_is_shown());
    press(cx, "tool-Preview");
    wait(&shell, cx);
    assert!(is_previewed(cx));
    // The keys still belong to the list.
    keys(cx, "space");
    assert!(!is_previewed(cx));
    press(cx, "tool-Rename");
    assert!(spoken(cx).contains("Rename “a.txt”"));
    keys(cx, "escape");
    keys(cx, "cmd-a");
    assert_eq!(tools(cx), "Add Files… New Folder… Copy Delete…");
    // Its tooltip shows after a moment, but not above the question.
    let rest = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("tip").is_some()
    };
    let at = cx.debug_bounds("tool-Delete").unwrap().center();
    cx.simulate_mouse_move(at, None, Default::default());
    assert!(rest(cx));
    cx.simulate_mouse_move(point(px(200.0), px(300.0)), None, Default::default());
    assert!(!rest(cx));
    cx.simulate_mouse_move(at, None, Default::default());
    press(cx, "tool-Delete");
    assert!(sheet_is_open(&shell, cx));
    assert!(!rest(cx));
    keys(cx, "escape");
    press(cx, "tool-Add");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);

    // With the preview next to the list, its tool is on.
    cx.simulate_resize(size(px(900.0), px(500.0)));
    keys(cx, "down space");
    wait(&shell, cx);
    assert!(is_previewed(cx));
    let at = cx.debug_bounds("tool-Preview").unwrap().center();
    cx.simulate_click(at, Default::default());
    cx.run_until_parked();
    assert!(!is_previewed(cx));

    // What can't be changed has something to do as well: a single packed file, which is empty.
    let packed = test.path("notes.txt.gz");
    const GZ: &[u8] = b"\x1f\x8b\x08\0\0\0\0\0\0\x03\x03\0\0\0\0\0\0\0\0\0";
    fs::write(&packed, GZ).unwrap();
    open(&shell, packed, cx);
    assert_eq!(tools(cx), "Test Archive Convert…");
    keys(cx, "down");
    assert_eq!(tools(cx), "Preview Copy");
}

/// The largest text, in the smallest window and in one with more room.
#[gpui::test]
fn everything_fits_with_large_text(cx: &mut TestAppContext) {
    use super::text::{self, LINE, SMALL_LINE};
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let has = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).is_some();
    assert!(has(cx, "tool-Add"));
    cx.update(|window, cx| {
        settings::change(cx, |s| s.text = Some(225));
        window.refresh();
    });
    let (wide, high) = (500.0, 380.0);
    cx.simulate_resize(size(px(wide), px(high)));
    cx.run_until_parked();
    assert_eq!(text::factor(), 2.25);
    // The files matter more than the tools, which the menu has as well.
    assert!(!has(cx, "tool-Add"));
    for name in ["destination", "extract"] {
        let at = cx.debug_bounds(name).unwrap();
        let ends = (
            at.left() >= px(0.0),
            at.right() <= px(wide),
            at.bottom() <= px(high),
        );
        assert_eq!(ends, (true, true, true), "{name} at {at:?}");
        assert_eq!(at.size.height, px(text::control()));
    }
    // A click finds the row that is drawn there.
    let row = |i: f32| text::fit(ROW, LINE) * (i + 0.5);
    let top = text::bar() + text::fit(HEAD, SMALL_LINE);
    cx.simulate_click(point(px(200.0), px(top + row(1.0))), Default::default());
    let selected = shell.read_with(cx, |s, _| {
        let browser = s.browser.as_ref().unwrap();
        (0..INSIDE.len())
            .map(|i| browser.is_selected(i))
            .collect::<Vec<_>>()
    });
    assert_eq!(selected, [false, true, false]);

    // With large text in a window of the usual size, what is selected has the whole width.
    cx.simulate_resize(size(px(1000.0), px(600.0)));
    cx.run_until_parked();
    let top = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).unwrap().top();
    assert!(top(cx, "summary") + px(LINE * 2.0) < top(cx, "extract"));

    cx.simulate_resize(size(px(1300.0), px(800.0)));
    cx.run_until_parked();
    let tool = cx.debug_bounds("tool-Delete").unwrap();
    assert!(tool.size.height == px(text::control()) && tool.right() <= px(1300.0));
    let bottom = cx.debug_bounds("extract").unwrap().bottom();
    assert!(bottom <= px(800.0) && bottom > px(700.0));
    spoken(cx);
}

#[gpui::test]
fn the_destination_can_be_changed(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::create_dir(test.path("other")).unwrap();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    let here = name(test.dir.path());
    assert!(spoken(cx).contains(&format!("Extract to {here}. Change folder")));
    // The button after the list.
    keys(cx, "tab");
    press_return(cx);
    let other = test.path("other");
    cx.simulate_path_prompt_response(move |_| Some(vec![other]));
    cx.run_until_parked();
    assert!(spoken(cx).contains("Extract to other. Change folder"));
    assert_eq!(state(&shell, cx), "idle", "nothing is extracted yet");
    keys(cx, "cmd-e");
    wait(&shell, cx);
    assert!(test.path("other/s/a.txt").exists());

    // It was meant for that archive.
    open(&shell, test.path("s.zip"), cx);
    shell.read_with(cx, |shell, _| assert!(shell.destination.is_none()));
}

#[gpui::test]
fn recent_archives_can_be_opened_again(cx: &mut TestAppContext) {
    let test = Test::new();
    fs::copy(test.path("s.zip"), test.path("gone.zip")).unwrap();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    open(&shell, test.path("gone.zip"), cx);
    fs::remove_file(test.path("gone.zip")).unwrap();
    let recent = |cx: &mut VisualTestContext| {
        let all = cx.update(|_, cx| settings::get(cx).recent);
        all.iter().map(|path| name(path)).collect::<Vec<_>>()
    };
    assert_eq!(recent(cx), ["gone.zip", "s.zip"]);

    shell.update_in(cx, Shell::show_nothing);
    cx.update(|_, cx| settings::change(cx, |s| s.remember(test.path("gone.zip"))));
    let all = spoken(cx);
    assert!(all.contains("Open gone.zip in") && all.contains("Open s.zip in"));
    // Menu, "Compress Files…", "Open Archive…", "Clear", then the archives.
    keys(cx, "tab tab tab tab tab");
    press_return(cx);
    assert!(state(&shell, cx).contains("“gone.zip” is no longer there"));
    assert_eq!(recent(cx), ["s.zip"]);
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), INSIDE);
}

#[gpui::test]
fn the_path_leads_back(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "down enter");
    assert_eq!(rows(&shell, cx), ["c.txt"]);
    // In a narrow window, there is only room for the folder itself.
    let named = |cx: &mut VisualTestContext| spoken(cx).matches("\"s.zip\"").count();
    cx.simulate_resize(size(px(500.0), px(400.0)));
    let narrow = named(cx);
    cx.simulate_resize(size(px(800.0), px(500.0)));
    assert!(narrow < named(cx));
    // The archive's name comes first, after the button.
    let left = if cfg!(target_os = "macos") {
        86.0
    } else {
        12.0
    };
    cx.simulate_click(
        point(px(left + 32.0 + 4.0 + 12.0), px(BAR / 2.0)),
        Default::default(),
    );
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["s"]);
}

/// A ZIP file with these names, all empty files, and nothing that says how the names are written.
fn old_zip(path: &Path, names: &[&[u8]]) {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    for name in names {
        let offset = (out.len() as u32).to_le_bytes();
        let mut common = vec![20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0];
        common.extend([0; 12]);
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        out.extend([b"PK\x03\x04", &common[..], name].concat());
        directory.extend([b"PK\x01\x02\x14\0", &common[..], &[0; 10], &offset, name].concat());
    }
    let count = (names.len() as u16).to_le_bytes();
    let (start, length) = (out.len() as u32, directory.len() as u32);
    out.extend(directory);
    out.extend([b"PK\x05\x06\0\0\0\0", &count[..], &count].concat());
    out.extend([&length.to_le_bytes()[..], &start.to_le_bytes(), &[0, 0]].concat());
    fs::write(path, out).unwrap();
}

#[gpui::test]
fn old_names_can_be_read_in_another_way(cx: &mut TestAppContext) {
    let test = Test::new();
    let zip = test.path("old.zip");
    // “ŁódŹ”, which looks like “¥ódì” or so to anyone else.
    old_zip(&zip, &[b"\x9d\xa2d\x8d.txt", b"plain.txt"]);
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    shell.update_in(cx, |s, window, cx| s.ask_names(window, cx));
    assert!(!sheet_is_open(&shell, cx), "nothing to ask");

    open(&shell, zip, cx);
    assert_eq!(rows(&shell, cx), ["plain.txt", "¥ódì.txt"]);
    shell.update_in(cx, |s, window, cx| s.ask_names(window, cx));
    cx.run_until_parked();
    let said = spoken(cx);
    assert!(said.contains("Central European (DOS), ŁódŹ.txt"), "{said}");
    // From the button around to the choices, and down to the fourth.
    keys(cx, "tab down down down");
    assert_eq!(read_out(cx), "Central European (DOS), ŁódŹ.txt");
    keys(cx, "tab tab");
    press_return(cx);
    wait(&shell, cx);
    assert_eq!(rows(&shell, cx), ["plain.txt", "ŁódŹ.txt"]);
}

/// In a solid archive, the files next to the previewed one are read together.
#[gpui::test]
fn previews_come_ahead(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let options = Options {
        format: MakeFormat::SevenZip,
        ..Options::default()
    };
    let path = test.path("solid.7z");
    create(&path, &[test.path("s")], &options, &Progress::new()).unwrap();
    open(&shell, path, cx);
    assert!(shell.read_with(cx, |s, _| s.browser.as_ref().unwrap().archive.is_solid()));
    shell.update(cx, |s, _| s.browser.as_mut().unwrap().pick(1, Pick::Only));
    keys(cx, "space");
    wait(&shell, cx);
    let copy = |cx: &VisualTestContext, path: &str| shell.read_with(cx, |s, _| s.files.copy(path));
    let first = copy(cx, "s/a.txt").unwrap();
    keys(cx, "down");
    wait(&shell, cx);
    let shown = shell.read_with(cx, |s, _| match &s.preview.as_ref().unwrap().shown {
        Some(shown) => (shown.name.clone(), format!("{:?}", shown.content)),
        None => panic!("nothing is shown"),
    });
    assert_eq!(shown.0, "b.txt");
    assert!(shown.1.contains("b.txt"), "{shown:?}");
    // Both came with one reading, into a folder that isn't that of the first.
    let second = copy(cx, "s/b.txt").unwrap();
    assert_ne!(first.parent(), second.parent());
    assert!(second.with_file_name("a.txt").exists());
}

/// Draws the window without a screen, for looking at it. See `AGENTS.md`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "for looking at the window, with BOOMZIP_PICTURE and what AGENTS.md lists"]
fn picture() {
    let [archive, keys, picture, wide] = ["OPEN", "KEYS", "PICTURE", "SIZE"].map(|name| {
        let value = std::env::var_os(format!("BOOMZIP_{name}"));
        value.unwrap_or_default().into_string().unwrap()
    });
    let text = std::sync::Arc::new(gpui_platform_apple::AppleTextSystem::new());
    let renderer = gpui_platform::current_headless_renderer;
    let mut cx =
        gpui::HeadlessAppContext::with_platform(text, std::sync::Arc::new(Icons), renderer);
    cx.allow_parking();
    cx.update(set_up);
    let (width, height) = wide.split_once('x').unwrap_or(("860", "630"));
    let area = size(px(width.parse().unwrap()), px(height.parse().unwrap()));
    let recent = std::env::var_os("BOOMZIP_RECENT").unwrap_or_default();
    cx.update(|cx| settings::change(cx, |s| s.recent = std::env::split_paths(&recent).collect()));
    let text = std::env::var("BOOMZIP_TEXT").ok();
    let text = text.map(|percent| percent.parse().unwrap());
    cx.update(|cx| settings::change(cx, |s| s.text = text));
    let like = std::env::var("BOOMZIP_LIKE").unwrap_or_default();
    super::frame::PRETEND.set(match like.as_str() {
        "windows" => Some("windows"),
        "linux" => Some("linux"),
        _ => None,
    });
    if let Some(page) = keys.strip_prefix("settings") {
        use super::settings_window::{Page, SettingsWindow};
        if page == "3" {
            cx.update(|cx| settings::change(cx, |s| s.format = MakeFormat::TarGz));
        }
        cx.update(|cx| {
            let release = boomzip::update::Release::pretend("0.3.0").unwrap();
            super::updates::pretend(super::updates::Stage::Found(release), cx);
        });
        let new = |window: &mut gpui::Window, cx: &mut App| {
            cx.new(|cx| {
                let mut settings = SettingsWindow::new(window, cx);
                if page != "1" {
                    settings.page = Page::Compressing;
                }
                settings
            })
        };
        let window = cx.open_window(area, new).unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(picture)
            .unwrap();
        return;
    }
    let new = |window: &mut gpui::Window, cx: &mut App| cx.new(|cx| Shell::new(window, cx));
    let window = cx.open_window(area, new).unwrap();
    let settle = |cx: &gpui::HeadlessAppContext| {
        for _ in 0..40 {
            cx.run_until_parked();
            cx.advance_clock(std::time::Duration::from_millis(50));
        }
        cx.run_until_parked();
    };
    if !archive.is_empty() {
        cx.update(|cx| window.update(cx, |s, window, cx| s.open(archive.into(), window, cx)))
            .unwrap();
    }
    settle(&cx);
    for key in keys.leak().split_whitespace() {
        let what = key.split_once(':');
        cx.update(|cx| {
            window.update(cx, |shell, window, cx| match (key, what) {
                ("menu", _) => shell.open_menu(super::view::OpenMenu::Main, window, cx),
                (_, Some(("compress", paths))) => {
                    shell.ask_how(std::env::split_paths(paths).collect(), window, cx)
                }
                ("names", _) => shell.ask_names(window, cx),
                ("convert", _) => shell.ask_format(window, cx),
                ("checksum", _) => shell.find_checksum(window, cx),
                ("folder", _) => shell.ask_folder_name(window, cx),
                ("ask", _) => super::updates::pretend(super::updates::Stage::Quiet, cx),
                (_, Some(("new", version))) => {
                    let release = boomzip::update::Release::pretend(version).unwrap();
                    super::updates::pretend(super::updates::Stage::Found(release), cx);
                }
                (_, Some(("fail", text))) => shell.fail(text.replace('_', " "), cx),
                (_, Some(("update", file))) => {
                    let files = vec![file.to_owned()];
                    let after = super::edits::After::Stay;
                    shell.show_sheet_first(Sheet::Update { files, after }, window, cx);
                }
                (_, Some((how @ ("hover" | "click"), place))) => {
                    let (x, y) = place.split_once(',').unwrap();
                    let position = point(px(x.parse().unwrap()), px(y.parse().unwrap()));
                    let is_click = how == "click";
                    window.defer(cx, move |window, cx| {
                        let moved = gpui::MouseMoveEvent {
                            position,
                            ..Default::default()
                        };
                        window.dispatch_event(gpui::PlatformInput::MouseMove(moved), cx);
                        if is_click {
                            let (button, click_count) = (gpui::MouseButton::Left, 1);
                            let down = gpui::MouseDownEvent {
                                button,
                                position,
                                click_count,
                                ..Default::default()
                            };
                            window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
                            let up = gpui::MouseUpEvent {
                                button,
                                position,
                                click_count,
                                ..Default::default()
                            };
                            window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
                        }
                    });
                }
                (_, Some(("right", row))) => {
                    let row: f32 = row.parse().unwrap();
                    let at = point(px(200.0), px(BAR + TOOLS + HEAD + ROW * (row + 0.5)));
                    shell.open_menu(super::view::OpenMenu::Items(at), window, cx);
                }
                _ => {
                    let key = gpui::Keystroke::parse(key).unwrap();
                    window.defer(cx, move |window, cx| {
                        window.dispatch_keystroke(key, cx);
                    });
                }
            })
        })
        .unwrap();
        settle(&cx);
    }
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    cx.capture_screenshot(window.into())
        .unwrap()
        .save(picture)
        .unwrap();
}

#[gpui::test]
fn a_single_file_can_be_packed_alone(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    let set = |cx: &mut VisualTestContext, to: MakeFormat, folder: &std::path::Path| {
        shell.update(cx, |shell, cx| {
            let Some(Sheet::Compress {
                settings,
                folder: place,
                ..
            }) = &mut shell.sheet
            else {
                panic!("no sheet");
            };
            settings.format = to;
            *place = folder.to_owned();
            cx.notify();
        });
        cx.run_until_parked();
    };
    fs::create_dir(test.path("out")).unwrap();
    let out = test.path("out");

    // A folder can't be one, so it isn't offered.
    drop_files(&shell, &[test.path("s")], cx);
    assert!(!spoken(cx).contains("Single file"));
    set(cx, MakeFormat::Tar, &out);
    assert_eq!(chosen(cx), ["TAR", "None"]);
    press_return(cx);
    wait(&shell, cx);
    assert!(out.join("s.tar").exists());

    drop_files(&shell, &[test.path("s/a.txt")], cx);
    assert!(spoken(cx).contains("Single file"));
    assert_eq!(chosen(cx), ["TAR", "None"], "from last time");
    set(cx, MakeFormat::Xz, &out);
    assert_eq!(chosen(cx), ["Single file", "XZ"]);
    press_return(cx);
    wait(&shell, cx);
    assert!(out.join("a.txt.xz").exists());
    // The next time it may be a folder.
    assert!(cx.update(|_, cx| settings::get(cx).format) == MakeFormat::Tar);
}

#[gpui::test]
fn a_screen_reader_follows_the_keyboard(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "down");
    assert!(read_out(cx).starts_with("in, folder"), "{}", read_out(cx));
    keys(cx, "down");
    assert!(read_out(cx).starts_with("a.txt, file, 5 "));
    keys(cx, "cmd-x");
    assert!(read_out(cx).ends_with(", cut"));

    // The arrow keys change a choice, and what was chosen is read.
    keys(cx, "escape escape");
    drop_files(&shell, &[test.path("s/a.txt")], cx);
    keys(cx, "escape");
    shell.update_in(cx, |shell, window, cx| {
        shell.ask_how(vec![test.path("s/a.txt")], window, cx);
    });
    cx.run_until_parked();
    let is_choice = |all: &str| ["ZIP", "7z", "TAR", "Single file"].contains(&all);
    let to_choice = (0..12).find(|_| {
        keys(cx, "tab");
        is_choice(&read_out(cx))
    });
    assert!(to_choice.is_some());
    let before = read_out(cx);
    keys(cx, "right");
    assert!(is_choice(&read_out(cx)) && read_out(cx) != before);
    // Everything else that Tab reaches has a name too.
    for _ in 0..12 {
        keys(cx, "tab");
        assert!(!read_out(cx).is_empty());
    }
}

#[gpui::test]
fn a_screen_reader_gets_the_text_of_a_field(cx: &mut TestAppContext) {
    let test = Test::new();
    let (shell, cx) = window(cx);
    open(&shell, test.path("s.zip"), cx);
    keys(cx, "cmd-f");
    cx.simulate_input("ab \u{1F469}\u{200D}\u{1F680}c");
    let runs = |cx: &mut VisualTestContext| {
        let all: serde_json::Value = serde_json::from_str(&spoken(cx)).unwrap();
        let nodes = all["nodes"].as_object().unwrap().values();
        let run = nodes.map(|node| &node["aria"]);
        let run = run.clone().find(|node| node["role"] == "TextRun");
        run.unwrap()["value"].as_str().unwrap().to_owned()
    };
    assert_eq!(runs(cx), "ab \u{1F469}\u{200D}\u{1F680}c");
}
