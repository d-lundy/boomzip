//! What differs between systems. Both files offer the same functions.

use std::io::{self, IsTerminal, Write};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// Asks for a password without showing it. Reads one line if the input is not a terminal.
pub fn read_password(prompt: &str) -> io::Result<String> {
    let mut line = String::new();
    if io::stdin().is_terminal() {
        eprint!("{prompt}");
        io::stderr().flush()?;
        let result = without_echo(|| io::stdin().read_line(&mut line));
        eprintln!();
        result?;
    } else {
        io::stdin().read_line(&mut line)?;
    }
    let end = line.trim_end_matches(['\r', '\n']).len();
    line.truncate(end);
    Ok(line)
}
