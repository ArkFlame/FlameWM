//! Resolution workers and off-thread theme index refresh.
//!
//! Split from `icon_service.rs`: the worker loop and the theme rebuild owner
//! are the resolver responsibility. They are re-exported by the service facade
//! so every public `crate::icon_service::*` path stays unchanged. No behavior
//! or pixel changes: bodies are moved verbatim.

use std::io::Write;

use super::*;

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

/// Off-thread theme watch and rebuild owner.
///
/// [`IconLookupIndex::needs_rebuild`] stats the watch set and, on change, does
/// a full index build (directory walks). That work runs on one dedicated
/// thread here; callers only submit the current index and poll for the
/// result, so no UI or caller thread blocks on it. At most one check is in
/// flight; a finished result is held until polled. The thread exits and is
/// joined when the rebuilder is dropped.
/// Work for the rebuild thread: a throttled watch check of `current`, or a full build of
/// `current`'s search roots under an explicit theme chain.
enum ThemeJob {
    Watch(Arc<IconLookupIndex>),
    Theme {
        current: Arc<IconLookupIndex>,
        theme_names: Vec<String>,
    },
}

pub struct ThemeRebuilder {
    tx: Option<mpsc::Sender<ThemeJob>>,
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
        let (tx, rx) = mpsc::channel::<ThemeJob>();
        let state = Arc::new(RebuildState {
            in_flight: AtomicBool::new(false),
            ready: Mutex::new(None),
        });
        let thread_state = Arc::clone(&state);
        let handle = spawn_background(
            thread::Builder::new().name("icon-theme-rebuild".to_owned()),
            move || {
                background::lower_current_thread();
                rebuild_loop(&rx, &thread_state, wake.as_ref());
            },
        );
        // No thread means no sender: `request` then reports that no check was queued.
        Self {
            tx: handle.as_ref().map(|_| tx),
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
        true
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
        // Closing the sender ends the thread's `recv` loop.
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn rebuild_loop(
    rx: &Receiver<ThemeJob>,
    state: &RebuildState,
    wake: Option<&Arc<Mutex<UnixStream>>>,
) {
    while let Ok(job) = rx.recv() {
        let next = match job {
            // Throttled (5s) stat; a full build only when watched mtimes changed.
            ThemeJob::Watch(current) => current.needs_rebuild(),
            ThemeJob::Theme {
                current,
                theme_names,
            } => Some(IconLookupIndex::build(
                &theme_names,
                &current.data_dirs,
                current.generation.saturating_add(1),
            )),
        };
        if let Some(next) = next {
            if let Ok(mut slot) = state.ready.lock() {
                *slot = Some(Arc::new(next));
            }
            if let Some(wake) = wake
                && let Ok(mut stream) = wake.lock()
            {
                let _ = stream.write_all(&[1]);
            }
        }
        // Cleared after publishing so `is_idle` implies the result is visible.
        state.in_flight.store(false, Ordering::Release);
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
