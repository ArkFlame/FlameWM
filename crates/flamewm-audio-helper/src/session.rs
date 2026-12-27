//! Request loop of the audio helper, generic over the `PulseAudio` backend so tests can drive it
//! with a fake backend and in-memory channels.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::FlameResult;
use flamewm_api::system::{
    AudioDefaultInputAction, AudioDefaultOutputAction, AudioMuteAction, AudioSnapshot,
    AudioVolumeAction, MAX_VOLUME_PERCENT, ServiceAvailability,
};
use flamewm_integrations_linux::audio_protocol::{AudioRequest, parse_request};

/// How long the first request of a helper process waits for `PulseAudio` to become ready.
pub const READY_WAIT: Duration = Duration::from_secs(2);
/// Readiness probes back off from the first interval to the cap instead of polling on a
/// fixed short tick: a backend that starts a moment late is still found, without a tight loop.
const READY_POLL_START: Duration = Duration::from_millis(50);
const READY_POLL_MAX: Duration = Duration::from_millis(500);

/// The `PulseAudio` operations the request loop needs.
pub trait Backend {
    fn snapshot(&self) -> AudioSnapshot;
    fn set_volume(&self, action: AudioVolumeAction) -> FlameResult<()>;
    fn set_mute(&self, action: AudioMuteAction) -> FlameResult<()>;
    fn set_default_output(&self, action: AudioDefaultOutputAction) -> FlameResult<()>;
    fn set_default_input(&self, action: AudioDefaultInputAction) -> FlameResult<()>;
    /// Work due on the serve thread while no request arrives (persistent sessions only). Runs when
    /// [`Backend::tick_after`] elapses or when the request source is woken.
    fn tick(&self) {}
    /// Time until the backend next needs [`Backend::tick`] on its own, or `None` when it needs none:
    /// the serve thread then sleeps until a request or a wake-up, with no periodic wake-ups.
    fn tick_after(&self) -> Option<Duration> {
        None
    }
    fn wait_until_ready(&self, limit: Duration) -> bool {
        wait_until_ready(self, limit)
    }
}

/// Wait until the backend reports ready, for at most `limit`. Returns whether it became ready.
pub fn wait_until_ready(backend: &(impl Backend + ?Sized), limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut delay = READY_POLL_START;
    loop {
        if backend.snapshot().availability == ServiceAvailability::Available {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep(delay.min(deadline - now));
        delay = (delay * 2).min(READY_POLL_MAX);
    }
}

/// Serve requests until the channel closes or the optional idle timeout expires.
///
/// The first request of the process waits up to `ready_wait` for the backend to become ready, so a
/// request sent right after spawn is applied instead of rejected. Later requests do not wait.
pub trait Requests {
    fn recv_timeout(&self, timeout: Duration) -> Result<String, RecvTimeoutError>;
    fn recv(&self) -> Result<String, RecvTimeoutError>;
    /// Waits for a request, or until `period` passes (`Some`) or a wake-up arrives, and returns
    /// `Ok(None)` for either so the serve loop can run [`Backend::tick`]. `None` waits without a
    /// deadline. The default ignores both and never returns `Ok(None)`.
    fn recv_tick(&self, _period: Option<Duration>) -> Result<Option<String>, RecvTimeoutError> {
        self.recv().map(Some)
    }
    /// Whether another request is already queued behind the one being served. A write that has
    /// successors skips its snapshot publish, so a slider burst costs one publish, not one per step.
    fn has_pending(&self) -> bool {
        false
    }
}

impl Requests for Receiver<String> {
    fn recv_timeout(&self, timeout: Duration) -> Result<String, RecvTimeoutError> {
        Receiver::recv_timeout(self, timeout)
    }

    fn recv(&self) -> Result<String, RecvTimeoutError> {
        Receiver::recv(self).map_err(|_| RecvTimeoutError::Disconnected)
    }
}

pub fn serve(
    backend: &impl Backend,
    requests: &impl Requests,
    publish: &dyn Fn(&AudioSnapshot),
    idle: Option<Duration>,
    ready_wait: Duration,
) {
    let mut first = true;
    loop {
        let request = match idle {
            Some(timeout) => requests.recv_timeout(timeout).map(Some),
            None => requests.recv_tick(backend.tick_after()),
        };
        let line = match request {
            Ok(Some(line)) => line,
            Ok(None) => {
                backend.tick();
                continue;
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
        };
        let mut ack_published = false;
        if std::mem::take(&mut first) && !backend.wait_until_ready(ready_wait) {
            eprintln!("flamewm-audio-helper: PulseAudio not ready after {ready_wait:?}");
            // Record the absent backend immediately so the shell degrades its volume controls
            // even when the first request is not a `get` and no write is ever attempted.
            publish(&backend.snapshot());
            ack_published = true;
        }
        match parse_request(&line) {
            Ok(AudioRequest::Get) => publish(&backend.snapshot()),
            Ok(AudioRequest::Volume(action)) if action.percent > MAX_VOLUME_PERCENT => {
                eprintln!(
                    "flamewm-audio-helper: volume {} is above the {MAX_VOLUME_PERCENT}% bound",
                    action.percent
                );
                reconcile(backend, publish, requests);
            }
            Ok(AudioRequest::Volume(action)) => match backend.set_volume(action) {
                Ok(()) => reconcile(backend, publish, requests),
                Err(error) => {
                    eprintln!("flamewm-audio-helper: volume rejected: {error}");
                    reconcile(backend, publish, requests);
                }
            },
            Ok(AudioRequest::Mute(action)) => match backend.set_mute(action) {
                Ok(()) => reconcile(backend, publish, requests),
                Err(error) => {
                    eprintln!("flamewm-audio-helper: mute rejected: {error}");
                    reconcile(backend, publish, requests);
                }
            },
            Ok(AudioRequest::DefaultOutput(action)) => match backend.set_default_output(action) {
                Ok(()) => reconcile(backend, publish, requests),
                Err(error) => {
                    eprintln!("flamewm-audio-helper: default output rejected: {error}");
                    reconcile(backend, publish, requests);
                }
            },
            Ok(AudioRequest::DefaultInput(action)) => match backend.set_default_input(action) {
                Ok(()) => reconcile(backend, publish, requests),
                Err(error) => {
                    eprintln!("flamewm-audio-helper: default input rejected: {error}");
                    reconcile(backend, publish, requests);
                }
            },
            Err(error) => {
                eprintln!("flamewm-audio-helper: {error}");
                // A line that does not parse (for example a percent outside `u8`) never reaches
                // a write, so reconcile here: the shell's generation-keyed optimistic slider
                // state gets its final ack with the true level instead of staying pending.
                // Skipped only when the failed first ready wait already published for this line.
                if !ack_published {
                    reconcile(backend, publish, requests);
                }
            }
        }
    }
}

/// Publish the backend's current snapshot after a write, accepted or rejected. An accepted write
/// lets the OSD show the device level at once instead of waiting on the subscription; a rejected
/// one shows the unchanged level instead of the one the key asked for. No dedupe: the subscription
/// publishes outside this loop, so a comparison against the last snapshot seen here could be stale
/// and suppress a needed update. A duplicate publish carries the same content and is harmless.
///
/// Skipped while more requests are queued: each later request is either a write that reconciles
/// again, or a `get` that publishes, so the last step of a burst still publishes the settled state.
fn reconcile(backend: &impl Backend, publish: &dyn Fn(&AudioSnapshot), requests: &impl Requests) {
    if !requests.has_pending() {
        publish(&backend.snapshot());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};

    use std::cell::Cell;

    use flamewm_api::FlameError;
    use flamewm_integrations_linux::audio_protocol::{SnapshotDecoder, encode_snapshot};

    /// Fake backend: rejects writes until `ready`, like the real context does before Ready.
    #[derive(Default)]
    struct FakeBackend {
        ready: Arc<AtomicBool>,
        applied: RefCell<Vec<String>>,
        /// The device sink level; only an accepted write changes it.
        device_volume: Cell<u8>,
    }

    impl Backend for FakeBackend {
        fn snapshot(&self) -> AudioSnapshot {
            AudioSnapshot {
                availability: if self.ready.load(Ordering::SeqCst) {
                    ServiceAvailability::Available
                } else {
                    ServiceAvailability::Unavailable
                },
                volume_percent: self.device_volume.get(),
                ..AudioSnapshot::default()
            }
        }

        fn set_volume(&self, action: AudioVolumeAction) -> FlameResult<()> {
            if !self.ready.load(Ordering::SeqCst) {
                return Err(FlameError::unavailable("not ready"));
            }
            self.applied
                .borrow_mut()
                .push(format!("volume {}", action.percent));
            self.device_volume.set(action.percent);
            Ok(())
        }

        fn set_mute(&self, action: AudioMuteAction) -> FlameResult<()> {
            if !self.ready.load(Ordering::SeqCst) {
                return Err(FlameError::unavailable("not ready"));
            }
            self.applied
                .borrow_mut()
                .push(format!("mute {}", action.muted));
            Ok(())
        }

        fn set_default_output(&self, _: AudioDefaultOutputAction) -> FlameResult<()> {
            Ok(())
        }

        fn set_default_input(&self, _: AudioDefaultInputAction) -> FlameResult<()> {
            Ok(())
        }
    }

    const VOLUME_LINE: &str = "volume sink:1 50 1 1";

    #[test]
    fn persistent_session_waits_for_owner_disconnect() {
        struct PersistentRequests;
        impl Requests for PersistentRequests {
            fn recv_timeout(&self, _: Duration) -> Result<String, RecvTimeoutError> {
                panic!("persistent sessions must not expire while idle");
            }

            fn recv(&self) -> Result<String, RecvTimeoutError> {
                Err(RecvTimeoutError::Disconnected)
            }
        }
        serve(
            &FakeBackend::default(),
            &PersistentRequests,
            &|_| {},
            None,
            Duration::ZERO,
        );
    }

    /// A backend with nothing pending must not ask the request source to wake on a period: an idle
    /// helper sleeps until a request, a Pulse change or a settings write.
    #[test]
    fn idle_backend_waits_without_a_period() {
        struct PeriodRecorder {
            periods: RefCell<Vec<Option<Duration>>>,
        }
        impl Requests for PeriodRecorder {
            fn recv_timeout(&self, _: Duration) -> Result<String, RecvTimeoutError> {
                panic!("persistent sessions must not expire while idle");
            }

            fn recv(&self) -> Result<String, RecvTimeoutError> {
                Err(RecvTimeoutError::Disconnected)
            }

            fn recv_tick(
                &self,
                period: Option<Duration>,
            ) -> Result<Option<String>, RecvTimeoutError> {
                self.periods.borrow_mut().push(period);
                Err(RecvTimeoutError::Disconnected)
            }
        }
        let requests = PeriodRecorder {
            periods: RefCell::new(Vec::new()),
        };
        serve(
            &FakeBackend::default(),
            &requests,
            &|_| {},
            None,
            Duration::ZERO,
        );
        assert_eq!(*requests.periods.borrow(), vec![None]);
    }

    fn feed(lines: &[&str]) -> Receiver<String> {
        let (sender, receiver) = mpsc::channel();
        for line in lines {
            sender.send((*line).to_owned()).expect("queue request");
        }
        receiver
    }

    #[test]
    fn request_before_ready_is_applied_once_ready() {
        let backend = FakeBackend::default();
        let ready = Arc::clone(&backend.ready);
        let requests = feed(&[VOLUME_LINE]);
        let flip = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            ready.store(true, Ordering::SeqCst);
        });
        serve(
            &backend,
            &requests,
            &|_| {},
            Some(Duration::from_secs(1)),
            Duration::from_secs(5),
        );
        flip.join().expect("flip thread");
        assert_eq!(*backend.applied.borrow(), vec!["volume 50".to_owned()]);
    }

    #[test]
    fn request_is_rejected_only_after_the_first_ready_wait_expires() {
        let backend = FakeBackend::default();
        let requests = feed(&[VOLUME_LINE, VOLUME_LINE]);
        let started = Instant::now();
        serve(
            &backend,
            &requests,
            &|_| {},
            Some(Duration::from_secs(1)),
            Duration::from_millis(50),
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "later requests must not wait again"
        );
        assert_eq!(backend.applied.borrow().len(), 0);
    }

    #[test]
    fn readiness_wait_backs_off_instead_of_tight_polling() {
        struct CountingBackend {
            polls: RefCell<Vec<Instant>>,
        }
        impl Backend for CountingBackend {
            fn snapshot(&self) -> AudioSnapshot {
                self.polls.borrow_mut().push(Instant::now());
                AudioSnapshot::default()
            }
            fn set_volume(&self, _: AudioVolumeAction) -> FlameResult<()> {
                Ok(())
            }
            fn set_mute(&self, _: AudioMuteAction) -> FlameResult<()> {
                Ok(())
            }
            fn set_default_output(&self, _: AudioDefaultOutputAction) -> FlameResult<()> {
                Ok(())
            }

            fn set_default_input(&self, _: AudioDefaultInputAction) -> FlameResult<()> {
                Ok(())
            }
        }

        let backend = CountingBackend {
            polls: RefCell::new(Vec::new()),
        };
        assert!(!wait_until_ready(&backend, Duration::from_millis(260)));
        let polls = backend.polls.borrow();
        assert!(polls.len() <= 6, "too many probes: {}", polls.len());
        let first_gap = polls[1] - polls[0];
        let last_gap = polls[polls.len() - 1] - polls[polls.len() - 2];
        assert!(
            last_gap > first_gap,
            "probe interval must grow: {first_gap:?} -> {last_gap:?}"
        );
    }

    #[test]
    fn get_before_ready_publishes_the_ready_snapshot() {
        let backend = FakeBackend::default();
        let ready = Arc::clone(&backend.ready);
        let requests = feed(&["get"]);
        let published = RefCell::new(Vec::new());
        let flip = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            ready.store(true, Ordering::SeqCst);
        });
        serve(
            &backend,
            &requests,
            &|snapshot| published.borrow_mut().push(snapshot.availability),
            Some(Duration::from_secs(1)),
            Duration::from_secs(5),
        );
        flip.join().expect("flip thread");
        assert_eq!(*published.borrow(), vec![ServiceAvailability::Available]);
    }

    #[test]
    fn idle_timeout_ends_the_loop_without_requests() {
        let backend = FakeBackend::default();
        let (_keep_open, requests) = mpsc::channel::<String>();
        let started = Instant::now();
        serve(
            &backend,
            &requests,
            &|_| {},
            Some(Duration::from_millis(50)),
            Duration::ZERO,
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn rejected_write_publishes_the_true_snapshot() {
        // Not ready and no ready wait: the write is rejected, and the helper must publish the
        // snapshot it actually holds so no key is reported as applied.
        let backend = FakeBackend::default();
        let requests = feed(&[VOLUME_LINE]);
        let published = RefCell::new(Vec::new());
        serve(
            &backend,
            &requests,
            &|snapshot| published.borrow_mut().push(snapshot.availability),
            Some(Duration::from_secs(1)),
            Duration::ZERO,
        );
        assert_eq!(backend.applied.borrow().len(), 0);
        // The failed first wait records absence; the rejected write then reconciles the true
        // snapshot. Both are Unavailable, and neither may read as an applied key.
        let published = published.borrow();
        assert_ne!(published.len(), 0);
        assert!(
            published
                .iter()
                .all(|availability| *availability == ServiceAvailability::Unavailable)
        );
    }

    #[test]
    fn absent_server_is_recorded_without_a_get_or_a_write() {
        // A malformed line cannot publish on its own, so any snapshot seen here is the explicit
        // absence record emitted when the first ready wait fails. `serve` still runs to idle.
        let backend = FakeBackend::default();
        let requests = feed(&["not-a-request"]);
        let published = RefCell::new(Vec::new());
        serve(
            &backend,
            &requests,
            &|snapshot| published.borrow_mut().push(snapshot.availability),
            Some(Duration::from_millis(20)),
            Duration::ZERO,
        );
        assert_eq!(*published.borrow(), vec![ServiceAvailability::Unavailable]);
        assert_eq!(backend.applied.borrow().len(), 0);
    }

    #[test]
    fn accepted_write_publishes_the_new_device_level_once() {
        let backend = FakeBackend::default();
        backend.ready.store(true, Ordering::SeqCst);
        backend.device_volume.set(40);
        let levels = observed_levels(&backend, &[VOLUME_LINE], READY_WAIT);
        assert_eq!(levels, vec![(ServiceAvailability::Available, 50)]);
    }

    #[test]
    fn accepted_mute_write_publishes_the_snapshot() {
        let backend = FakeBackend::default();
        backend.ready.store(true, Ordering::SeqCst);
        let levels = observed_levels(&backend, &["mute sink:1 1 1 1"], READY_WAIT);
        assert_eq!(levels, vec![(ServiceAvailability::Available, 0)]);
        assert_eq!(*backend.applied.borrow(), vec!["mute true".to_owned()]);
    }

    /// Runs `lines` through `serve`. Each published snapshot is encoded as the helper writes it and
    /// decoded as the WM reads it, so the returned levels are what the shell observes.
    fn observed_levels(
        backend: &FakeBackend,
        lines: &[&str],
        ready_wait: Duration,
    ) -> Vec<(ServiceAvailability, u8)> {
        let requests = feed(lines);
        let observed = RefCell::new(Vec::new());
        serve(
            backend,
            &requests,
            &|snapshot| {
                let mut decoder = SnapshotDecoder::default();
                let mut decoded = None;
                for line in encode_snapshot(snapshot).lines() {
                    if let Some(block) = decoder.push_line(line).expect("snapshot block decodes") {
                        decoded = Some(block);
                    }
                }
                let block = decoded.expect("snapshot block ends");
                observed
                    .borrow_mut()
                    .push((block.availability, block.volume_percent));
            },
            Some(Duration::from_secs(1)),
            ready_wait,
        );
        observed.into_inner()
    }

    #[test]
    fn accepted_key_write_then_ack_publishes_the_device_level() {
        // Key press -> helper write -> snapshot: the observed level is the device level after the
        // write, not the level the key asked for and not the level before it.
        let backend = FakeBackend::default();
        backend.ready.store(true, Ordering::SeqCst);
        backend.device_volume.set(40);
        let levels = observed_levels(&backend, &[VOLUME_LINE, "get"], READY_WAIT);
        // The write publishes once and the explicit get publishes once more; both show 50.
        assert_eq!(
            levels,
            vec![
                (ServiceAvailability::Available, 50),
                (ServiceAvailability::Available, 50),
            ]
        );
        assert_eq!(backend.device_volume.get(), 50);
    }

    #[test]
    fn rejected_write_shows_the_unchanged_device_level_not_the_requested_one() {
        let backend = FakeBackend::default();
        backend.device_volume.set(40);
        let levels = observed_levels(&backend, &[VOLUME_LINE], Duration::ZERO);
        // The failed first wait records absence, then the rejected write reconciles; every
        // snapshot shows the unchanged device level, never the requested one.
        assert_ne!(levels.len(), 0);
        assert!(
            levels
                .iter()
                .all(|level| *level == (ServiceAvailability::Unavailable, 40))
        );
        assert_eq!(backend.device_volume.get(), 40);
    }

    #[test]
    fn volume_above_the_shared_bound_is_refused_and_the_device_is_unchanged() {
        let backend = FakeBackend::default();
        backend.ready.store(true, Ordering::SeqCst);
        backend.device_volume.set(40);
        let levels = observed_levels(&backend, &["volume sink:1 151 1 1"], READY_WAIT);
        assert_eq!(levels, vec![(ServiceAvailability::Available, 40)]);
        assert_eq!(backend.applied.borrow().len(), 0);
    }

    #[test]
    fn ready_requests_after_the_first_are_applied_immediately() {
        let backend = FakeBackend::default();
        backend.ready.store(true, Ordering::SeqCst);
        let requests = feed(&[VOLUME_LINE, "mute sink:1 1 1 1"]);
        serve(
            &backend,
            &requests,
            &|_| {},
            Some(Duration::from_secs(1)),
            READY_WAIT,
        );
        assert_eq!(
            *backend.applied.borrow(),
            vec!["volume 50".to_owned(), "mute true".to_owned()]
        );
    }

    /// Request source that reports the lines behind the current one as pending, like the real queue.
    struct BurstRequests {
        lines: RefCell<std::collections::VecDeque<String>>,
    }

    impl Requests for BurstRequests {
        fn recv_timeout(&self, _: Duration) -> Result<String, RecvTimeoutError> {
            self.recv()
        }

        fn recv(&self) -> Result<String, RecvTimeoutError> {
            self.lines
                .borrow_mut()
                .pop_front()
                .ok_or(RecvTimeoutError::Disconnected)
        }

        fn has_pending(&self) -> bool {
            !self.lines.borrow().is_empty()
        }
    }

    #[test]
    fn slider_burst_publishes_once_with_the_settled_level() {
        let backend = FakeBackend::default();
        backend.ready.store(true, Ordering::SeqCst);
        let requests = BurstRequests {
            lines: RefCell::new(
                [
                    "volume sink:1 10 1 1",
                    "volume sink:1 20 1 1",
                    "volume sink:1 30 1 1",
                ]
                .map(str::to_owned)
                .into(),
            ),
        };
        let published = RefCell::new(Vec::new());
        serve(
            &backend,
            &requests,
            &|snapshot| published.borrow_mut().push(snapshot.volume_percent),
            Some(Duration::from_secs(1)),
            READY_WAIT,
        );
        // Every step is applied, but only the last one, with the settled device level, is published.
        assert_eq!(
            *backend.applied.borrow(),
            vec![
                "volume 10".to_owned(),
                "volume 20".to_owned(),
                "volume 30".to_owned()
            ]
        );
        assert_eq!(*published.borrow(), vec![30]);
    }
}
