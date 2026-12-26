//! Passwords that the user asked to keep: in Keychain, Windows Credential Manager or the Linux
//! Secret Service, and nowhere else.

use std::path::Path;

#[cfg(not(test))]
use gpui::prelude::*;
use gpui::{App, Task};

#[cfg(not(test))]
const USER: &str = "boomzip";

/// What the box in the password sheet says.
pub const KEEP: &str = if cfg!(target_os = "macos") {
    "Remember in Keychain"
} else {
    "Remember on this computer"
};

/// The same archive can be opened through a link or with a relative path.
fn key(path: &Path) -> String {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    format!("boomzip:{}", path.to_string_lossy())
}

/// `None` if there is none, or if the system doesn't want to give it.
#[cfg(not(test))]
pub fn read(path: &Path, cx: &App) -> Task<Option<String>> {
    let kept = cx.read_credentials(&key(path));
    cx.background_spawn(async move {
        let (_, bytes) = kept.await.ok()??;
        String::from_utf8(bytes).ok()
    })
}

/// Returns whether it worked.
#[cfg(not(test))]
pub fn keep(path: &Path, password: &str, cx: &App) -> Task<bool> {
    let kept = cx.write_credentials(&key(path), USER, password.as_bytes());
    cx.background_spawn(async move { kept.await.is_ok() })
}

#[cfg(not(test))]
pub fn forget(path: &Path, cx: &App) -> Task<bool> {
    let forgotten = cx.delete_credentials(&key(path));
    cx.background_spawn(async move { forgotten.await.is_ok() })
}

#[cfg(test)]
pub use for_tests::{forget, keep, read};

/// Tests must not touch the real ones.
#[cfg(test)]
mod for_tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static KEPT: RefCell<HashMap<String, String>> = RefCell::default();
    }

    pub fn read(path: &Path, _: &App) -> Task<Option<String>> {
        Task::ready(KEPT.with_borrow(|kept| kept.get(&key(path)).cloned()))
    }

    pub fn keep(path: &Path, password: &str, _: &App) -> Task<bool> {
        KEPT.with_borrow_mut(|kept| kept.insert(key(path), password.to_owned()));
        Task::ready(true)
    }

    pub fn forget(path: &Path, _: &App) -> Task<bool> {
        Task::ready(KEPT.with_borrow_mut(|kept| kept.remove(&key(path)).is_some()))
    }
}
