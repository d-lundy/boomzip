use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::packing::MOST_MEMORY;
use crate::{Error, Result, sys};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Cancels all work in this process. Safe to call from a signal handler.
pub fn interrupt() {
    INTERRUPTED.store(true, Relaxed);
}

/// Shared between the thread that works and the one that watches.
#[derive(Default)]
pub struct Progress {
    done: Arc<AtomicU64>,
    total: AtomicU64,
    cancelled: Arc<AtomicBool>,
    is_roomy: AtomicBool,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    /// Lets this work use as much memory as the computer has. Only after asking the user, because
    /// an archive can ask for far more than it needs.
    pub fn allow_memory(&self) {
        self.is_roomy.store(true, Relaxed);
    }

    pub(crate) fn is_roomy(&self) -> bool {
        self.is_roomy.load(Relaxed)
    }

    /// The most memory one decoder may use.
    pub(crate) fn most_memory(&self) -> u64 {
        if self.is_roomy() {
            sys::memory().max(MOST_MEMORY)
        } else {
            MOST_MEMORY
        }
    }

    /// 0.0 to 1.0, or `None` while the total is not known.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Relaxed);
        let done = self.done.load(Relaxed).min(total);
        (total > 0).then_some((done as f64 / total as f64) as f32)
    }

    pub(crate) fn begin(&self, total: u64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
    }

    pub(crate) fn add(&self, bytes: u64) {
        self.done.fetch_add(bytes, Relaxed);
    }

    /// For a library that counts what it has compressed by itself.
    pub(crate) fn counter(&self) -> Arc<AtomicU64> {
        self.done.clone()
    }

    /// For a library that stops by itself when this gets set.
    pub(crate) fn stop_flag(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    /// An error if the work should stop.
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Relaxed) || INTERRUPTED.load(Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}
