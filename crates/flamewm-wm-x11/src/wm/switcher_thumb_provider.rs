//! Alt+Tab thumbnail provider: never blocks the event loop.
//!
//! `request` only reads the cache and schedules a capture; it never touches X. The event loop calls
//! `CaptureBudget::begin_turn` once per turn and then `ThumbProvider::pump`, which runs at most
//! `per_turn` captures. Pure over the `ThumbSource` seam: the X11 implementation lives in
//! `switcher_thumb_x11.rs`, tests use a fake.
//!
//! Freshness: a cached frame is the last known image for its window and stays on screen through
//! damage and resize events. `damage` only marks the frame stale and `request` queues a replacement,
//! so the row never falls back to the app icon between captures. A clean capture (taken right after
//! a successful `ThumbSource::arm`, with no DAMAGE event since) is reused without a capture while
//! younger than `CLEAN_TTL_MS`. A window hidden when the session began keeps its last frame.
//! Cached frames are CPU pixel copies: keeping a stale one holds no X server resource, and the
//! capture path frees its pixmaps before it returns.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;
use std::time::Instant;

use super::switcher::pixel_hash;
use super::switcher_thumbs::{ThumbCache, ThumbKey, capture_to_thumb, thumb_size};

/// A capture is accepted when it is the key's source size (full-size pixels) or the key's thumbnail
/// size (the RENDER path scales on the server, see `switcher_thumb_x11.rs`). Anything else means the
/// window resized after the key was taken, so the capture is stale.
fn capture_fits_key(key: ThumbKey, width: u32, height: u32) -> bool {
    (width, height) == (key.src_w, key.src_h)
        || thumb_size(key.src_w, key.src_h) == Some((width, height))
}

/// How long a root lock-state read is trusted before it is fetched again.
pub(crate) const LOCK_TTL_MS: u64 = 200;

/// Backstop age bound for reusing a clean thumbnail without a recapture. Covers paints that raise
/// no DAMAGE event (Present or GL paths) and a DAMAGE subtract that failed on the server. Once it
/// expires the frame is still served as the last image while a refresh capture runs.
pub(crate) const CLEAN_TTL_MS: u64 = 10_000;

/// Minimum time between capture attempts once a window has been recaptured for a repaint. The
/// first damage after a clean frame is recaptured immediately, so the last paint of a burst is not
/// lost; further damage keeps the last thumbnail and recaptures at most once per this interval.
pub(crate) const RECAPTURE_MIN_MS: u64 = 200;

/// Monotonic clock (ms) shared by the provider's clock reads and the X11 source's default.
pub(crate) fn monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    u64::try_from(EPOCH.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A cached preview. `hash` is `pixel_hash` of `pixels`, computed once when the capture is stored,
/// so every switcher signal reuses it instead of rehashing the buffer.
#[derive(Debug)]
pub(crate) struct Thumb {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) hash: u64,
    pub(crate) pixels: Vec<u8>,
}

/// Window state the skip rules read. Only a mapped, viewable, non-iconic window is captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowState {
    pub(crate) mapped: bool,
    pub(crate) viewable: bool,
    pub(crate) iconic: bool,
}

impl WindowState {
    pub(crate) fn capturable(self) -> bool {
        self.mapped && self.viewable && !self.iconic
    }
}

/// Raw 32-bit pixels read from a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Capture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stride: usize,
    pub(crate) data: Vec<u8>,
}

/// Seam over the X server: window state and pixel readback.
pub(crate) trait ThumbSource {
    /// `None` when the window is gone.
    fn state(&mut self, window: u32) -> Option<WindowState>;
    /// `None` when the read fails.
    fn capture(&mut self, window: u32) -> Option<Capture>;
    /// Re-arms damage tracking for `window`: clears its damage region so the next repaint reports
    /// again. Called right before `capture`, never after. `true` only when the arm was issued; a
    /// `false` keeps the stored capture non-clean (still served as the last image while stale).
    fn arm(&mut self, _window: u32) -> bool {
        false
    }
    /// Explicit session lock; `false` when unset, missing or unreadable.
    fn session_locked(&mut self) -> bool {
        false
    }
    /// Monotonic clock (ms) bounding `session_locked` reads and stamping clean captures.
    fn now_ms(&mut self) -> u64 {
        monotonic_ms()
    }
}

/// Captures allowed per event-loop turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CaptureBudget {
    per_turn: u32,
    left: u32,
}

impl CaptureBudget {
    pub(crate) fn new(per_turn: u32) -> Self {
        Self {
            per_turn,
            left: per_turn,
        }
    }

    /// Refills the budget; call once at the start of each event-loop turn.
    pub(crate) fn begin_turn(&mut self) {
        self.left = self.per_turn;
    }

    /// Spends one capture from this turn's budget; `false` when exhausted.
    pub(crate) fn take(&mut self) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        true
    }
}

#[derive(Debug, Default)]
pub(crate) struct ThumbProvider {
    cache: ThumbCache<Thumb>,
    /// FIFO of keys waiting for a capture; at most one entry per window.
    pending: VecDeque<ThumbKey>,
    /// Windows whose cached pixels were invalidated by damage or a resize since the last capture.
    /// Their frame is still served as the last known image, so they are never removed here.
    stale: HashSet<u32>,
    /// Last capture attempt per window (ms), bounding recapture for a constantly repainting window.
    last_attempt: HashMap<u32, u64>,
    /// Windows whose most recent capture did not come from a clean, non-stale frame. Their next
    /// recapture waits for `RECAPTURE_MIN_MS`, so a repeating repaint cannot capture every turn.
    /// A clean capture clears the mark and exempts the first following damage.
    last_capture_stale: HashSet<u32>,
    /// Replacements held back by `RECAPTURE_MIN_MS`, with the key to capture and the time (ms) it
    /// becomes due. `pump` queues them when due, so the final paint of a burst is captured even when
    /// no further DAMAGE event arrives. At most one entry per window.
    deferred: HashMap<u32, (ThumbKey, u64)>,
    /// Windows whose cached thumbnail was captured right after a successful arm, with the capture
    /// time (ms). Reused without a capture only while younger than `CLEAN_TTL_MS` and not stale.
    clean: HashMap<u32, u64>,
    /// Windows hidden (minimised or on another workspace) when the current session began. They keep
    /// their last frame, even when stale.
    hidden: HashSet<u32>,
    lock_cached: bool,
    lock_checked_at: Option<u64>,
    was_locked: bool,
}

impl ThumbProvider {
    /// Returns the cached frame for `key`, or the window's last frame when the key changed or the
    /// pixels are stale, and schedules a replacement capture. `None` only when nothing was ever
    /// captured for the window. `now_ms` is the same clock that stamps captures
    /// (`ThumbSource::now_ms`). Repeated requests for one window keep a single pending entry.
    pub(crate) fn request(&mut self, key: ThumbKey, now_ms: u64) -> Option<&Thumb> {
        // A lock observation is authoritative immediately: never serve pre-lock pixels, even
        // before the next pump gets a chance to refresh the property.
        if self.lock_cached || self.was_locked {
            // Drop stale queued captures; this key is re-queued below and the UI re-requests
            // after unlock. pump() refuses to capture while the lock is observed.
            self.drop_locked_cache();
        }
        let window = key.window;
        let fresh = self
            .clean
            .get(&window)
            .is_some_and(|&at| now_ms.saturating_sub(at) < CLEAN_TTL_MS);
        let exact = self.cache.get(key).is_some();
        let hidden = self.hidden.contains(&window);
        // Anything cached for this window is the last image to keep on screen, even when the key
        // changed (a resize) or the pixels are stale: the icon must not flash while the replacement
        // capture is queued. A destroyed window has already been forgotten by `forget`.
        let cached_key = if exact {
            Some(key)
        } else {
            self.cache.last_key_for_window(window)
        };
        // A visible window is recaptured unless it is clean, fresh and at this exact size. A hidden
        // window keeps its last frame and is never captured. The throttle bounds a repainting one,
        // but the first damage after a clean capture is handled at once (see `last_capture_stale`).
        let throttled = self
            .last_attempt
            .get(&window)
            .is_some_and(|&at| now_ms.saturating_sub(at) < RECAPTURE_MIN_MS);
        let wanted = !hidden && (!fresh || !exact || self.stale.contains(&window));
        let held = throttled && self.last_capture_stale.contains(&window);
        if wanted && !held {
            self.deferred.remove(&window);
            self.pending.retain(|k| k.window != window);
            self.pending.push_back(key);
        } else if wanted {
            // Held back by the throttle: `pump` queues this key once the interval has elapsed, so
            // the loop wakes for it without another DAMAGE event.
            let due = self
                .last_attempt
                .get(&window)
                .map_or(now_ms, |&at| at.saturating_add(RECAPTURE_MIN_MS));
            self.deferred.insert(window, (key, due));
        } else {
            self.deferred.remove(&window);
        }
        let cached_key = cached_key?;
        self.cache.get(cached_key)
    }

    /// Marks `window` stale: its cached frame stays available as the last image (never removed
    /// here) and is not clean, so `request` queues a recapture. Safe while the switcher is closed:
    /// it never touches X, and the next capture re-arms the window. The cache holds CPU pixel
    /// copies, and the capture path frees its server objects before returning, so a stale frame
    /// keeps no pixmap alive.
    pub(crate) fn damage(&mut self, window: u32) {
        self.clean.remove(&window);
        self.stale.insert(window);
    }

    /// Starts a switcher session. Records which cached windows are `hidden` (minimised or on another
    /// workspace); they keep their last frame. Visible windows are not invalidated here: a stale or
    /// expired frame is still served, and `request` queues its replacement.
    pub(crate) fn begin_session(&mut self, hidden: impl Fn(u32) -> bool) {
        self.hidden = self.cache.windows().filter(|&w| hidden(w)).collect();
    }

    /// Ends a switcher session: queued captures are dropped (no capture work survives the close),
    /// cached frames stay (LRU-bounded).
    pub(crate) fn end_session(&mut self) {
        self.pending.clear();
        self.deferred.clear();
        self.hidden.clear();
    }

    /// Window closed or destroyed: drops everything kept for it.
    pub(crate) fn forget(&mut self, window: u32) {
        self.cache.remove_window(window);
        self.pending.retain(|k| k.window != window);
        self.deferred.remove(&window);
        self.stale.remove(&window);
        self.last_attempt.remove(&window);
        self.last_capture_stale.remove(&window);
        self.clean.remove(&window);
        self.hidden.remove(&window);
    }

    /// A client window reported `src_w` x `src_h`. The cached frame stays as the last image, but is
    /// marked stale so a capture at the new size replaces it. Moves keep it clean. A queued capture
    /// at the old size is dropped: `capture_fits_key` would reject it anyway.
    pub(crate) fn source_resized(&mut self, window: u32, src_w: u32, src_h: u32) {
        if self.cache.has_other_size(window, src_w, src_h) {
            self.clean.remove(&window);
            self.stale.insert(window);
            self.pending.retain(|k| k.window != window);
            // Nothing else requests a replacement while no paint arrives, so the new size is held
            // back like any other replacement and queued when its interval elapses.
            if !self.hidden.contains(&window) {
                let due = self
                    .last_attempt
                    .get(&window)
                    .map_or(0, |&at| at.saturating_add(RECAPTURE_MIN_MS));
                let key = ThumbKey {
                    window,
                    src_w,
                    src_h,
                };
                self.deferred.insert(window, (key, due));
            }
        }
    }

    /// Drops every cached frame, clean mark and queued capture synchronously on a lock observation.
    fn drop_locked_cache(&mut self) {
        for window in self.cache.windows().collect::<Vec<_>>() {
            self.cache.remove_window(window);
        }
        self.clean.clear();
        self.stale.clear();
        self.last_attempt.clear();
        self.last_capture_stale.clear();
        self.pending.clear();
        self.deferred.clear();
    }

    /// Queues the held-back replacements whose interval has elapsed. Each window has at most one.
    fn promote_due(&mut self, now_ms: u64) {
        let pending = &mut self.pending;
        self.deferred.retain(|&window, &mut (key, due)| {
            if due > now_ms {
                return true;
            }
            pending.retain(|k| k.window != window);
            pending.push_back(key);
            false
        });
    }

    /// Refreshes the root lock flag at most once per `LOCK_TTL_MS`. `force` is for the
    /// `PropertyNotify` hook and the TOCTOU recheck: both must act on a fresh observation now.
    pub(crate) fn observe_lock<S: ThumbSource>(&mut self, source: &mut S, force: bool) -> bool {
        let now = source.now_ms();
        if force
            || self
                .lock_checked_at
                .is_none_or(|at| now.saturating_sub(at) >= LOCK_TTL_MS)
        {
            self.lock_cached = source.session_locked();
            self.lock_checked_at = Some(now);
            if self.lock_cached {
                self.drop_locked_cache();
            }
        }
        self.was_locked = self.lock_cached;
        self.lock_cached
    }

    /// Runs up to the budget's remaining captures in FIFO order. Windows that are not capturable
    /// are dropped from the queue without spending budget. A capture whose size differs from its
    /// key is discarded (the window resized; the newer key is requested again by the UI). Returns
    /// the number of thumbnails stored.
    pub(crate) fn pump<S: ThumbSource>(
        &mut self,
        source: &mut S,
        budget: &mut CaptureBudget,
    ) -> usize {
        let mut stored = 0;
        if self.observe_lock(source, false) {
            // Queued captures wait for the unlock; the UI requests them again afterwards. Clearing
            // `deferred` too keeps the loop from waking on a due time nothing will ever promote.
            self.pending.clear();
            self.deferred.clear();
            return 0;
        }
        self.promote_due(source.now_ms());
        while let Some(&key) = self.pending.front() {
            if !source
                .state(key.window)
                .is_some_and(WindowState::capturable)
            {
                self.pending.pop_front();
                continue;
            }
            if !budget.take() {
                break;
            }
            self.pending.pop_front();
            // Stamp the attempt before the X round trips, so the throttle bounds even a capture
            // that fails: a repainting window is retried at most once per `RECAPTURE_MIN_MS`.
            let attempted_at = source.now_ms();
            self.last_attempt.insert(key.window, attempted_at);
            let was_stale = self.stale.contains(&key.window);
            // Arm before read: the damage region is cleared first, so a paint that lands after this
            // point reports again and marks the window stale. A paint before the arm is in the pixels.
            let armed = source.arm(key.window);
            let Some(cap) = source.capture(key.window) else {
                self.clean.remove(&key.window);
                self.last_capture_stale.insert(key.window);
                continue;
            };
            if !capture_fits_key(key, cap.width, cap.height) {
                self.clean.remove(&key.window);
                self.last_capture_stale.insert(key.window);
                continue;
            }
            // TOCTOU: the lock may have been set while `capture` read the pixels.
            if self.observe_lock(source, true) {
                break;
            }
            if let Some((width, height, pixels)) =
                capture_to_thumb(&cap.data, cap.width, cap.height, cap.stride)
            {
                let hash = pixel_hash(width, height, &pixels);
                let thumb = Thumb {
                    width,
                    height,
                    hash,
                    pixels,
                };
                // One size per window: a resize replaces the old thumbnail instead of adding one.
                self.cache.remove_window(key.window);
                self.cache.insert(key, thumb);
                self.stale.remove(&key.window);
                if armed {
                    // Stored after the arm: clean until the next DAMAGE event or the TTL.
                    self.clean.insert(key.window, source.now_ms());
                } else {
                    self.clean.remove(&key.window);
                }
                if armed && !was_stale {
                    // A clean capture exempts the first damage that follows it.
                    self.last_capture_stale.remove(&key.window);
                } else {
                    self.last_capture_stale.insert(key.window);
                }
                stored += 1;
            } else {
                self.clean.remove(&key.window);
                self.last_capture_stale.insert(key.window);
            }
        }
        stored
    }

    /// Root `PropertyNotify` hook: event-driven invalidation of the lock cache, with no TTL
    /// delay. The event loop supplies a fresh read over its own X connection and root atom.
    /// Returns the resulting lock state; unrelated properties are ignored.
    pub(crate) fn on_root_lock_property(
        &mut self,
        window: u32,
        atom: u32,
        root: u32,
        lock_atom: u32,
        read_locked: impl FnOnce() -> bool,
    ) -> bool {
        if lock_atom == 0 || window != root || atom != lock_atom {
            return false;
        }
        self.lock_cached = read_locked();
        self.lock_checked_at = None;
        self.was_locked = self.lock_cached;
        if self.lock_cached {
            self.drop_locked_cache();
        }
        self.lock_cached
    }

    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Milliseconds until the earliest held-back replacement is due; `None` when none is held.
    pub(crate) fn next_due_in(&self, now_ms: u64) -> Option<u64> {
        self.deferred
            .values()
            .map(|&(_, due)| due.saturating_sub(now_ms))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const LIVE: WindowState = WindowState {
        mapped: true,
        viewable: true,
        iconic: false,
    };

    fn key(window: u32) -> ThumbKey {
        ThumbKey {
            window,
            src_w: 640,
            src_h: 400,
        }
    }

    #[derive(Default)]
    struct Fake {
        states: HashMap<u32, WindowState>,
        sizes: HashMap<u32, (u32, u32)>,
        captures: Vec<u32>,
        locked: bool,
        now_ms: u64,
        lock_on_capture: Option<u32>,
        /// Whether `arm` succeeds. `live` sets it; `default` leaves it false (never clean).
        arm_ok: bool,
        /// Ordered `(event, window)` log of `arm` and `capture` calls.
        trace: Vec<(&'static str, u32)>,
    }

    impl Fake {
        fn live(windows: &[u32]) -> Self {
            let mut fake = Self {
                arm_ok: true,
                ..Self::default()
            };
            for &w in windows {
                fake.states.insert(w, LIVE);
                fake.sizes.insert(w, (640, 400));
            }
            fake
        }
    }

    impl ThumbSource for Fake {
        fn state(&mut self, window: u32) -> Option<WindowState> {
            self.states.get(&window).copied()
        }

        fn session_locked(&mut self) -> bool {
            self.locked
        }

        fn now_ms(&mut self) -> u64 {
            self.now_ms
        }

        fn arm(&mut self, window: u32) -> bool {
            self.trace.push(("arm", window));
            self.arm_ok
        }

        fn capture(&mut self, window: u32) -> Option<Capture> {
            self.captures.push(window);
            self.trace.push(("capture", window));
            if self.lock_on_capture == Some(window) {
                self.locked = true;
            }
            let (w, h) = *self.sizes.get(&window)?;
            Some(Capture {
                width: w,
                height: h,
                stride: w as usize * 4,
                data: vec![0x40; w as usize * h as usize * 4],
            })
        }
    }

    fn turn(provider: &mut ThumbProvider, source: &mut Fake, budget: &mut CaptureBudget) -> usize {
        budget.begin_turn();
        provider.pump(source, budget)
    }

    #[test]
    fn request_never_captures_and_schedules_once() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        assert!(p.request(key(1), 0).is_none());
        assert!(p.request(key(1), 0).is_none());
        assert!(p.request(key(1), 0).is_none());
        assert!(s.captures.is_empty(), "request must not touch the source");
        assert_eq!(p.pending_len(), 1, "no double scheduling");
        let mut b = CaptureBudget::new(4);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1], "one capture for three requests");
        assert!(p.request(key(1), 0).is_some());
    }

    #[test]
    fn arm_precedes_capture() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.trace, vec![("arm", 1), ("capture", 1)]);
    }

    #[test]
    fn budget_caps_captures_per_turn() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1, 2, 3]);
        for w in 1..=3 {
            p.request(key(w), 0);
        }
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert_eq!(s.captures, vec![1, 2, 3]);
    }

    #[test]
    fn budget_without_begin_turn_stays_spent() {
        let mut b = CaptureBudget::new(2);
        assert!(b.take() && b.take());
        assert!(!b.take());
        b.begin_turn();
        assert!(b.take());
    }

    #[test]
    fn skips_unmapped_unviewable_and_iconic_without_spending_budget() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1, 2, 3, 4]);
        s.states.insert(
            1,
            WindowState {
                mapped: false,
                ..LIVE
            },
        );
        s.states.insert(
            2,
            WindowState {
                viewable: false,
                ..LIVE
            },
        );
        s.states.insert(
            3,
            WindowState {
                iconic: true,
                ..LIVE
            },
        );
        for w in 1..=4 {
            p.request(key(w), 0);
        }
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![4], "skipped windows never reach capture");
        assert_eq!(p.pending_len(), 0);
    }

    #[test]
    fn vanished_window_is_skipped() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::default();
        p.request(key(9), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert_eq!(s.captures.len(), 0);
        assert_eq!(p.pending_len(), 0);
    }

    #[test]
    fn minimised_window_serves_its_last_frame_across_sessions() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        p.end_session();
        s.states.insert(
            1,
            WindowState {
                iconic: true,
                ..LIVE
            },
        );
        p.begin_session(|w| w == 1);
        assert!(
            p.request(key(1), 0).is_some(),
            "hidden window keeps its last frame"
        );
        assert_eq!(p.pending_len(), 0, "hidden window is not scheduled");
    }

    #[test]
    fn hidden_window_keeps_last_frame_even_past_the_ttl() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        p.end_session();
        p.begin_session(|w| w == 1);
        assert!(p.request(key(1), CLEAN_TTL_MS * 10).is_some());
        assert_eq!(p.pending_len(), 0);
    }

    #[test]
    fn visible_clean_window_is_served_across_sessions_within_ttl() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.end_session();
        p.begin_session(|_| false);
        assert!(
            p.request(key(1), CLEAN_TTL_MS - 1).is_some(),
            "clean, fresh window is served without a new capture"
        );
        assert_eq!(p.pending_len(), 0);
        assert_eq!(s.captures, vec![1], "no recapture at reopen");
    }

    #[test]
    fn clean_window_expires_at_the_ttl() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.end_session();
        p.begin_session(|_| false);
        assert!(
            p.request(key(1), CLEAN_TTL_MS).is_some(),
            "an expired frame stays on screen while it is recaptured"
        );
        assert_eq!(p.pending_len(), 1);
        s.now_ms = CLEAN_TTL_MS;
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1, 1]);
        assert!(
            p.request(key(1), CLEAN_TTL_MS).is_some(),
            "fresh again after the recapture"
        );
    }

    #[test]
    fn damage_keeps_the_last_frame_until_the_recapture_lands() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        assert!(p.request(key(1), 0).is_some());

        p.damage(1);
        s.now_ms = RECAPTURE_MIN_MS;
        assert!(
            p.request(key(1), s.now_ms).is_some(),
            "a damaged window keeps showing its last frame"
        );
        assert_eq!(p.pending_len(), 1, "the replacement capture is queued");
        turn(&mut p, &mut s, &mut b);
        assert_eq!(s.captures, vec![1, 1]);
        assert!(
            p.request(key(1), s.now_ms).is_some(),
            "clean again after recapture"
        );
    }

    #[test]
    fn stale_window_serves_its_last_frame_while_the_switcher_is_closed() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.end_session();
        // DamageNotify while the switcher is closed: marks stale, issues no arm.
        p.damage(1);
        s.now_ms = RECAPTURE_MIN_MS;
        p.begin_session(|_| false);
        assert!(
            p.request(key(1), s.now_ms).is_some(),
            "a window repainted while closed keeps its last frame at reopen"
        );
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1, 1]);
        assert!(p.request(key(1), s.now_ms).is_some());
    }

    #[test]
    fn stale_window_without_a_frame_is_not_served() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.sizes.remove(&1); // capture returns None
        p.damage(1);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert!(p.request(key(1), 0).is_none());
    }

    #[test]
    fn failed_arm_keeps_the_last_frame_but_is_never_clean() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.arm_ok = false;
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert!(
            p.request(key(1), 0).is_some(),
            "an unarmed capture is still the last image"
        );
        assert_eq!(
            p.pending_len(),
            0,
            "recapture is throttled right after the attempt"
        );
        s.now_ms = RECAPTURE_MIN_MS;
        p.request(key(1), s.now_ms);
        assert_eq!(p.pending_len(), 1, "an unarmed frame is recaptured again");
        p.end_session();
        p.begin_session(|w| w == 1);
        assert!(
            p.request(key(1), s.now_ms).is_some(),
            "a hidden window still keeps its last frame"
        );
    }

    #[test]
    fn unarmed_recapture_clears_the_clean_mark() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.damage(1);
        s.now_ms = RECAPTURE_MIN_MS;
        s.arm_ok = false;
        p.request(key(1), s.now_ms);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert!(
            p.request(key(1), s.now_ms).is_some(),
            "a recapture without an arm still shows as the last image"
        );
    }

    #[test]
    fn resize_keeps_the_old_frame_until_the_new_capture_lands() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.source_resized(1, 640, 400);
        assert!(p.request(key(1), 0).is_some(), "a move keeps the thumb");
        p.source_resized(1, 1280, 800);
        s.now_ms = RECAPTURE_MIN_MS;
        let resized = ThumbKey {
            src_w: 1280,
            src_h: 800,
            ..key(1)
        };
        let old = p
            .request(resized, s.now_ms)
            .expect("the old frame stays on screen during the resize");
        assert_eq!((old.width, old.height), (160, 100));
        assert_eq!(p.pending_len(), 1, "the new size is queued");
        s.sizes.insert(1, (1280, 800));
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        let thumb = p.request(resized, s.now_ms).expect("new size cached");
        assert_eq!((thumb.width, thumb.height), (160, 100));
    }

    #[test]
    fn size_change_is_a_new_key_and_replaces_the_old_thumb() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        let resized = ThumbKey {
            src_w: 1280,
            src_h: 800,
            ..key(1)
        };
        s.now_ms = RECAPTURE_MIN_MS;
        let old = p
            .request(resized, s.now_ms)
            .expect("the old frame stays on screen until the new-size capture lands");
        assert_eq!((old.width, old.height), (160, 100));
        s.sizes.insert(1, (1280, 800));
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        let thumb = p.request(resized, s.now_ms).expect("new size cached");
        assert_eq!((thumb.width, thumb.height), (160, 100));
        assert_eq!(
            thumb.hash,
            pixel_hash(thumb.width, thumb.height, &thumb.pixels)
        );
        assert!(
            p.request(key(1), s.now_ms).is_some(),
            "the newest frame is the last image even for a stale key"
        );
    }

    #[test]
    fn render_scaled_thumb_size_capture_is_stored() {
        let big = ThumbKey {
            window: 1,
            src_w: 1280,
            src_h: 800,
        };
        assert!(capture_fits_key(big, 1280, 800));
        assert!(capture_fits_key(big, 160, 100));
        assert!(!capture_fits_key(big, 640, 400));
        assert!(!capture_fits_key(big, 161, 100));

        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.sizes.insert(1, (160, 100)); // RENDER path: server already scaled to the thumb box
        p.request(big, 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
    }

    #[test]
    fn stale_key_capture_is_discarded() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.sizes.insert(1, (1280, 800));
        p.request(key(1), 0); // key says 640x400, window is 1280x800 now
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert!(p.request(key(1), 0).is_none());
    }

    #[test]
    fn forget_drops_cache_pending_stale_clean_and_hidden() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1, 2]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.request(key(2), 0);
        p.damage(1);
        p.forget(1);
        p.forget(2);
        assert_eq!(p.pending_len(), 0);
        assert!(p.request(key(1), 0).is_none());
        assert_eq!(
            p.pending_len(),
            1,
            "forget also clears the throttle state for the window"
        );
    }

    #[test]
    fn request_for_new_key_replaces_pending_entry_for_window() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        p.request(
            ThumbKey {
                src_w: 1280,
                src_h: 800,
                ..key(1)
            },
            0,
        );
        assert_eq!(p.pending_len(), 1);
        s.sizes.insert(1, (1280, 800));
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
    }

    #[test]
    fn lock_blocks_capture_and_clears_pre_lock_cache() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(4);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert!(p.request(key(1), 0).is_some());

        s.locked = true;
        assert!(p.on_root_lock_property(42, 7, 42, 7, || s.locked));
        assert!(
            p.request(key(1), 0).is_none(),
            "pre-lock pixels are not served before the next pump"
        );
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert_eq!(s.captures, vec![1], "no capture while locked");
        assert!(
            p.request(key(1), 0).is_none(),
            "pre-lock pixels are not served"
        );
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert_eq!(s.captures, vec![1], "queued captures stay dropped");
    }

    #[test]
    fn unrelated_root_property_notify_does_not_touch_lock() {
        let mut p = ThumbProvider::default();
        assert!(!p.on_root_lock_property(42, 8, 42, 7, || true));
        assert!(!p.on_root_lock_property(9, 7, 42, 7, || true));
        assert!(!p.on_root_lock_property(42, 7, 42, 0, || true));
    }

    #[test]
    fn property_notify_unlock_restores_captures_without_ttl() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.locked = true;
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);

        s.locked = false;
        assert!(!p.on_root_lock_property(42, 7, 42, 7, || s.locked));
        p.request(key(1), 0);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert!(p.request(key(1), 0).is_some());
    }

    #[test]
    fn lock_during_capture_is_not_cached() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.lock_on_capture = Some(1);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert_eq!(s.captures, vec![1]);
        assert!(
            p.request(key(1), 0).is_none(),
            "TOCTOU pixels are discarded"
        );
    }

    #[test]
    fn lock_read_is_bounded_by_ttl() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.locked = true;
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);

        s.locked = false;
        s.now_ms = LOCK_TTL_MS - 1;
        p.request(key(1), 0);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0, "cached lock within TTL");
        assert_eq!(s.captures, Vec::<u32>::new());

        s.now_ms = LOCK_TTL_MS;
        p.request(key(1), 0);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1, "unlocked after TTL");
        assert!(p.request(key(1), 0).is_some());
    }

    #[test]
    fn repainting_window_recaptures_at_most_once_per_interval() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b); // clean capture at t=0

        // The first damage after a clean capture is captured at once: the last paint of a burst is
        // not lost.
        p.damage(1);
        assert!(p.request(key(1), 1).is_some());
        assert_eq!(p.pending_len(), 1, "first repaint after a clean capture");
        s.now_ms = 1;
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1, 1]);

        // Further repaints keep the last frame and wait for the interval.
        s.now_ms = 2;
        p.damage(1);
        assert!(p.request(key(1), s.now_ms).is_some());
        assert_eq!(p.pending_len(), 0, "later repaints are throttled");
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert_eq!(s.captures, vec![1, 1]);

        s.now_ms = 1 + RECAPTURE_MIN_MS - 1;
        p.damage(1);
        assert!(p.request(key(1), s.now_ms).is_some());
        assert_eq!(p.pending_len(), 0, "still inside the interval");

        s.now_ms = 1 + RECAPTURE_MIN_MS;
        p.damage(1);
        assert!(p.request(key(1), s.now_ms).is_some());
        assert_eq!(p.pending_len(), 1, "the interval elapsed");
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1, 1, 1]);
    }

    #[test]
    fn end_session_stops_capture_work() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        assert_eq!(p.pending_len(), 1);
        p.end_session();
        assert_eq!(p.pending_len(), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 0);
        assert!(
            s.captures.is_empty(),
            "no capture runs after the switcher closes"
        );
    }

    #[test]
    fn lock_drops_a_stale_frame() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.damage(1);
        s.now_ms = RECAPTURE_MIN_MS;
        assert!(p.request(key(1), s.now_ms).is_some());
        s.locked = true;
        assert!(p.on_root_lock_property(42, 7, 42, 7, || s.locked));
        assert!(
            p.request(key(1), s.now_ms).is_none(),
            "pre-lock pixels are never served, stale or not"
        );
    }

    #[test]
    fn throttled_final_paint_is_captured_without_another_damage() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b); // clean capture at t=0

        // The first repaint is captured at once; that capture is not clean.
        p.damage(1);
        s.now_ms = 1;
        assert!(p.request(key(1), 1).is_some());
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);

        // A second repaint inside the interval keeps the last frame and is held back, not dropped.
        s.now_ms = 2;
        p.damage(1);
        assert!(p.request(key(1), 2).is_some());
        assert_eq!(p.pending_len(), 0, "held back by the throttle");
        assert_eq!(p.next_due_in(2), Some(RECAPTURE_MIN_MS - 1));

        // No further DAMAGE arrives. The loop wakes when due and captures the final paint.
        s.now_ms = 1 + RECAPTURE_MIN_MS;
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1, 1, 1]);
        assert_eq!(p.next_due_in(s.now_ms), None);
    }
}
