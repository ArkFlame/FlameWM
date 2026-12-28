//! File-operation job owner: cancellable crash-safe copy, no-replace publish,
//! verified cross-device moves, conflict policy and the undo journal.
//! All filesystem I/O runs on the worker thread; the UI only sends requests.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

const CHUNK_FALLBACK: usize = 256 * 1024;
/// A rotating disk only reaches its throughput with large sequential requests.
const CHUNK_ROTATIONAL: usize = 1024 * 1024;
/// Flash is already past the syscall-overhead knee here.
const CHUNK_SOLID: usize = 256 * 1024;
/// Unknown or virtual device: never read more than the copy asks for.
const CHUNK_UNKNOWN: usize = 128 * 1024;
/// Guards against huge or deeply nested trees while counting on the worker.
pub const MAX_COUNT_ITEMS: u64 = 1_000_000;
pub const MAX_COUNT_DEPTH: usize = 128;
/// Operations (journal groups, not items) kept on each of the undo and redo stacks.
const MAX_UNDO: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);
static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
impl JobId {
    pub fn next() -> Self { JobId(NEXT_JOB.fetch_add(1, Ordering::Relaxed)) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOp { Copy, Move, Trash, Rename, Duplicate, NewFolder }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState { Queued, Counting, Running, Cancelling, Completed, PartiallyFailed, Cancelled, Failed }

/// Shared cancellation flag; cloning shares the same flag.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);
impl CancellationToken {
    #[must_use] pub fn new() -> Self { Self::default() }
    pub fn cancel(&self) { self.0.store(true, Ordering::SeqCst); }
    #[must_use] pub fn is_cancelled(&self) -> bool { self.0.load(Ordering::SeqCst) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals { pub items: u64, pub bytes: u64, pub errors: u64 }

/// Where a running job reports its progress. Bytes drive the percent; the
/// current entry and finished items give the progress window its label.
/// Every `FnMut(u64)` is a `TransferSink` through the blanket impl, so simple
/// callers keep passing a byte-count closure.
pub trait TransferSink {
    fn bytes(&mut self, bytes: u64);
    fn entry(&mut self, path: &Path) { let _ = path; }
    fn item_done(&mut self) {}
}
impl<F: FnMut(u64)> TransferSink for F {
    fn bytes(&mut self, bytes: u64) { self(bytes); }
}

/// Determinate progress fields for one job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub completed_bytes: u64,
    pub total_bytes: u64,
    pub completed_items: u64,
    pub total_items: u64,
    pub error_count: u64,
}

/// What to do when the destination name already exists. Never overwrites
/// unless `Replace` is chosen explicitly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Conflict {
    #[default]
    KeepBoth,
    /// Duplicate: always a fresh `name (copy)` beside the source, never a conflict prompt.
    Duplicate,
    Skip,
    Replace,
    Cancel,
}

/// Identity of the entry an undo entry acts on, taken right after the operation
/// published it. Undo and redo refuse to act when the path now holds another object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    dir: bool,
}

impl FileId {
    /// Identity of the entry at `path` without following symlinks; `None` when its metadata
    /// is unreadable.
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime: meta.mtime(),
            dir: meta.is_dir(),
        })
    }

    /// Directories compare by device and inode only: their mtime changes with their contents.
    fn is_same_as(&self, now: &Self) -> bool {
        let same_object = self.dev == now.dev && self.ino == now.ino;
        same_object && (self.dir || (self.len == now.len && self.mtime == now.mtime))
    }
}

mod copy;
mod count;
mod journal;
mod move_op;
mod staging;
mod transfer;
#[cfg(test)]
mod tests;

pub use copy::*;
pub use count::*;
pub use journal::*;
pub use move_op::*;
pub use staging::*;
pub use transfer::*;
