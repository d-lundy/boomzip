//! Passwords that the user asked to keep: in Keychain, Windows Credential Manager or the Linux
//! Secret Service, and nowhere else.

use std::path::Path;

#[cfg(not(test))]
use gpui::prelude::*;
use gpui::{App, Task};

#[cfg(any(not(test), target_os = "linux"))]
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
#[cfg(not(any(test, target_os = "linux")))]
pub fn read(path: &Path, cx: &App) -> Task<Option<String>> {
    let kept = cx.read_credentials(&key(path));
    cx.background_spawn(async move {
        let (_, bytes) = kept.await.ok()??;
        String::from_utf8(bytes).ok()
    })
}

/// Whether the system took it.
#[cfg(not(any(test, target_os = "linux")))]
pub fn keep(path: &Path, password: &str, cx: &App) -> Task<bool> {
    let kept = cx.write_credentials(&key(path), USER, password.as_bytes());
    cx.background_spawn(async move { kept.await.is_ok() })
}

/// Whether it is gone.
#[cfg(not(any(test, target_os = "linux")))]
pub fn forget(path: &Path, cx: &App) -> Task<bool> {
    let forgotten = cx.delete_credentials(&key(path));
    cx.background_spawn(async move { forgotten.await.is_ok() })
}

#[cfg(all(target_os = "linux", not(test)))]
pub fn read(path: &Path, cx: &App) -> Task<Option<String>> {
    let key = key(path);
    cx.background_spawn(async move { keyring::read(&key).await.ok()? })
}

#[cfg(all(target_os = "linux", not(test)))]
pub fn keep(path: &Path, password: &str, cx: &App) -> Task<bool> {
    let (key, password) = (key(path), password.to_owned());
    cx.background_spawn(async move { keyring::keep(&key, &password).await.is_ok() })
}

#[cfg(all(target_os = "linux", not(test)))]
pub fn forget(path: &Path, cx: &App) -> Task<bool> {
    let key = key(path);
    cx.background_spawn(async move { keyring::forget(&key).await.is_ok() })
}

/// GPUI can do this too, but it calls every password "zed-github-account", which people see in
/// their system's list of passwords. Everything else is the same, so older ones are still found.
#[cfg(target_os = "linux")]
mod keyring {
    use oo7::{Keyring, Result};

    async fn open() -> Result<Keyring> {
        let keyring = Keyring::new().await?;
        keyring.unlock().await?;
        Ok(keyring)
    }

    pub async fn read(key: &str) -> Result<Option<String>> {
        let items = open().await?.search_items(&[("url", key)]).await?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        item.unlock().await?;
        Ok(String::from_utf8(item.secret().await?.to_vec()).ok())
    }

    /// Replaces the one that is there.
    pub async fn keep(key: &str, password: &str) -> Result<()> {
        let name = key.rsplit('/').next().unwrap_or(key);
        let label = format!("boomzip: {name}");
        let about = [("url", key), ("username", super::USER)];
        let keyring = open().await?;
        keyring.create_item(&label, &about, password, true).await
    }

    pub async fn forget(key: &str) -> Result<()> {
        open().await?.delete(&[("url", key)]).await
    }

    /// Needs a real keyring, so only `scripts/ci-linux.sh` runs it.
    #[test]
    #[ignore = "changes the keyring of whoever runs it"]
    fn the_keyring_keeps_a_password() {
        futures::executor::block_on(async {
            let key = "boomzip:/tmp/a folder/test only.7z";
            let about = [("url", key), ("username", super::USER)];
            let [before, after] =
                ["old", "pass wörd"].map(|p| format!("{p} {}", std::process::id()));
            // As boomzip 0.1.0 did.
            let old = open().await.unwrap();
            let label = "zed-github-account";
            old.create_item(label, &about, before.as_str(), true)
                .await
                .unwrap();
            assert_eq!(read(key).await.unwrap().as_deref(), Some(&*before));

            keep(key, &after).await.unwrap();
            assert_eq!(read(key).await.unwrap().as_deref(), Some(&*after));
            let items = old.search_items(&[("url", key)]).await.unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].label().await.unwrap(), "boomzip: test only.7z");

            forget(key).await.unwrap();
            assert_eq!(read(key).await.unwrap(), None);
        });
    }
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
