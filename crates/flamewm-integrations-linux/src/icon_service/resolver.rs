//! Resolution workers and off-thread theme index refresh.
//!
//! Split from `icon_service.rs`: the worker loop and the theme rebuild owner
//! are the resolver responsibility. They are re-exported by the service facade
//! so every public `crate::icon_service::*` path stays unchanged. No behavior
//! or pixel changes: bodies are moved verbatim.

use std::io::{self, Read, Write};
use std::sync::mpsc::TryRecvError;
use std::time::Instant;

use super::*;
use crate::icon_theme::IndexWatcher;

/// Spawns one service thread. A failed spawn is logged and yields `None` instead of panicking.
pub(super) fn spawn_background(
    builder: thread::Builder,
    body: impl FnOnce() + Send + 'static,
) -> Option<JoinHandle<()>> {
    match builder.spawn(body) {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("icon service: background thread not started: {err}");
            None
        }
    }
}

pub(super) fn worker_loop<R: IconResolve, F: Fn() -> R>(
    shared: Arc<SharedQueue>,
    result_tx: SyncSender<IconResult>,
    wake_tx: Option<Arc<Mutex<UnixStream>>>,
    result_cache: Arc<Mutex<ResultCache>>,
    completed: Arc<AtomicU64>,
    factory: F,
) {
    // Build the resolver on the first icon job, not when the worker thread starts:
    // a client that owns a wake FD but never requests icons must not pay for a
    // resolver (theme index and private caches), as in the shell icon loader.
    let mut resolver: Option<R> = None;
    // Epoch of the theme index this worker last adopted (0 = construction).
    let mut applied_epoch: u64 = 0;
    loop {
        // Peek the next key; serve from the shared result cache when a prior
        // worker already completed it (still forwards so waiter observes it).
        enum Next {
            Cached(IconResult),
            Resolve(Arc<IconKey>),
        }
        let next: Option<Next> = {
            let mut queue = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            while !queue.stopped && queue.high.is_empty() && queue.low.is_empty() {
                queue = shared
                    .ready
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if queue.stopped {
                return;
            }
            let Some(front_key) = queue
                .high
                .front()
                .map(|q| q.key.clone())
                .or_else(|| queue.low.front().map(|q| q.key.clone()))
            else {
                tracing::warn!("icon queue empty; skip tick (blast radius: waiter stays pending)");
                continue;
            };
            // Loaded before the lookup so a swap that lands after this load
            // tags the hit as older than the epoch the purge runs under.
            let theme_epoch = shared.theme_epoch.load(Ordering::Acquire);
            if let Some(hit) = result_cache.lock().ok().and_then(|mut c| c.get(&front_key)) {
                let queued = if queue.high.front().is_some_and(|q| q.key == front_key) {
                    queue.high.pop_front()
                } else {
                    queue.low.pop_front()
                };
                let Some(queued) = queued else {
                    tracing::warn!(
                        "cached icon job vanished; skip (blast radius: result undelivered)"
                    );
                    continue;
                };
                // Queue wait: envelope submitted_at -> dequeue, not Condvar idle.
                flamewm_profiler::record_elapsed("icon.queue.wait", queued.submitted_at.elapsed());
                Some(Next::Cached(IconResult {
                    key: queued.key,
                    result: hit,
                    completed_at: std::time::Instant::now(),
                    theme_epoch,
                }))
            } else {
                let Some(queued) = queue.high.pop_front().or_else(|| queue.low.pop_front()) else {
                    tracing::warn!("resolve job vanished; skip (blast radius: icon unresolved)");
                    continue;
                };
                flamewm_profiler::record_elapsed("icon.queue.wait", queued.submitted_at.elapsed());
                Some(Next::Resolve(queued.key))
            }
        };
        match next {
            Some(Next::Cached(done)) => {
                completed.fetch_add(1, Ordering::Relaxed);
                if result_tx.send(done).is_err() {
                    return;
                }
            }
            Some(Next::Resolve(key)) => {
                let resolver = resolver.get_or_insert_with(&factory);
                // Adopt a theme swap before resolving: the epoch check is one
                // atomic load; the index Arc is cloned under a short lock that
                // the UI thread also holds only for the swap itself.
                let epoch = shared.theme_epoch.load(Ordering::Acquire);
                if epoch != applied_epoch {
                    applied_epoch = epoch;
                    let index = shared.theme.lock().map_or_else(
                        |poisoned| Arc::clone(&poisoned.into_inner()),
                        |slot| Arc::clone(&slot),
                    );
                    resolver.apply_theme(index);
                }
                // Resolution runs without holding the queue lock.
                let result = resolver.resolve(&key);
                let ok = result.is_ok();
                let fallback = result
                    .as_ref()
                    .ok()
                    .and_then(|raster| raster.fallback_reason.as_ref());
                flamewm_debug::emit(
                    flamewm_debug::ICON_RESOLVE_RESULT,
                    flamewm_debug::ICON_RESOLVE_RESULT_COOLDOWN,
                    || format!("key={key:?} ok={ok}"),
                );
                if let Some(reason) = fallback {
                    flamewm_debug::emit(
                        flamewm_debug::ICON_FALLBACK,
                        flamewm_debug::ICON_FALLBACK_COOLDOWN,
                        || format!("key={key:?} reason={reason}"),
                    );
                }
                completed.fetch_add(1, Ordering::Relaxed);
                if result_tx
                    .send(IconResult {
                        result,
                        key,
                        completed_at: std::time::Instant::now(),
                        theme_epoch: epoch,
                    })
                    .is_err()
                {
                    return;
                }
            }
            None => return,
        }
        // Wake FD: one byte per completed result.
        if let Some(wake) = &wake_tx
            && let Ok(mut stream) = wake.lock()
        {
            let _ = stream.write_all(&[1]);
        }
    }
}

/// Shared state between a [`ThemeRebuilder`] and its rebuild thread.
struct RebuildState {
    /// Set by `request` before sending; cleared by the thread after the
    /// check (and after publishing any result into `ready`).
    in_flight: AtomicBool,
    /// Finished replacement index, waiting for the owner to poll it.
    ready: Mutex<Option<Arc<IconLookupIndex>>>,
}

/// Work for the rebuild thread.
enum ThemeJob {
    /// Watch check of `current`: arms the watch on it, and rebuilds when its directories changed.
    Watch(Arc<IconLookupIndex>),
    /// Full build of `current`'s roots under an explicit theme chain.
    Theme {
        current: Arc<IconLookupIndex>,
        theme_names: Vec<String>,
    },
    /// Watch `index` from now on. Produces no result and is not gated by `in_flight`.
    Adopt(Arc<IconLookupIndex>),
}

/// Off-thread theme watch and rebuild owner.
///
/// Changes are found by an inotify watch on the newest index's directories, or by a stat check
/// when that watch is unavailable. The rebuild thread blocks until a job, a directory event, or a
/// due check; it never wakes on a fixed timer. The full index build runs on that thread; callers
/// only submit jobs and poll for the result, so no UI or caller thread blocks on it. At most one
/// check is in flight; a finished result is held until polled. The thread exits and is joined
/// when the rebuilder is dropped.
pub struct ThemeRebuilder {
    tx: Option<mpsc::Sender<ThemeJob>>,
    /// Writer end of the job wake pipe; one byte per queued job wakes the thread's poll.
    job_wake: Option<UnixStream>,
    state: Arc<RebuildState>,
    handle: Option<JoinHandle<()>>,
}

impl ThemeRebuilder {
    /// Spawns the rebuild thread (idle until a request arrives).
    #[must_use]
    pub fn new() -> Self {
        Self::with_wake(None)
    }

    /// Like [`ThemeRebuilder::new`], but a published result also writes one byte to
    /// `wake`, the owner's reactor wake pipe, so an idle event loop picks it up.
    #[must_use]
    pub fn with_wake(wake: Option<Arc<Mutex<UnixStream>>>) -> Self {
        Self::with_notify(wake, None)
    }

    /// Like [`ThemeRebuilder::with_wake`], and also calls `hook` on the rebuild thread after each
    /// published result. The hook must not block.
    #[must_use]
    pub fn with_notify(
        wake: Option<Arc<Mutex<UnixStream>>>,
        hook: Option<Box<dyn Fn() + Send>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<ThemeJob>();
        let state = Arc::new(RebuildState {
            in_flight: AtomicBool::new(false),
            ready: Mutex::new(None),
        });
        let thread_state = Arc::clone(&state);
        let (job_reader, job_wake) = match job_pipe() {
            Ok((reader, writer)) => (Some(reader), Some(writer)),
            Err(err) => {
                eprintln!("icon service: rebuild wake pipe unavailable: {err}");
                (None, None)
            }
        };
        let handle = job_reader.and_then(|job_reader| {
            spawn_background(
                thread::Builder::new().name("icon-theme-rebuild".to_owned()),
                move || {
                    background::lower_current_thread();
                    rebuild_loop(
                        &rx,
                        job_reader,
                        &thread_state,
                        wake.as_ref(),
                        hook.as_deref(),
                    );
                },
            )
        });
        // No thread means no sender: `submit` then reports that no job was queued.
        Self {
            tx: handle.as_ref().map(|_| tx),
            job_wake,
            state,
            handle,
        }
    }

    /// Queues a watch check of `current`. Non-blocking. Returns `true` when a
    /// check was queued, `false` when one is already in flight or an
    /// unpolled result is waiting.
    pub fn request(&self, current: Arc<IconLookupIndex>) -> bool {
        self.submit(ThemeJob::Watch(current))
    }

    /// Makes `index` the watched snapshot, so later directory changes rebuild it. Non-blocking;
    /// call it whenever the shared index changes. Returns `false` if the thread is gone.
    pub fn adopt(&self, index: Arc<IconLookupIndex>) -> bool {
        let Some(tx) = &self.tx else {
            return false;
        };
        if tx.send(ThemeJob::Adopt(index)).is_err() {
            return false;
        }
        self.nudge();
        true
    }

    /// Queues a full build of `current`'s roots under `theme_names`. Same gating as
    /// [`ThemeRebuilder::request`].
    pub fn request_theme(&self, current: Arc<IconLookupIndex>, theme_names: Vec<String>) -> bool {
        self.submit(ThemeJob::Theme {
            current,
            theme_names,
        })
    }

    fn submit(&self, job: ThemeJob) -> bool {
        let Some(tx) = &self.tx else {
            return false;
        };
        if self.state.in_flight.swap(true, Ordering::AcqRel) {
            return false;
        }
        let has_ready = self.state.ready.lock().map_or(true, |slot| slot.is_some());
        if has_ready || tx.send(job).is_err() {
            self.state.in_flight.store(false, Ordering::Release);
            return false;
        }
        self.nudge();
        true
    }

    /// Wakes the rebuild thread's poll. Best effort: a full pipe already holds a pending wake.
    fn nudge(&self) {
        if let Some(wake) = &self.job_wake {
            let _ = (&*wake).write(&[1]);
        }
    }

    /// Takes the finished replacement index, if any. Never blocks on the
    /// rebuild thread (a short mutex guards only the slot swap).
    #[must_use]
    pub fn take(&self) -> Option<Arc<IconLookupIndex>> {
        self.state.ready.lock().ok()?.take()
    }

    /// `true` when no check is queued or running on the rebuild thread.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        !self.state.in_flight.load(Ordering::Acquire)
    }
}

impl Default for ThemeRebuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ThemeRebuilder {
    fn drop(&mut self) {
        // Dropping the sender and the wake writer ends the thread: `try_recv` reports
        // disconnect, and the poll reports hang-up.
        self.tx.take();
        self.job_wake.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Nonblocking wake pipe: the reader is polled by the rebuild thread, and the writer is nudged
/// once per queued job.
fn job_pipe() -> io::Result<(UnixStream, UnixStream)> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    writer.set_nonblocking(true)?;
    Ok((reader, writer))
}

fn drain_wake(reader: &mut UnixStream) {
    let mut sink = [0u8; 64];
    while let Ok(read) = reader.read(&mut sink)
        && read > 0
    {}
}

fn rebuild_loop(
    rx: &Receiver<ThemeJob>,
    mut job_reader: UnixStream,
    state: &RebuildState,
    wake: Option<&Arc<Mutex<UnixStream>>>,
    hook: Option<&(dyn Fn() + Send)>,
) {
    let mut watcher = IndexWatcher::default();
    loop {
        watcher.wait(&job_reader, Instant::now());
        drain_wake(&mut job_reader);
        loop {
            let job = match rx.try_recv() {
                Ok(job) => job,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            };
            let now = Instant::now();
            let (next, gated) = match job {
                ThemeJob::Adopt(index) => {
                    watcher.adopt(index, now);
                    (None, false)
                }
                ThemeJob::Watch(current) => (watcher.check(&current, now), true),
                ThemeJob::Theme {
                    current,
                    theme_names,
                } => {
                    let index = Arc::new(IconLookupIndex::build(
                        &theme_names,
                        &current.data_dirs,
                        current.generation.saturating_add(1),
                    ));
                    watcher.adopt(Arc::clone(&index), now);
                    (Some(index), true)
                }
            };
            if let Some(next) = next {
                publish(state, next, wake, hook);
            }
            // Cleared after publishing so `is_idle` implies the result is visible.
            if gated {
                state.in_flight.store(false, Ordering::Release);
            }
        }
        if let Some(next) = watcher.tick(Instant::now()) {
            publish(state, next, wake, hook);
        }
    }
}

/// Makes `next` the ready result, then runs the hook and the reactor wake.
fn publish(
    state: &RebuildState,
    next: Arc<IconLookupIndex>,
    wake: Option<&Arc<Mutex<UnixStream>>>,
    hook: Option<&(dyn Fn() + Send)>,
) {
    if let Ok(mut slot) = state.ready.lock() {
        *slot = Some(next);
    }
    if let Some(hook) = hook {
        hook();
    }
    if let Some(wake) = wake
        && let Ok(mut stream) = wake.lock()
    {
        let _ = stream.write_all(&[1]);
    }
}

#[cfg(test)]
mod spawn_tests {
    use super::*;

    #[test]
    fn failed_spawn_returns_none_instead_of_panicking() {
        // 2^50 bytes of stack cannot be mapped, so the spawn fails; it must not abort.
        let huge = thread::Builder::new().stack_size(1_usize << 50);
        assert!(spawn_background(huge, || {}).is_none());
    }

    #[test]
    fn successful_spawn_runs_body() {
        let (tx, rx) = mpsc::channel();
        assert!(
            spawn_background(thread::Builder::new(), move || {
                let _ = tx.send(());
            })
            .is_some()
        );
        assert!(rx.recv().is_ok());
    }
}

#[cfg(test)]
mod theme_tests {
    use std::io::Read;

    use super::*;
    use crate::icon_service::test_support::*;

    fn wait_until_idle<R: IconResolve>(service: &IconService<R>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !service.theme_rebuild_idle() {
            assert!(
                std::time::Instant::now() < deadline,
                "theme rebuild thread did not finish within deadline"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Fresh watch root plus a generation-3 index whose epoch mtime forces a rebuild check.
    fn stale_watch_index(tag: &str) -> (std::path::PathBuf, IconLookupIndex) {
        let root =
            std::env::temp_dir().join(format!("flamewm-service-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("watch root");
        let mut stale = IconLookupIndex::new(
            vec![root.clone()],
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            3,
        );
        // Epoch mtime never matches the real root, so the check must rebuild.
        stale.watch.force_stale();
        (root, stale)
    }

    /// Polls the rebuild slot until a finished index arrives or the deadline passes.
    fn poll_theme_index<R: IconResolve>(
        service: &IconService<R>,
        what: &str,
    ) -> Arc<IconLookupIndex> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(index) = service.poll_theme_rebuild() {
                return index;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{what} must arrive within deadline"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn submitted_theme_rebuild_completes_off_thread_with_next_generation() {
        let (service, _calls) = fake_service(1);
        let (root, stale) = stale_watch_index("rebuild");
        service.install_theme_index(Arc::new(stale));

        assert!(service.request_theme_rebuild(), "check must queue");
        let rebuilt = poll_theme_index(&service, "rebuilt index");
        wait_until_idle(&service);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(rebuilt.generation, 4, "rebuilt generation is installed + 1");
        assert_eq!(service.install_theme_index(rebuilt), 4);
        assert_eq!(service.theme_generation(), 4);
        assert!(service.poll_theme_rebuild().is_none(), "result taken once");
    }

    #[test]
    fn requested_theme_chain_builds_off_thread_with_next_generation() {
        let (service, _calls) = fake_service(1);
        service.install_theme_index(Arc::new(IconLookupIndex::build(&[], &[], 5)));

        let chain = vec!["flame-no-such-theme".to_owned(), "hicolor".to_owned()];
        assert!(
            service.request_theme_change(chain.clone()),
            "theme build must queue"
        );
        let built = poll_theme_index(&service, "requested theme index");
        wait_until_idle(&service);
        assert_eq!(
            built.theme_names, chain,
            "built index uses the requested chain"
        );
        assert_eq!(built.generation, 6, "built generation is installed + 1");
        assert_eq!(service.install_theme_index(built), 6);
    }

    #[test]
    fn published_theme_rebuild_wakes_reactor_fd() {
        let (service, _calls) = fake_service(1);
        let (root, stale) = stale_watch_index("wake");
        service.install_theme_index(Arc::new(stale));
        let mut reader = service
            .wake_reader
            .as_ref()
            .expect("wake pipe")
            .try_clone()
            .expect("clone wake reader");

        assert!(service.request_theme_rebuild(), "check must queue");
        wait_until_idle(&service);
        let mut byte = [0_u8; 1];
        let woke = reader
            .read(&mut byte)
            .expect("wake pipe readable after publish");
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            woke, 1,
            "a published theme rebuild must write the reactor wake fd"
        );
        assert!(
            service.poll_theme_rebuild().is_some(),
            "result is held for polling"
        );
    }

    #[test]
    fn unchanged_theme_queues_check_but_yields_no_new_index() {
        let (service, _calls) = fake_service(1);
        // Built index records the live watch mtime, so the check finds no change.
        let current = IconLookupIndex::build(&[], &[], 5);
        service.install_theme_index(Arc::new(current));

        assert!(service.request_theme_rebuild(), "check must queue");
        wait_until_idle(&service);
        assert!(
            service.poll_theme_rebuild().is_none(),
            "unchanged theme must not produce a replacement index"
        );
        assert_eq!(service.theme_generation(), 5, "generation unchanged");
        assert!(
            service.request_theme_rebuild(),
            "idle service accepts a new check"
        );
        wait_until_idle(&service);
        assert!(service.poll_theme_rebuild().is_none());
    }
}
