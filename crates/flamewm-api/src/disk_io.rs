//! One shared background worker for deferred disk writes.
//!
//! A UI or compositor turn serializes its state and calls [`submit`] (or [`submit_at`] to defer the
//! write); a single lazily started thread runs the write, so the turn never waits on `fsync`, a
//! rename or a quarantine read.
//!
//! * One thread per process, started by the first submit.
//! * Delayed: a job runs at or after its due time. A debounced writer submits again with a later
//!   due time as its input changes, and the newer job replaces the older one.
//! * Coalescing: a job that has not started for a path is replaced by a newer job for the same path.
//!   Each job writes a whole file, so the newest one is all that matters.
//! * Bounded: at most [`MAX_PENDING`] distinct paths wait. A submit past that limit runs inline, so
//!   nothing is dropped and memory stays bounded. [`try_submit_at`] never runs inline.
//! * Failures and panics are logged with the owner label; the caller has already returned, and the
//!   worker keeps running.
//! * [`wait_idle`] drains the jobs that are due, up to a deadline. Shutdown calls it before its own
//!   synchronous writes, so an older queued write cannot land after a newer one.
//!
//! Durability: a queued job is lost if the process dies before the worker runs it. Anything that
//! must survive exit (settings at logout, the lock state) must call [`wait_idle`] or write
//! synchronously.

use std::collections::BTreeMap;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::{ErrorCode, FlameError, FlameResult};

/// One deferred write. It runs once on the worker and owns everything it writes.
pub type Job = Box<dyn FnOnce() -> FlameResult<()> + Send>;

/// Distinct paths allowed to wait at once. A submit beyond this runs inline on the caller.
pub const MAX_PENDING: usize = 256;

struct Pending {
    owner: &'static str,
    /// Earliest time the job may run.
    due: Instant,
    job: Job,
}

#[derive(Default)]
struct Queue {
    /// Jobs not yet started, keyed by the file they write.
    jobs: BTreeMap<PathBuf, Pending>,
    /// True while the worker runs a batch taken from `jobs`.
    busy: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    /// Signalled when a job is queued, and to wake the worker when a delayed job falls due.
    ready: Condvar,
    /// Signalled when the worker finishes a batch and no queued job is due.
    idle: Condvar,
}

static SHARED: Shared = Shared::new();
static STARTED: OnceLock<bool> = OnceLock::new();

/// True when a queued job is due at `now` or earlier.
fn any_due(queue: &Queue, now: Instant) -> bool {
    queue.jobs.values().any(|pending| pending.due <= now)
}

impl Shared {
    const fn new() -> Self {
        Self {
            queue: Mutex::new(Queue {
                jobs: BTreeMap::new(),
                busy: false,
            }),
            ready: Condvar::new(),
            idle: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `job` for `path` to run at or after `due`, replacing a queued job for the same path.
    /// Gives the job back when the queue is full and `path` is not already queued, so the caller can
    /// run it.
    fn enqueue(
        &self,
        path: PathBuf,
        owner: &'static str,
        due: Instant,
        job: Job,
    ) -> Result<(), Job> {
        let mut queue = self.lock();
        if queue.jobs.len() >= MAX_PENDING && !queue.jobs.contains_key(&path) {
            return Err(job);
        }
        queue.jobs.insert(path, Pending { owner, due, job });
        drop(queue);
        self.ready.notify_one();
        Ok(())
    }

    /// Blocks until a queued job is due, then takes every due job and marks the worker busy.
    fn next_batch(&self) -> BTreeMap<PathBuf, Pending> {
        let mut queue = self.lock();
        loop {
            let next = queue.jobs.values().map(|pending| pending.due).min();
            let now = Instant::now();
            match next {
                None => {
                    queue = self
                        .ready
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Some(next) if next <= now => break,
                Some(next) => {
                    queue = self
                        .ready
                        .wait_timeout(queue, next - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
        }
        queue.busy = true;
        let now = Instant::now();
        let mut batch = BTreeMap::new();
        for (path, pending) in std::mem::take(&mut queue.jobs) {
            if pending.due <= now {
                batch.insert(path, pending);
            } else {
                queue.jobs.insert(path, pending);
            }
        }
        batch
    }

    fn run(&self) {
        loop {
            for (_, pending) in self.next_batch() {
                report(pending.owner, run_job(pending.job));
            }
            let mut queue = self.lock();
            queue.busy = false;
            if !any_due(&queue, Instant::now()) {
                self.idle.notify_all();
            }
        }
    }

    /// Waits until no batch runs and no queued job is due. `false` when `timeout` passes first.
    /// Jobs due later are not waited for: they stay queued.
    fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut queue = self.lock();
        while queue.busy || any_due(&queue, Instant::now()) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            queue = match self.idle.wait_timeout(queue, left) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }
}

/// Starts the worker once. `false` when the thread could not be created; [`try_submit_at`] then
/// refuses jobs, and [`submit_at`] runs each one inline, so a write is never silently dropped.
fn worker_started() -> bool {
    *STARTED.get_or_init(|| {
        thread::Builder::new()
            .name("flamewm-disk-io".to_owned())
            .spawn(|| SHARED.run())
            .is_ok()
    })
}

fn report(owner: &str, result: FlameResult<()>) {
    if let Err(error) = result {
        crate::diag_eprintln!("flamewm: background {owner} save failed: {error:?}");
    }
}

/// Runs one job, turning a panic into an error so the worker survives it.
fn run_job(job: Job) -> FlameResult<()> {
    panic::catch_unwind(AssertUnwindSafe(job)).unwrap_or_else(|_| {
        Err(FlameError::new(
            ErrorCode::IoFailure,
            "background write panicked",
        ))
    })
}

/// Queues `job`, which writes `path`, to run as soon as the worker is free. `owner` labels failure
/// logs. Runs inline when the worker is unavailable or its queue is full.
pub fn submit(path: PathBuf, owner: &'static str, job: Job) {
    submit_at(Instant::now(), path, owner, job);
}

/// Queues `job`, which writes `path`, to run at or after `due`. A later job for the same path
/// replaces this one. Runs inline, ignoring `due`, when the worker is unavailable or its queue is
/// full, so the write is never dropped.
pub fn submit_at(due: Instant, path: PathBuf, owner: &'static str, job: Job) {
    if let Err(job) = try_submit_at(due, path, owner, job) {
        report(owner, run_job(job));
    }
}

/// Like [`submit_at`], but never runs the job on the caller. Gives the job back when the worker is
/// unavailable or its queue is full, for callers that can wait for the next attempt instead.
///
/// # Errors
///
/// Returns the job unchanged when it was not queued.
pub fn try_submit_at(
    due: Instant,
    path: PathBuf,
    owner: &'static str,
    job: Job,
) -> Result<(), Job> {
    if !worker_started() {
        return Err(job);
    }
    SHARED.enqueue(path, owner, due, job)
}

/// Blocks until every queued write that is due has run, or until `timeout` passes. Returns `true`
/// when they drained in time. Writes due later are not waited for.
pub fn wait_idle(timeout: Duration) -> bool {
    SHARED.wait_idle(timeout)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    fn tagged(seen: &Arc<AtomicUsize>, tag: usize) -> Job {
        let seen = Arc::clone(seen);
        Box::new(move || {
            seen.store(tag, Ordering::SeqCst);
            Ok(())
        })
    }

    #[test]
    fn newer_job_for_a_queued_path_replaces_the_older_one() {
        let shared = Shared::new();
        let seen = Arc::new(AtomicUsize::new(0));
        let path = PathBuf::from("/unused/state.txt");
        let now = Instant::now();
        shared
            .enqueue(path.clone(), "test", now, tagged(&seen, 1))
            .unwrap_or_else(|_| panic!("first job queues"));
        shared
            .enqueue(path, "test", now, tagged(&seen, 2))
            .unwrap_or_else(|_| panic!("replacement queues"));
        let batch = shared.next_batch();
        assert_eq!(batch.len(), 1, "one write per path");
        for (_, pending) in batch {
            assert!(run_job(pending.job).is_ok());
        }
        assert_eq!(seen.load(Ordering::SeqCst), 2, "the newest job runs");
    }

    #[test]
    fn job_due_later_stays_queued_until_its_time() {
        let shared = Shared::new();
        let seen = Arc::new(AtomicUsize::new(0));
        let now = Instant::now();
        let later = now + Duration::from_secs(3600);
        shared
            .enqueue(
                PathBuf::from("/unused/later.txt"),
                "test",
                later,
                tagged(&seen, 1),
            )
            .unwrap_or_else(|_| panic!("delayed job queues"));
        shared
            .enqueue(
                PathBuf::from("/unused/now.txt"),
                "test",
                now,
                tagged(&seen, 2),
            )
            .unwrap_or_else(|_| panic!("due job queues"));
        let batch = shared.next_batch();
        assert_eq!(batch.len(), 1, "only the due job is taken");
        assert_eq!(shared.lock().jobs.len(), 1, "the delayed job stays queued");
        assert!(!any_due(&shared.lock(), Instant::now()));
    }

    #[test]
    fn full_queue_refuses_new_paths_but_still_accepts_queued_ones() {
        let shared = Shared::new();
        let seen = Arc::new(AtomicUsize::new(0));
        let now = Instant::now();
        for index in 0..MAX_PENDING {
            let path = PathBuf::from(format!("/unused/{index}.txt"));
            assert!(shared.enqueue(path, "test", now, tagged(&seen, 1)).is_ok());
        }
        let overflow = PathBuf::from("/unused/overflow.txt");
        assert!(
            shared
                .enqueue(overflow, "test", now, tagged(&seen, 1))
                .is_err()
        );
        let existing = PathBuf::from("/unused/0.txt");
        assert!(
            shared
                .enqueue(existing, "test", now, tagged(&seen, 2))
                .is_ok()
        );
        assert_eq!(shared.lock().jobs.len(), MAX_PENDING);
    }

    #[test]
    fn panicking_job_becomes_an_error_and_does_not_escape() {
        let result = run_job(Box::new(|| panic!("job panic under test")));
        assert!(result.is_err());
    }

    #[test]
    fn submitted_write_runs_and_wait_idle_sees_it() {
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        submit(
            PathBuf::from("/unused/submitted.txt"),
            "test",
            Box::new(move || {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            }),
        );
        assert!(wait_idle(Duration::from_secs(5)));
        assert!(done.load(Ordering::SeqCst));
    }
}
