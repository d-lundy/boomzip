//! The window, drawn with GPUI.

mod ahead;
mod browser;
mod change;
mod clipboard;
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod clipboard_wayland;
#[cfg(windows)]
mod contrast;
mod copies;
mod default_app;
mod drag;
#[cfg(any(test, target_os = "linux"))]
mod drag_picture;
mod edits;
mod field;
mod files;
mod frame;
mod install;
mod jobs;
mod look;
mod motion;
mod passwords;
mod pile;
mod preview;
mod quick;
#[cfg(target_os = "macos")]
mod quicklook;
#[cfg(not(target_os = "macos"))]
#[path = "no_quicklook.rs"]
mod quicklook;
#[cfg(target_os = "macos")]
mod services;
mod settings;
mod settings_window;
mod sheet;
mod spoken;
#[cfg(all(test, feature = "app-tests"))]
mod tests;
mod text;
mod trash;
mod updates;
mod view;

use std::path::PathBuf;

use gpui::{App, KeyBinding, Menu, MenuItem, QuitMode, actions, prelude::*, px, size};

use look::Icons;
use view::Shell;

actions!(
    boomzip,
    [
        NewWindow,
        OpenSettings,
        LookForUpdates,
        Open,
        Compress,
        CompressFolder,
        Extract,
        ExtractTo,
        CloseWindow,
        Quit,
        Hide,
        SelectAll,
        Cancel,
        Confirm,
        Up,
        Down,
        ExtendUp,
        ExtendDown,
        OpenSelected,
        LeaveFolder,
        Preview,
        Search,
        LeaveSearch,
        ToggleTrash,
        AddFiles,
        AddFolder,
        NewFolder,
        RenameSelected,
        DeleteSelected,
        TestArchive,
        ShowChecksum,
        Convert,
        ReadNamesAs,
        ForgetPassword,
        NextControl,
        PreviousControl,
    ]
);

/// Has to match the names of `Info.plist` and of the `.desktop` file.
pub const ID: &str = "io.github.d-lundy.boomzip";

/// What to do with files that come from outside: from the command line, Finder or a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// A window for each archive.
    Open,
    /// Straight next to the archives, with a small window for the progress.
    Extract,
    /// The same, into one new archive next to the files.
    Compress,
}

/// Starts the app.
pub fn run(request: Request, files: Paths) {
    quick::STARTED.get_or_init(std::time::Instant::now);
    let app = gpui_platform::application()
        .with_assets(Icons)
        // Nothing stays in memory after the last window closes.
        .with_quit_mode(QuitMode::LastWindowClosed);

    // Finder can send files before the app is ready, so they wait here.
    let (sender, receiver): (Sender, _) = futures::channel::mpsc::unbounded();
    #[cfg(target_os = "macos")]
    services::offer(sender.clone());
    app.on_open_urls(move |urls| {
        let files = urls.iter().filter_map(|url| file_path(url)).collect();
        let _ = sender.unbounded_send((Request::Open, files));
    });

    app.run(move |cx| {
        cx.set_app_identity(ID, "boomzip");
        settings::load(cx);
        motion::follow_system(cx);
        set_up(cx);
        cx.background_spawn(async { files::clean_up() }).detach();
        let mut receiver = receiver;
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while let Some((request, paths)) = receiver.next().await {
                cx.update(|cx| handle(request, paths, cx));
            }
        })
        .detach();
        #[cfg(debug_assertions)]
        if rehearse(cx) {
            return;
        }
        // Not while a menu of the file manager is used: that window is gone in a moment.
        if request == Request::Open {
            updates::start(cx);
            set_menus(cx);
        }
        if files.is_empty() {
            open_window(None, cx);
        }
        handle(request, files, cx);
    });
}

fn handle(request: Request, paths: Paths, cx: &mut App) {
    match request {
        Request::Open => open_files(paths, cx),
        Request::Extract | Request::Compress => quick::open_window(request, paths, cx),
    }
}

/// Debug builds only, to look at a state without a hand on the keyboard:
/// `BOOMZIP_OPEN=a.zip BOOMZIP_KEYS="down cmd-e" cargo run`, or `BOOMZIP_COMPRESS=folder`.
/// `BOOMZIP_DRAG=1` looks as if files were held over the window.
/// `BOOMZIP_LOOK=light`, `dark` or `contrast` and `BOOMZIP_SMALL=1` choose the colors and the smallest window.
#[cfg(debug_assertions)]
fn rehearse(cx: &mut App) -> bool {
    let open = std::env::var_os("BOOMZIP_OPEN").map(PathBuf::from);
    let compress = std::env::var_os("BOOMZIP_COMPRESS").map(PathBuf::from);
    if open.is_none() && compress.is_none() {
        return false;
    }
    open_window(open, cx);
    let keys = std::env::var("BOOMZIP_KEYS").unwrap_or_default().leak();
    cx.spawn(async move |cx| {
        let pause = std::time::Duration::from_millis(700);
        cx.background_executor().timer(pause).await;
        cx.update(|cx| {
            let shell = cx.windows().first().and_then(|w| w.downcast::<Shell>());
            if let (Some(path), Some(shell)) = (compress, shell) {
                let _ = shell.update(cx, |s, window, cx| s.ask_how(vec![path], window, cx));
            }
        });
        for key in keys.split_whitespace() {
            cx.background_executor().timer(pause).await;
            // Through the system, for what isn't GPUI's.
            #[cfg(target_os = "macos")]
            match key {
                "!down" => quicklook::press(125, "\u{f701}"),
                "!space" => quicklook::press(49, " "),
                "!escape" => quicklook::press(53, "\u{1b}"),
                _ => {}
            }
            let Ok(key) = gpui::Keystroke::parse(key) else {
                continue;
            };
            let window = cx.update(|cx| cx.windows().first().copied());
            if let Some(window) = window {
                let _ = window.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx));
            }
        }
    })
    .detach();
    true
}

type Paths = Vec<PathBuf>;
type Sender = futures::channel::mpsc::UnboundedSender<(Request, Paths)>;

/// A shortcut with Command on macOS and Ctrl elsewhere.
macro_rules! command {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

fn set_up(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(command!("n"), NewWindow, None),
        KeyBinding::new(command!(","), OpenSettings, None),
        KeyBinding::new(command!("o"), Open, None),
        KeyBinding::new(command!("shift-n"), Compress, None),
        KeyBinding::new(command!("e"), Extract, None),
        KeyBinding::new(command!("shift-e"), ExtractTo, None),
        KeyBinding::new(command!("w"), CloseWindow, None),
        KeyBinding::new(command!("q"), Quit, None),
        KeyBinding::new(command!("a"), SelectAll, None),
        KeyBinding::new("escape", Cancel, None),
        KeyBinding::new("tab", NextControl, None),
        KeyBinding::new("shift-tab", PreviousControl, None),
        KeyBinding::new(command!("c"), field::Copy, Some("List")),
        KeyBinding::new(command!("x"), field::Cut, Some("List")),
        KeyBinding::new(command!("v"), field::Paste, None),
        KeyBinding::new(command!("up"), LeaveFolder, None),
        KeyBinding::new("up", PreviousControl, Some("Menu")),
        KeyBinding::new("down", NextControl, Some("Menu")),
        KeyBinding::new("up", Up, Some("List")),
        KeyBinding::new("down", Down, Some("List")),
        KeyBinding::new("shift-up", ExtendUp, Some("List")),
        KeyBinding::new("shift-down", ExtendDown, Some("List")),
        KeyBinding::new("enter", OpenSelected, Some("List")),
        KeyBinding::new(command!("down"), OpenSelected, Some("List")),
        KeyBinding::new("space", Preview, Some("List")),
        KeyBinding::new(command!("f"), Search, None),
        KeyBinding::new("down", LeaveSearch, Some("Search > Field")),
        KeyBinding::new("backspace", LeaveFolder, Some("List")),
        KeyBinding::new(command!("shift-a"), AddFiles, None),
        KeyBinding::new(command!("t"), TestArchive, None),
        KeyBinding::new("f2", RenameSelected, Some("List")),
        KeyBinding::new("delete", DeleteSelected, Some("List")),
        KeyBinding::new(command!("backspace"), DeleteSelected, Some("List")),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([KeyBinding::new("cmd-h", Hide, None)]);
    } else {
        cx.bind_keys([KeyBinding::new("alt-up", LeaveFolder, None)]);
    }
    set_up_field(cx);
    // GPUI tells this on Linux. On Windows, `contrast::follow` hears of it.
    cx.on_text_scale_factor_change(App::refresh_windows)
        .detach();
    cx.on_action(|_: &NewWindow, cx| open_window(None, cx));
    cx.on_action(|_: &OpenSettings, cx| cx.defer(settings_window::open));
    cx.on_action(|_: &LookForUpdates, cx| {
        cx.defer(|cx| {
            settings_window::open(cx);
            updates::look(true, cx);
        });
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(quit);
    cx.on_app_quit(|cx| cx.background_spawn(async { files::clean_up_at_the_end() }))
        .detach();
    cx.on_action(|_: &ToggleTrash, cx| {
        settings::change(cx, |settings| settings.trash = !settings.trash);
        set_menus(cx);
        cx.refresh_windows();
    });
    set_menus(cx);
}

fn set_menus(cx: &mut App) {
    let mut own = vec![
        MenuItem::action("Settings…", OpenSettings),
        MenuItem::separator(),
        MenuItem::action("Hide boomzip", Hide),
        MenuItem::separator(),
        MenuItem::action("Quit boomzip", Quit),
    ];
    if updates::exist(cx) {
        own.insert(0, MenuItem::action("Check for Updates…", LookForUpdates));
    }
    cx.set_menus([
        Menu::new("boomzip").items(own),
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("Open Archive…", Open),
            MenuItem::action("Compress Files…", Compress),
            MenuItem::separator(),
            MenuItem::action("Extract", Extract),
            MenuItem::action("Extract To…", ExtractTo),
            MenuItem::action("Test Archive", TestArchive),
            MenuItem::action("Show Checksum", ShowChecksum),
            MenuItem::action("Convert…", Convert),
            MenuItem::action("Read File Names As…", ReadNamesAs),
            MenuItem::action("Forget Saved Password", ForgetPassword),
            MenuItem::action("Move Archive to Trash After Extracting", ToggleTrash)
                .checked(settings::get(cx).trash),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Cut", field::Cut),
            MenuItem::action("Copy", field::Copy),
            MenuItem::action("Paste", field::Paste),
            MenuItem::separator(),
            MenuItem::action("Select All", SelectAll),
            MenuItem::separator(),
            MenuItem::action("Add Files…", AddFiles),
            MenuItem::action("New Folder…", NewFolder),
            MenuItem::action("Rename…", RenameSelected),
            MenuItem::action("Delete…", DeleteSelected),
            MenuItem::separator(),
            MenuItem::action("Search", Search),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Enclosing Folder", LeaveFolder),
            MenuItem::action("Open Selected Item", OpenSelected),
            MenuItem::action("Preview", Preview),
        ]),
    ]);
}

fn set_up_field(cx: &mut App) {
    use field::*;
    let here = Some("Field");
    cx.bind_keys([
        KeyBinding::new("enter", Confirm, here),
        KeyBinding::new("left", Left, here),
        KeyBinding::new("right", Right, here),
        KeyBinding::new("home", Start, here),
        KeyBinding::new("end", End, here),
        KeyBinding::new("shift-left", SelectLeft, here),
        KeyBinding::new("shift-right", SelectRight, here),
        KeyBinding::new("shift-home", SelectStart, here),
        KeyBinding::new("shift-end", SelectEnd, here),
        KeyBinding::new("backspace", Backspace, here),
        KeyBinding::new("shift-backspace", Backspace, here),
        KeyBinding::new("delete", Delete, here),
        KeyBinding::new(command!("x"), Cut, here),
        KeyBinding::new(command!("c"), Copy, here),
        KeyBinding::new(command!("v"), Paste, here),
    ]);
    // Moving by words is Option on macOS and Ctrl elsewhere.
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("alt-left", WordLeft, here),
            KeyBinding::new("alt-right", WordRight, here),
            KeyBinding::new("alt-shift-left", SelectWordLeft, here),
            KeyBinding::new("alt-shift-right", SelectWordRight, here),
            KeyBinding::new("alt-backspace", DeleteWord, here),
            KeyBinding::new("cmd-left", Start, here),
            KeyBinding::new("cmd-right", End, here),
            KeyBinding::new("cmd-shift-left", SelectStart, here),
            KeyBinding::new("cmd-shift-right", SelectEnd, here),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-left", WordLeft, here),
            KeyBinding::new("ctrl-right", WordRight, here),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, here),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, here),
            KeyBinding::new("ctrl-backspace", DeleteWord, here),
        ]);
    }
}

/// Closes every window. One that is working first cancels and cleans up. The app ends with the
/// last window.
fn quit(_: &Quit, cx: &mut App) {
    // Not now: the window that has the focus is in use while its shortcut is handled.
    cx.defer(|cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |root, window, cx| match root.downcast::<Shell>() {
                Ok(shell) => shell.update(cx, |shell, cx| shell.close(window, cx)),
                Err(_) => window.remove_window(),
            });
        }
    });
}

fn open_files(paths: Paths, cx: &mut App) {
    for path in paths {
        // Uses an empty window if there is one.
        let empty = cx.windows().into_iter().find_map(|window| {
            let shell = window.downcast::<Shell>()?;
            shell.read(cx).is_ok_and(Shell::is_empty).then_some(shell)
        });
        match empty {
            Some(shell) => {
                let _ = shell.update(cx, |shell, window, cx| shell.open(path, window, cx));
            }
            None => open_window(Some(path), cx),
        }
    }
    cx.activate(true);
}

fn open_window(path: Option<PathBuf>, cx: &mut App) {
    let start_size = size(px(860.0), px(630.0));
    #[cfg(debug_assertions)]
    let start_size = match std::env::var_os("BOOMZIP_SMALL") {
        Some(_) => size(px(500.0), px(380.0)),
        None => start_size,
    };
    let least = size(px(500.0), px(380.0));
    let options = frame::options("boomzip", [start_size, least], false, cx);
    cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            let mut shell = Shell::new(window, cx);
            if let Some(path) = path {
                shell.open(path, window, cx);
            }
            shell
        })
    })
    .detach_and_log_err(cx);
}

/// `file:///a%20b` → `/a b`
fn file_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest.as_bytes()[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut at = 0;
    while at < path.len() {
        let hex = (path[at] == b'%')
            .then(|| path.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match hex {
            Some(byte) => {
                bytes.push(byte);
                at += 3;
            }
            None => {
                bytes.push(path[at]);
                at += 1;
            }
        }
    }
    #[cfg(unix)]
    return Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into());
    // `/C:/a` → `C:/a`
    #[cfg(windows)]
    return Some(
        String::from_utf8(bytes)
            .ok()?
            .trim_start_matches('/')
            .into(),
    );
}
