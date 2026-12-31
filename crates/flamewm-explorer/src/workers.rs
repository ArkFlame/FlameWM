//! Background worker loops for the explorer: thumbnails, directory scans and file jobs.
//! Pure move out of main.rs; each loop talks to the UI through the shared wake socket.
use super::*;
use flamewm_explorer::refresh::{FactCache, union_changed};
use std::sync::{Mutex, OnceLock};

/// Longest a decoded thumbnail waits before its result is announced while more jobs are queued. A
/// fast burst (icons, small SVGs) used to wake the UI and run a full projection per decode; now at
/// most one projection per interval runs, and the last job of a burst always wakes immediately.
const THUMB_WAKE_INTERVAL: Duration = Duration::from_millis(40);

/// A fixed set of reused threads that run queued one-shot jobs, so a user action costs a channel
/// send instead of a thread spawn. Each worker holds the queue only while it waits for its next job.
pub(crate) struct JobPool {
    jobs: Sender<Box<dyn FnOnce() + Send + 'static>>,
}

impl JobPool {
    /// Starts `threads` workers named `name-<index>`. A thread that cannot start only shrinks the pool.
    pub(crate) fn start(name: &str, threads: usize) -> Self {
        let (jobs, queue) = mpsc::channel::<Box<dyn FnOnce() + Send + 'static>>();
        let queue = Arc::new(Mutex::new(queue));
        for index in 0..threads.max(1) {
            let queue = Arc::clone(&queue);
            let spawned = std::thread::Builder::new()
                .name(format!("{name}-{index}"))
                .spawn(move || {
                    loop {
                        let next = {
                            queue
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .recv()
                        };
                        match next {
                            Ok(job) => job(),
                            Err(_) => return,
                        }
                    }
                });
            if spawned.is_err() {
                // Thread exhaustion shrinks the pool instead of losing the explorer: idle lanes are
                // rare and a degraded pool still drains jobs. Report it once, not per failed lane.
                static WARNED: OnceLock<()> = OnceLock::new();
                if WARNED.set(()).is_ok() {
                    eprintln!(
                        "flamewm-explorer: {name} worker could not start; the pool keeps the lanes it has"
                    );
                }
                break;
            }
        }
        Self { jobs }
    }

    /// Queues `job` and reports whether it will run. When every worker is gone the job runs on its
    /// own thread; `Err` means that fallback thread could not start either, so the job was dropped.
    /// A caller that raised a busy flag before submitting can clear it on `Err`.
    pub(crate) fn submit_checked(
        &self,
        job: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        let Err(mpsc::SendError(job)) = self.jobs.send(Box::new(job)) else {
            return Ok(());
        };
        // Every pooled worker is gone (a panic or a failed start). A job still has to run, but a
        // refused thread must not panic the UI thread on a desktop already out of resources.
        std::thread::Builder::new()
            .name("flamewm-explorer-job".into())
            .spawn(job)
            .map(|_handle| ())
    }

    /// Queues `job`, reporting a dropped job once. See `submit_checked` for the failure case.
    pub(crate) fn submit(&self, job: impl FnOnce() + Send + 'static) {
        if let Err(error) = self.submit_checked(job) {
            static WARNED: OnceLock<()> = OnceLock::new();
            if WARNED.set(()).is_ok() {
                eprintln!("flamewm-explorer: background job dropped: {error}");
            }
        }
    }
}

/// Short background jobs (sidebar rebuilds, device actions, the coalesced resize flush) share two
/// reused lanes: one slow udisks call or a stale network mount must not delay the resize flush behind it.
pub(crate) fn aux_pool() -> &'static JobPool {
    static POOL: OnceLock<JobPool> = OnceLock::new();
    POOL.get_or_init(|| JobPool::start("flamewm-explorer-aux", 2))
}

/// Remote listings and downloads stream until done, so they own two reused lanes: one can keep copying
/// while another lists a folder, and a finished job leaves nothing to spawn next time.
pub(crate) fn remote_pool() -> &'static JobPool {
    static POOL: OnceLock<JobPool> = OnceLock::new();
    POOL.get_or_init(|| JobPool::start("flamewm-explorer-remote", 2))
}

/// Serves bounded Quick Look reads until the window drops its loader. Superseded generations are
/// abandoned before opening, between read chunks and before the answer is delivered.
pub(crate) fn preview_worker(
    job: flamewm_explorer::preview::Job,
    result: Sender<WorkerResult>,
    wake: UnixStream,
) {
    job.run(|(generation, entry, content)| {
        if result
            .send(WorkerResult::PreviewReady {
                generation,
                entry,
                content,
            })
            .is_ok()
        {
            wake_byte(&wake);
        }
    });
}

/// Decodes queued image keys one at a time, oldest first; the UI reads results from the cache, never waits on this thread.
/// A decode whose row scrolled away is abandoned at the next stage check and its result is never cached.
pub(crate) fn thumb_worker(
    queue: Arc<thumbs::ThumbQueue>,
    result: Sender<WorkerResult>,
    wake: UnixStream,
) {
    let disk_cache = thumbs::DiskThumbCache::user_cache();
    let mut last_wake: Option<Instant> = None;
    // A result whose wake was skipped because jobs were queued. The wake is still owed: a retain or clear
    // can empty the queue without a decode finishing, and then nothing else would announce the result.
    let mut unsent = false;
    loop {
        let next = if unsent {
            queue.pop_timeout(THUMB_WAKE_INTERVAL)
        } else {
            Some(queue.pop())
        };
        let Some(key) = next else {
            // The wait ended with the queue still empty: send the owed wake now.
            wake_byte(&wake);
            last_wake = Some(Instant::now());
            unsent = false;
            continue;
        };
        let edge = if key.size == u64::from(thumbs::GRID_THUMB_SIZE) {
            thumbs::GRID_THUMB_SIZE
        } else {
            thumbs::THUMB_SIZE
        };
        // The shared disk cache holds row-size canvases only: a grid request must neither load
        // one (wrong size) nor store into it. Folder art is grid-only, so no stale tint persists.
        let disk_cache = disk_cache
            .as_ref()
            .filter(|_| edge == thumbs::THUMB_SIZE);
        let rendered = disk_cache
            .and_then(|cache| queue.wants(&key).then(|| cache.load(&key)).flatten())
            .map_or_else(
                || thumbs::render_thumbnail_at(&key, edge, &mut || queue.wants(&key)),
                |cached| match cached {
                    Some(canvas) => thumbs::ThumbRender::Ready(canvas),
                    None => thumbs::ThumbRender::None,
                },
            );
        let pixels = match rendered {
            thumbs::ThumbRender::Cancelled => {
                queue.release(&key);
                continue;
            }
            thumbs::ThumbRender::Ready(canvas) => Some(canvas),
            thumbs::ThumbRender::None => None,
        };
        if let Some(cache) = disk_cache
            && queue.wants(&key)
        {
            cache.store(&key, pixels.as_deref());
        }
        queue.release(&key);
        if result
            .send(WorkerResult::Thumbnail { key, edge, pixels })
            .is_err()
        {
            // The UI result channel is gone (window closed): no decode can reach anyone, so stop
            // instead of burning the queue on a dead receiver.
            return;
        }
        let due = last_wake.is_none_or(|at| at.elapsed() >= THUMB_WAKE_INTERVAL);
        if queue.is_empty() || due {
            wake_byte(&wake);
            last_wake = Some(Instant::now());
            unsent = false;
        } else {
            unsent = true;
        }
    }
}

/// Whether one wake write counts as delivered. The wake socket is non-blocking, so `WouldBlock` means
/// the buffer already holds unread wake bytes and the UI is due to drain them: that is success too.
/// Any other error stays silent as before; a dead UI ends the workers on their next result send.
pub(crate) fn wake_result(result: &std::io::Result<()>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::WouldBlock,
    }
}

/// Writes one wake byte without ever blocking the worker (see `wake_result`).
pub(crate) fn wake_byte(wake: &UnixStream) {
    let mut writer = wake;
    let _delivered = wake_result(&writer.write_all(&[1]));
}

/// Claims the single in-flight search tick: true only when no tick was pending, so the caller sends it.
/// The UI clears the flag before it drains the results, so a claim that lost the race is always drained.
pub(crate) fn claim_tick(pending: &std::sync::atomic::AtomicBool) -> bool {
    !pending.swap(true, std::sync::atomic::Ordering::AcqRel)
}

/// Sends one result and wakes the UI. Returns false when the UI result channel is gone, so a
/// worker can stop instead of finishing work nobody will ever see.
pub(crate) fn send_wake(
    wake: &mut UnixStream,
    result: &Sender<WorkerResult>,
    message: WorkerResult,
) -> bool {
    let sent = result.send(message).is_ok();
    if sent {
        wake_byte(wake);
    }
    sent
}

/// Builds the reporter sink: sends each accepted snapshot to the UI and wakes it. `cancel`, when
/// given, is cancelled once the UI result channel is gone, so the job stops instead of running on
/// for a closed window.
fn snapshot_sink_impl(
    result: &Sender<WorkerResult>,
    wake: &UnixStream,
    cancel: Option<&CancellationToken>,
) -> impl FnMut(Snapshot) + Send + 'static {
    let (result, wake, cancel) = (result.clone(), wake.try_clone().ok(), cancel.cloned());
    move |snapshot: Snapshot| {
        if result
            .send(WorkerResult::Progress(Box::new(snapshot)))
            .is_err()
        {
            if let Some(cancel) = &cancel {
                cancel.cancel();
            }
        } else if let Some(wake) = wake.as_ref() {
            wake_byte(wake);
        }
    }
}

/// Where the reporter's accepted snapshots go: the UI result channel plus the wake byte.
/// A dropped UI cancels the job through its own token.
pub(crate) fn snapshot_sink_cancellable(
    result: &Sender<WorkerResult>,
    wake: &UnixStream,
    cancel: &CancellationToken,
) -> impl FnMut(Snapshot) + Send + 'static {
    snapshot_sink_impl(result, wake, Some(cancel))
}

/// Counts the batch, then runs `body` with the terminal snapshot published from
/// the outcome. Counting and every byte/entry/item update happen on this worker
/// thread; the UI only ever sees snapshots.
pub(crate) fn run_transfer(
    reporter: &mut progress::Reporter,
    cancel: &CancellationToken,
    body: impl FnOnce(&mut progress::Reporter) -> BatchReport,
) -> BatchReport {
    reporter.announce(JobState::Counting);
    let report = if cancel.is_cancelled() {
        BatchReport {
            cancelled: true,
            ..BatchReport::default()
        }
    } else {
        reporter.announce(JobState::Running);
        body(reporter)
    };
    reporter.finish(if report.cancelled {
        JobState::Cancelled
    } else if report.failed > 0 {
        JobState::PartiallyFailed
    } else {
        JobState::Completed
    });
    report
}
/// Rows on screen plus their overscan band, as listing indices (start, end), written by the UI on every
/// projection. The metadata fill reads it before each batch, so the rows the user is looking at, and the
/// rows about to scroll in, get their facts first.
static FACT_WINDOW_START: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static FACT_WINDOW_END: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Publishes the row window the UI is showing; the fill worker reads it.
pub(crate) fn set_fact_window(start: usize, end: usize) {
    FACT_WINDOW_START.store(start, std::sync::atomic::Ordering::Relaxed);
    FACT_WINDOW_END.store(end, std::sync::atomic::Ordering::Relaxed);
}
fn visible_fact_window() -> std::ops::Range<usize> {
    FACT_WINDOW_START.load(std::sync::atomic::Ordering::Relaxed)
        ..FACT_WINDOW_END.load(std::sync::atomic::Ordering::Relaxed)
}

/// Streams each listing as sorted batches (first rows paint early), then sends the complete sorted listing.
/// A newer queued scan abandons the current one while reading, including hidden-only directories.
/// Changed names a job still owes its listing: a refresh with unknown names owes unknown.
fn owed_names(job: &WorkerJob) -> Option<Vec<std::ffi::OsString>> {
    match job {
        WorkerJob::Scan { changed, .. } => changed.clone(),
        _ => None,
    }
}

/// The newer job inherits the names a superseded job still owes, so no name change is lost when a
/// refresh is cancelled. Unknown on either side stays unknown.
fn supersede_names(owed: Option<Vec<std::ffi::OsString>>, newer: WorkerJob) -> WorkerJob {
    match newer {
        WorkerJob::Scan {
            generation,
            path,
            hidden,
            sort,
            stream,
            changed,
        } => WorkerJob::Scan {
            generation,
            path,
            hidden,
            sort,
            stream,
            changed: union_changed(owed, changed),
        },
        other => other,
    }
}

pub(crate) fn scan_worker(
    rx: Receiver<WorkerJob>,
    result: Sender<WorkerResult>,
    mut wake: UnixStream,
) {
    let mut next: Option<WorkerJob> = None;
    // Facts of the last complete listing this thread filled; a live refresh of the same folder reuses them.
    let mut cache: Option<FactCache> = None;
    loop {
        let mut job = match next.take() {
            Some(job) => job,
            None => match rx.recv() {
                Ok(job) => job,
                Err(_) => return,
            },
        };
        // Obsolete queued navigation requests must never block the latest scan.
        while let Ok(newer) = rx.try_recv() {
            job = supersede_names(owed_names(&job), newer);
        }
        let WorkerJob::Scan {
            generation,
            path,
            hidden,
            sort,
            stream,
            changed,
        } = job
        else {
            continue;
        };
        let owed = changed.clone();
        let mut all = Vec::new();
        let mut first = true;
        // Set when a result could not be delivered: the UI is gone, so the scan stops at the next
        // batch instead of reading a huge directory for nobody.
        let mut dead = false;
        // A newer queued job cancels this scan and any metadata fill still running for it. A
        // disconnected queue means the explorer closed: cancel too, so the top `recv` returns.
        let mut newer_job = || match rx.try_recv() {
            Ok(newer) => {
                next = Some(supersede_names(owed.clone(), newer));
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => true,
            Err(mpsc::TryRecvError::Empty) => false,
        };
        let streamed = list_directory_capped(
            &path,
            hidden,
            |mut batch| {
                // The worker sorts in the exact display order, so the UI thread installs the listing
                // without re-sorting it (and a live refresh sends one complete listing, no batches).
                view::sort_entries(&mut batch, sort);
                if stream {
                    all.extend(batch.iter().cloned());
                    let sent = send_wake(
                        &mut wake,
                        &result,
                        WorkerResult::ScanBatch {
                            generation,
                            path: path.clone(),
                            first,
                            entries: batch,
                        },
                    );
                    first = false;
                    dead = !sent;
                } else {
                    all.extend(batch);
                }
                !dead
            },
            &mut newer_job,
        );
        let truncated = streamed.as_ref().is_ok_and(|outcome| outcome.truncated);
        match streamed.map(|outcome| outcome.completed) {
            Ok(false) => {}
            Ok(true) => {
                view::sort_entries(&mut all, sort);
                // Size and Modified orders read a fact field in the comparator, and a live refresh of any
                // non-Name order merges by equality, so both keep the eager whole-listing fill. A Name
                // listing ships its rows now and fills the rest: Name never reads a fact field, so an
                // early publish cannot misorder rows, and the fill still visits every pending row (the
                // final entries are identical to an eager fill).
                let eager = matches!(sort.column, Column::Size | Column::Modified)
                    || (!stream && !matches!(sort.column, Column::Name));
                if eager {
                    // A live refresh copies the facts the cache can vouch for. Known changed names are
                    // the only rows lstat'ed besides new names; unknown names fall back to the rotating
                    // window. The first listing of a folder has no cache.
                    if let Some(known) = cache.as_ref().filter(|_| !stream) {
                        known.carry_into(&path, &mut all, changed.as_deref());
                    }
                    if !fill_entry_facts_in_place(&mut all, || 0..usize::MAX, &mut newer_job) {
                        continue;
                    }
                    // The cache keeps only the facts; `all` then moves into the result with no row copy.
                    cache = Some(FactCache::after_listing(cache.as_ref(), &path, &all));
                    if !send_wake(
                        &mut wake,
                        &result,
                        WorkerResult::Scanned {
                            generation,
                            entries: Ok(all),
                            path,
                            truncated,
                        },
                    ) {
                        return;
                    }
                } else {
                    // A Name-ordered live refresh carries the facts the cache can vouch for (changed
                    // names and the rotating window stay pending), publishes the listing at once, and
                    // lets the visible-first fill finish the pending rows instead of statting the whole
                    // directory first. The first listing of a folder has no cache, so every row stays
                    // pending and the fill still fills them all; only the order of work changes.
                    if !stream && let Some(known) = cache.as_ref() {
                        known.carry_into(&path, &mut all, changed.as_deref());
                        // Rows the carry left pending (window, named changes) keep their last-known
                        // facts as placeholders flagged pending, so the UI never shows them as fresh
                        // and the Facts batch below overwrites them on revalidation.
                        known.carry_into_provisional(&path, &mut all);
                    }
                    if !send_wake(
                        &mut wake,
                        &result,
                        WorkerResult::Scanned {
                            generation,
                            entries: Ok(all.clone()),
                            path: path.clone(),
                            truncated,
                        },
                    ) {
                        return;
                    }
                    // Visible-first: the window the UI last projected fills before the rest of the folder.
                    let filled = fill_entry_facts_cancellable(
                        &mut all,
                        visible_fact_window,
                        |facts| {
                            let sent = send_wake(
                                &mut wake,
                                &result,
                                WorkerResult::Facts {
                                    generation,
                                    path: path.clone(),
                                    entries: facts,
                                },
                            );
                            dead = !sent;
                            sent
                        },
                        &mut newer_job,
                    );
                    // A finished fill is a complete, current listing: the next refresh can build on it.
                    if filled {
                        cache = Some(FactCache::after_listing(cache.as_ref(), &path, &all));
                    }
                    if dead {
                        return;
                    }
                }
            }
            Err(error) => {
                dead = !send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::Scanned {
                        generation,
                        entries: Err(error),
                        path,
                        truncated: false,
                    },
                );
            }
        }
        if dead {
            return;
        }
    }
}
/// Moves one path to the user's Trash and returns the restorable journal entry.
pub(crate) fn trash_one(path: &Path) -> std::io::Result<Undo> {
    // The uid of a running process does not change, so read `/proc/self/status` once per process.
    static UID: OnceLock<u32> = OnceLock::new();
    let home = home_dir_opt()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no home directory"))?;
    // Relative or empty `XDG_DATA_HOME` is ignored (XDG spec); never join it under the cwd.
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let uid = if let Some(uid) = UID.get() {
        *uid
    } else {
        let uid = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| flamewm_desktop_core::trash::current_uid_from_proc(&s))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "cannot determine current user",
                )
            })?;
        let _ = UID.set(uid);
        uid
    };
    Trash::move_to_trash(path, &home, &data, uid)
        .map(|item| {
            let id = jobs::FileId::of(&item.stored);
            Undo::Trashed {
                original: item.original,
                stored: item.stored,
                info: item.info,
                id,
            }
        })
        .map_err(|e| std::io::Error::other(e.to_string()))
}
/// Undo (`undoing`) or redo the newest operation of the bounded history and report it in status text.
/// An operation that stops part-way leaves the items it did not reach on their stack, so the rest of
/// the batch can still be reverted or re-applied.
pub(crate) fn history_step(
    undoing: bool,
    trash: &mut dyn FnMut(&Path) -> std::io::Result<Undo>,
) -> Result<String, String> {
    let mut journal = jobs::journal()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let group = if undoing {
        journal.take_last()
    } else {
        journal.take_redo()
    };
    let Some(group) = group else {
        return Err(if undoing {
            "Nothing to undo"
        } else {
            "Nothing to redo"
        }
        .to_owned());
    };
    let total = group.len();
    let label = jobs::describe_group(&group);
    let jobs::Applied {
        done,
        rest,
        error,
        warnings,
    } = jobs::apply_group(&group, undoing, trash);
    let count = done.len();
    // A moved item that went through can still leave its parked original behind; say where it is.
    let note = if warnings.is_empty() {
        String::new()
    } else {
        format!(". {}", warnings.join("; "))
    };
    // Entries that went through move to the other stack; the ones not reached stay where they were.
    if undoing {
        if !done.is_empty() {
            journal.push_redo(done);
        }
        if !rest.is_empty() {
            journal.push_undo(rest);
        }
    } else {
        if !done.is_empty() {
            journal.push_undo(done);
        }
        if !rest.is_empty() {
            journal.push_redo(rest);
        }
    }
    let verb = if undoing { "Undid" } else { "Redid" };
    match error {
        None => Ok(format!("{verb}: {label}{note}")),
        Some(error) if count == 0 => Err(format!(
            "{} failed: {error}{note}",
            if undoing { "Undo" } else { "Redo" }
        )),
        Some(error) => Err(format!(
            "{verb} {count} of {total} items; stopped: {error}{note}"
        )),
    }
}
pub(crate) fn worker(rx: Receiver<WorkerJob>, result: Sender<WorkerResult>, mut wake: UnixStream) {
    for job in rx {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
            WorkerJob::Scan { .. } => true,
            WorkerJob::Transfer {
                sources,
                directory,
                move_it,
                conflict,
                cancel,
            } => {
                let mut reporter = progress::Reporter::connected(
                    JobId::next(),
                    cancel.clone(),
                    snapshot_sink_cancellable(&result, &wake, &cancel),
                );
                reporter.announce(JobState::Counting);
                let totals = if cancel.is_cancelled()
                    || !jobs::batch_needs_count(&sources, &directory, move_it)
                {
                    Default::default()
                } else {
                    jobs::count_sources(&sources, &cancel)
                };
                reporter.set_totals(totals.bytes, totals.items);
                let mut report = run_transfer(&mut reporter, &cancel, |reporter| {
                    jobs::transfer_batch_with(
                        &sources, &directory, move_it, conflict, &cancel, reporter,
                    )
                });
                jobs::record(report.undo.drain(..));
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::BatchCompleted {
                        report,
                        action: if move_it { "Moved" } else { "Copied" },
                        cut_sources: move_it.then_some(sources),
                    },
                )
            }
            WorkerJob::Drop {
                sources,
                directory,
                force_copy,
                cancel,
            } => {
                let mut reporter = progress::Reporter::connected(
                    JobId::next(),
                    cancel.clone(),
                    snapshot_sink_cancellable(&result, &wake, &cancel),
                );
                reporter.announce(JobState::Counting);
                let totals = if cancel.is_cancelled()
                    || !jobs::batch_needs_count(&sources, &directory, !force_copy)
                {
                    Default::default()
                } else {
                    jobs::count_sources(&sources, &cancel)
                };
                reporter.set_totals(totals.bytes, totals.items);
                let mut report = run_transfer(&mut reporter, &cancel, |reporter| {
                    jobs::transfer_drop_batch_with(
                        &sources, &directory, force_copy, &cancel, reporter,
                    )
                });
                jobs::record(report.undo.drain(..));
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::BatchCompleted {
                        report,
                        action: "Transferred",
                        cut_sources: None,
                    },
                )
            }
            WorkerJob::Trash { paths } => {
                let mut report = BatchReport::default();
                for path in &paths {
                    match trash_one(path) {
                        Ok(undo) => {
                            report.completed += 1;
                            report.undo.push(undo);
                        }
                        Err(error) => report.record(path, Err(error)),
                    }
                }
                jobs::record(report.undo.drain(..));
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::BatchCompleted {
                        report,
                        action: "Trashed",
                        cut_sources: None,
                    },
                )
            }
            WorkerJob::Delete { paths } => {
                // Permanent delete is only reached after the user confirms; nothing is journaled.
                let mut report = BatchReport::default();
                for path in &paths {
                    let meta = fs::symlink_metadata(path);
                    // A folder the user owns but has blocked (mode 000 etc.) is unlocked first, so the
                    // recursive removal can list it; entries owned by others are left untouched.
                    let removed = meta.and_then(|m| {
                        if m.is_dir() {
                            let _ = flamewm_explorer::access::unlock_owned_tree(path);
                            fs::remove_dir_all(path)
                        } else {
                            fs::remove_file(path)
                        }
                    });
                    report.record(path, removed);
                }
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::BatchCompleted {
                        report,
                        action: "Deleted",
                        cut_sources: None,
                    },
                )
            }
            WorkerJob::EmptyTrash { base } => {
                let mut report = BatchReport::default();
                // A symlinked or non-directory base/`files`/`info` is an error the user must see, not a silent
                // "Emptied Trash". The shared empty then removes every stored item and every `.trashinfo`,
                // including orphans and unreadable records that a listing cannot show.
                let outcome = trash::check_base(&base).and_then(|()| {
                    flamewm_desktop_core::trash::Trash::empty_base(&base)
                        .map(|_| ())
                        .map_err(|error| std::io::Error::other(error.to_string()))
                });
                report.record(&base, outcome);
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::BatchCompleted {
                        report,
                        action: "Emptied Trash",
                        cut_sources: None,
                    },
                )
            }
            WorkerJob::Restore { base, stored } => {
                // The record is read by its stored name, not searched for in a capped listing, so a large
                // Trash restores any item. A failed read is the job's error, not "no longer in the Trash".
                let done = match trash::entry_for_stored(&base, &stored) {
                    Ok(Some(entry)) => trash::restore(&entry)
                        .map(|dest| format!("Restored to {}", dest.display()))
                        .map_err(|e| e.to_string()),
                    Ok(None) => Err("Item is no longer in the Trash".to_owned()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        Err("Item is no longer in the Trash".to_owned())
                    }
                    Err(error) => Err(error.to_string()),
                };
                send_wake(&mut wake, &result, WorkerResult::Completed(done))
            }
            WorkerJob::Create { directory } => {
                let done = create_new_folder(&directory);
                if let Ok(path) = &done {
                    jobs::record([Undo::Created { path: path.clone() }]);
                }
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::FolderCreated(done.map_err(|e| e.to_string())),
                )
            }
            WorkerJob::BulkRename { renames } => {
                let moved = |(from, to): &flamewm_explorer::bulk_rename::Rename| Undo::Moved {
                    from: from.clone(),
                    to: to.clone(),
                    id: jobs::FileId::of(to),
                };
                let (result_message, keep_open) =
                    match flamewm_explorer::bulk_rename::rename_all_or_none(&renames) {
                        Ok(()) => {
                            jobs::record(renames.iter().map(moved));
                            (Ok(format!("Renamed {} items", renames.len())), true)
                        }
                        Err(failure) => {
                            // Only renames that could not be put back stay in effect; they are journaled
                            // so Undo can reverse them.
                            jobs::record(failure.stuck.iter().map(moved));
                            let item = failure
                                .source
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            let message = if failure.stuck.is_empty() {
                                format!("Nothing was renamed: {item}: {}", failure.error)
                            } else {
                                format!(
                                    "Rename stopped at {item}: {}. {} renamed item(s) could not be put back; Undo reverses them",
                                    failure.error,
                                    failure.stuck.len()
                                )
                            };
                            (Err(message), failure.stuck.is_empty())
                        }
                    };
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::BulkRenameCompleted {
                        result: result_message,
                        keep_open,
                    },
                )
            }
            WorkerJob::Rename { from, to } => {
                let done = flamewm_desktop_core::file_actions::rename_entry_no_replace(&from, &to);
                if done.is_ok() {
                    jobs::record([Undo::Moved {
                        from: from.clone(),
                        to: to.clone(),
                        id: jobs::FileId::of(&to),
                    }]);
                }
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::RenameCompleted(
                        done.map(|()| "Renamed".to_owned())
                            .map_err(|e| e.to_string()),
                    ),
                )
            }
            WorkerJob::Undo => {
                let done = history_step(true, &mut trash_one);
                send_wake(&mut wake, &result, WorkerResult::Completed(done))
            }
            WorkerJob::Redo => {
                let done = history_step(false, &mut trash_one);
                send_wake(&mut wake, &result, WorkerResult::Completed(done))
            }
            WorkerJob::Remote { fs, op } => {
                remote_job(&fs, op, &mut wake, &result);
                true
            }
        }));
        match outcome {
            Ok(true) => {}
            // The UI result channel is gone: no queued job can reach anyone, so stop instead of
            // running work for a closed window.
            Ok(false) => return,
            Err(_) => {
                // A panicking job must not kill this worker or leave the UI busy forever: report
                // the same terminal shape a failed job uses, then keep serving the queue.
                if !send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::Completed(Err("File worker stopped".to_owned())),
                ) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod wake_tests {
    use super::*;
    use std::io::{ErrorKind, Write};

    #[test]
    fn would_block_counts_as_delivered_and_real_errors_do_not() {
        assert!(wake_result(&Ok(())));
        assert!(wake_result(&Err(std::io::Error::from(
            ErrorKind::WouldBlock
        ))));
        assert!(!wake_result(&Err(std::io::Error::from(
            ErrorKind::BrokenPipe
        ))));
    }

    #[test]
    fn wake_byte_returns_on_a_full_non_blocking_socket() {
        let (writer, _reader) = UnixStream::pair().expect("socketpair");
        writer.set_nonblocking(true).expect("nonblocking");
        let mut queued = 0usize;
        while (&writer).write(&[1]).is_ok() {
            queued += 1;
        }
        assert!(queued > 0);
        wake_byte(&writer);
    }

    #[test]
    fn claim_tick_lets_one_tick_through_until_the_ui_clears_it() {
        let pending = std::sync::atomic::AtomicBool::new(false);
        assert!(claim_tick(&pending));
        assert!(!claim_tick(&pending));
        pending.store(false, std::sync::atomic::Ordering::Release);
        assert!(claim_tick(&pending));
    }
}
