//! Only macOS has Quick Look.

use std::path::Path;

pub fn show(_: &Path) -> bool {
    false
}

pub fn is_open() -> bool {
    false
}

pub fn close() {}
