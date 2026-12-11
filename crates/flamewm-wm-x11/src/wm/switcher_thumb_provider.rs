//! Alt+Tab thumbnail provider: never blocks the event loop.
//!
//! `request` only reads the cache and schedules a capture; it never touches X. The event loop calls
//! `CaptureBudget::begin_turn` once per turn and then `ThumbProvider::pump`, which runs at most
//! `per_turn` captures. Pure over the `ThumbSource` seam: the X11 implementation lives in
//! `switcher_thumb_x11.rs`, tests use a fake.
//!
//! Freshness: a visible window's cached thumbnail is served only when it is clean (its capture was
//! taken right after a successful `ThumbSource::arm`, and no DAMAGE event has marked it dirty since)
//! and younger than `CLEAN_TTL_MS`. A window hidden when the session began keeps its last frame.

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

/// Backstop age bound for a clean thumbnail, measured from its capture. Covers paints that raise no
/// DAMAGE event (Present or GL paths) and a DAMAGE subtract that failed on the server.
pub(crate) const CLEAN_TTL_MS: u64 = 10_000;

/// Monotonic clock (ms) shared by the provider's clock reads and the X11 source's default.
pub(crate) fn monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    u64::try_from(EPOCH.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Cached thumbnail: `(w, h, pixels)`.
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
    /// `false` keeps the stored capture non-clean (served only while hidden).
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
    /// Windows damaged since their last successful capture: never served from cache.
    dirty: HashSet<u32>,
    /// Windows whose cached thumbnail was captured right after a successful arm, with the capture
    /// time (ms). Served only while younger than `CLEAN_TTL_MS` and not dirty.
    clean: HashMap<u32, u64>,
    /// Windows hidden (minimised or on another workspace) when the current session began. They keep
    /// their last frame, as before, unless they are dirty.
    hidden: HashSet<u32>,
    lock_cached: bool,
    lock_checked_at: Option<u64>,
    was_locked: bool,
}

impl ThumbProvider {
    /// Returns the cached thumbnail for `key`, or `None` and schedules a capture. `now_ms` is the
    /// same clock that stamps captures (`ThumbSource::now_ms`). Repeated requests for one window keep
    /// a single pending entry (the newest key).
    pub(crate) fn request(&mut self, key: ThumbKey, now_ms: u64) -> Option<&Thumb> {
        // A lock observation is authoritative immediately: never serve pre-lock pixels, even
        // before the next pump gets a chance to refresh the property.
        if self.lock_cached || self.was_locked {
            // Drop stale queued captures; this key is re-queued below and the UI re-requests
            // after unlock. pump() refuses to capture while the lock is observed.
            self.drop_locked_cache();
        }
        let window = key.window;
        // A visible window is served only when clean and fresh. A hidden window keeps its last frame.
        let fresh = self
            .clean
            .get(&window)
            .is_some_and(|&at| now_ms.saturating_sub(at) < CLEAN_TTL_MS);
        let hit = !self.dirty.contains(&window)
            && (fresh || self.hidden.contains(&window))
            && self.cache.get(key).is_some();
        if hit {
            return self.cache.get(key);
        }
        self.pending.retain(|k| k.window != window);
        self.pending.push_back(key);
        None
    }

    /// Marks `window` damaged: drops its thumbnails and blocks serving them until recaptured. Safe
    /// while the switcher is closed: it never touches X, the next capture re-arms the window.
    pub(crate) fn damage(&mut self, window: u32) {
        self.cache.remove_window(window);
        self.clean.remove(&window);
        self.dirty.insert(window);
    }

    /// Starts a switcher session. Records which cached windows are `hidden` (minimised or on another
    /// workspace); they keep their last frame. Visible windows are not invalidated here: they are
    /// served only while clean and fresh (see `request`).
    pub(crate) fn begin_session(&mut self, hidden: impl Fn(u32) -> bool) {
        self.hidden = self.cache.windows().filter(|&w| hidden(w)).collect();
    }

    /// Ends a switcher session: queued captures are dropped, cached frames stay (LRU-bounded).
    pub(crate) fn end_session(&mut self) {
        self.pending.clear();
        self.hidden.clear();
    }

    /// Window closed or destroyed: drops everything kept for it.
    pub(crate) fn forget(&mut self, window: u32) {
        self.cache.remove_window(window);
        self.pending.retain(|k| k.window != window);
        self.dirty.remove(&window);
        self.clean.remove(&window);
        self.hidden.remove(&window);
    }

    /// A client window reported `src_w` x `src_h`. A cached thumbnail captured at another size is
    /// dropped with its clean mark, so a size that later reverts cannot serve it. Moves keep it.
    pub(crate) fn source_resized(&mut self, window: u32, src_w: u32, src_h: u32) {
        if self.cache.has_other_size(window, src_w, src_h) {
            self.forget(window);
        }
    }

    /// Drops every cached frame, clean mark and queued capture synchronously on a lock observation.
    fn drop_locked_cache(&mut self) {
        for window in self.cache.windows().collect::<Vec<_>>() {
            self.cache.remove_window(window);
        }
        self.clean.clear();
        self.pending.clear();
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
            return 0;
        }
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
            // Arm before read: the damage region is cleared first, so a paint that lands after this
            // point reports again and marks the window dirty. A paint before the arm is in the pixels.
            let armed = source.arm(key.window);
            let Some(cap) = source.capture(key.window) else {
                self.clean.remove(&key.window);
                continue;
            };
            if !capture_fits_key(key, cap.width, cap.height) {
                self.clean.remove(&key.window);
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
                self.dirty.remove(&key.window);
                if armed {
                    // Stored after the arm: clean until the next DAMAGE event or the TTL.
                    self.clean.insert(key.window, source.now_ms());
                } else {
                    self.clean.remove(&key.window);
                }
                stored += 1;
            } else {
                self.clean.remove(&key.window);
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
            p.request(key(1), CLEAN_TTL_MS).is_none(),
            "age equal to the TTL is not served"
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
    fn damage_invalidates_and_blocks_stale_serve_until_recaptured() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        assert!(p.request(key(1), 0).is_some());

        p.damage(1);
        assert!(
            p.request(key(1), 0).is_none(),
            "dirty window must not serve stale pixels"
        );
        turn(&mut p, &mut s, &mut b);
        assert_eq!(s.captures, vec![1, 1]);
        assert!(
            p.request(key(1), 0).is_some(),
            "clean again after recapture"
        );
    }

    #[test]
    fn dirty_while_closed_is_not_served_at_reopen() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.end_session();
        // DamageNotify while the switcher is closed: marks dirty, issues no arm.
        p.damage(1);
        p.begin_session(|_| false);
        assert!(
            p.request(key(1), 0).is_none(),
            "window repainted while closed is not served"
        );
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert_eq!(s.captures, vec![1, 1]);
        assert!(p.request(key(1), 0).is_some());
    }

    #[test]
    fn dirty_window_stays_dirty_when_capture_fails() {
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
    fn failed_arm_is_never_clean_for_a_visible_window() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        s.arm_ok = false;
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert!(
            p.request(key(1), 0).is_none(),
            "unarmed capture is not served to a visible window"
        );
        p.end_session();
        p.begin_session(|w| w == 1);
        assert!(
            p.request(key(1), 0).is_some(),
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
        s.arm_ok = false;
        p.request(key(1), 0);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        assert!(
            p.request(key(1), 0).is_none(),
            "a recapture without an arm is not clean"
        );
    }

    #[test]
    fn resize_drops_a_thumb_captured_at_the_old_size() {
        let mut p = ThumbProvider::default();
        let mut s = Fake::live(&[1]);
        p.request(key(1), 0);
        let mut b = CaptureBudget::new(1);
        turn(&mut p, &mut s, &mut b);
        p.source_resized(1, 640, 400);
        assert!(p.request(key(1), 0).is_some(), "a move keeps the thumb");
        p.source_resized(1, 1280, 800);
        assert!(
            p.request(key(1), 0).is_none(),
            "a resize drops the old-size thumb and its clean mark"
        );
        p.end_session();
        p.begin_session(|_| false);
        assert!(p.request(key(1), 0).is_none(), "no revert serve");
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
        assert!(
            p.request(resized, 0).is_none(),
            "old-size thumb must not serve"
        );
        s.sizes.insert(1, (1280, 800));
        assert_eq!(turn(&mut p, &mut s, &mut b), 1);
        let thumb = p.request(resized, 0).expect("new size cached");
        assert_eq!((thumb.width, thumb.height), (160, 100));
        assert_eq!(
            thumb.hash,
            pixel_hash(thumb.width, thumb.height, &thumb.pixels)
        );
        assert!(p.request(key(1), 0).is_none(), "old size evicted");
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
    fn forget_drops_cache_pending_dirty_clean_and_hidden() {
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
        assert_eq!(s.captures, vec![]);

        s.now_ms = LOCK_TTL_MS;
        p.request(key(1), 0);
        assert_eq!(turn(&mut p, &mut s, &mut b), 1, "unlocked after TTL");
        assert!(p.request(key(1), 0).is_some());
    }
}
