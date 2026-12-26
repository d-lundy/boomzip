// Without this, Windows opens a console next to the window. The command line there is a separate
// build without the window.
#![cfg_attr(all(windows, feature = "app"), windows_subsystem = "windows")]

#[cfg(feature = "app")]
mod app;
mod cli;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if boomzip::is_rar_helper(&args) {
        return ExitCode::from(boomzip::serve_rar());
    }
    #[cfg(feature = "app")]
    if let Some((request, files)) = window_request(&args) {
        // The window may outlive a change of the current folder, and menus need full paths.
        let absolute =
            |path: &std::ffi::OsString| std::path::absolute(path).unwrap_or_else(|_| path.into());
        app::run(request, files.iter().map(absolute).collect());
        return ExitCode::SUCCESS;
    }
    cli::run(&args)
}

#[cfg(feature = "app")]
fn window_request(args: &[std::ffi::OsString]) -> Option<(app::Request, &[std::ffi::OsString])> {
    // The menus of the file managers use these two.
    match args {
        [flag, files @ ..] if flag == "--extract" && !files.is_empty() => {
            Some((app::Request::Extract, files))
        }
        [flag, files @ ..] if flag == "--compress" && !files.is_empty() => {
            Some((app::Request::Compress, files))
        }
        _ => cli::is_for_window(args).then_some((app::Request::Open, args)),
    }
}
