//! `hotCorner.*` dispatch. Pointer position feeds the pure dwell state from `flamewm-shell-core`.
//! The pointer is sampled on `XInput2` raw motion selected on the root, because core pointer motion
//! is not delivered to the root while a client window covers the corner. The timers are the pending
//! dwell deadline and a trailing sample that rate-limits `QueryPointer` to one per 20 ms; the
//! event loop folds the earlier of the two into its wait. Raw motion is selected only
//! while a corner has an action, and no polling runs while idle.

use std::time::{Duration, Instant};

use flamewm_platform::settings::HotCornerAction;
use flamewm_shell_core::hot_corner::{Corner, CornerDwell, Dwell};
use x11rb::protocol::xproto::EventMask;

use super::*;
use crate::live_settings;

/// A pointer within this many pixels of an output corner counts as being in that corner.
const CORNER_PX: i32 = 2;

/// Minimum spacing between two raw-motion `QueryPointer` round trips, in milliseconds.
const SAMPLE_GAP_MS: u64 = 20;

pub(super) struct HotCornerState {
    dwell: CornerDwell,
    /// Origin of the dwell clock; `CornerDwell` takes milliseconds since this instant.
    epoch: Instant,
    /// Wake-up for a pending dwell. `None` while no dwell is pending.
    dwell_deadline: Option<Instant>,
    /// Wake-up for a gated trailing sample (`last_sample + SAMPLE_GAP_MS`). `None` unless gated.
    sample_wake: Option<Instant>,
    /// Earliest of `dwell_deadline` and `sample_wake`: the wake-up the event loop folds into its
    /// wait.
    pub(super) deadline: Option<Instant>,
    /// Whether the root currently selects `XI_RawMotion` (hot corners or shake-to-locate).
    pub(super) root_motion: bool,
    /// Whether hot corners are configured, so raw motion samples the pointer for dwell.
    pub(super) corners: bool,
    /// A raw motion record arrived since the last sample. Samples are taken once per loop turn, not
    /// per record: each sample is a blocking `QueryPointer` round trip to the X server.
    pub(super) sample_pending: bool,
    /// When the last `QueryPointer` sample was taken. `None` before the first sample.
    last_sample: Option<Instant>,
}

impl HotCornerState {
    pub(super) fn new() -> Self {
        Self {
            dwell: CornerDwell::default(),
            epoch: Instant::now(),
            dwell_deadline: None,
            sample_wake: None,
            deadline: None,
            root_motion: false,
            corners: false,
            sample_pending: false,
            last_sample: None,
        }
    }

    /// Recomputes the folded wake-up from the dwell and trailing-sample deadlines.
    fn refresh_deadline(&mut self) {
        self.deadline = match (self.dwell_deadline, self.sample_wake) {
            (Some(dwell), Some(sample)) => Some(dwell.min(sample)),
            (one, None) | (None, one) => one,
        };
    }
}

/// Whether this loop turn takes a pointer sample. A due dwell always samples, so dwell timing is
/// never gated. A raw motion record samples only once `since_ms` reaches `gap_ms` after the last
/// sample; a gated record stays pending for a trailing sample. Many records in one turn share one
/// round trip.
pub(super) fn sample_due(pending: bool, due: bool, since_ms: u64, gap_ms: u64) -> bool {
    due || (pending && since_ms >= gap_ms)
}

/// Milliseconds from `earlier` to `now`, saturating; used for the sample rate limit.
fn millis_since(earlier: Instant, now: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(earlier).as_millis()).unwrap_or(u64::MAX)
}

/// Corner containing the point, if it is within `CORNER_PX` of two edges of `output`.
fn corner_at(x: i32, y: i32, output: Rect) -> Option<Corner> {
    let right = output.x + i32::try_from(output.width).unwrap_or(i32::MAX);
    let bottom = output.y + i32::try_from(output.height).unwrap_or(i32::MAX);
    if x < output.x || x >= right || y < output.y || y >= bottom {
        return None;
    }
    let left = x < output.x + CORNER_PX;
    let right_edge = x >= right - CORNER_PX;
    let top = y < output.y + CORNER_PX;
    let bottom_edge = y >= bottom - CORNER_PX;
    match (left, right_edge, top, bottom_edge) {
        (true, _, true, _) => Some(Corner::TopLeft),
        (_, true, true, _) => Some(Corner::TopRight),
        (true, _, _, true) => Some(Corner::BottomLeft),
        (_, true, _, true) => Some(Corner::BottomRight),
        _ => None,
    }
}

/// Event-loop wait capped at the pending dwell deadline. `None` waits for an event.
pub(super) fn hot_corner_wait(
    deadline: Option<Instant>,
    now: Instant,
    wait: Option<Duration>,
) -> Option<Duration> {
    let Some(deadline) = deadline else {
        return wait;
    };
    let remaining = deadline.saturating_duration_since(now);
    Some(wait.map_or(remaining, |other| other.min(remaining)))
}

/// Raw motion is selected while either feature needs it, and dropped when neither does.
pub(super) fn raw_motion_selected(corners: bool, shake: bool) -> bool {
    corners || shake
}

/// Corners fire only while no fullscreen client is active: a game (or video) that owns the screen
/// must not have its edge pixels or a dwell turned into a shell action. Panels and docks are
/// covered by a fullscreen window, so their corner would also be unreachable.
pub(super) fn corner_sampling_allowed(fullscreen_active: bool) -> bool {
    !fullscreen_active
}

/// Root event mask. Pointer motion is not in it: hot corners read raw motion instead.
pub(super) fn root_event_mask() -> EventMask {
    EventMask::SUBSTRUCTURE_REDIRECT
        | EventMask::SUBSTRUCTURE_NOTIFY
        // The root's own ConfigureNotify lands here after a RandR screen-size change; the WM
        // handler publishes the new `_NET_DESKTOP_GEOMETRY`/`_NET_WORKAREA` from it.
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::PROPERTY_CHANGE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
}

impl<C: Connection> Wm<'_, C> {
    /// Whether the active client is fullscreen. A map lookup only: no X request, no allocation.
    fn fullscreen_active(&self) -> bool {
        self.active
            .and_then(|client| self.clients.get(&client))
            .is_some_and(|state| {
                state.placement.mode == crate::frame::model::PlacementMode::Fullscreen
            })
    }

    /// Samples the pointer and updates the dwell for the corner under it. Runs on every raw
    /// motion record and on a due dwell, since a resting pointer sends no motion.
    pub(super) fn hot_corner_sample(&mut self) -> Result<(), ReplyError> {
        if !self.hot_corner.corners {
            return Ok(());
        }
        // A move or resize in progress owns the pointer: a corner action mid-drag would hide or
        // lock under it and leave the frame half placed. Raw selection stays unchanged (no XI call).
        let dragging = self.sessions.values().any(|state| !state.session.is_idle());
        if dragging || !corner_sampling_allowed(self.fullscreen_active()) {
            return self.hot_corner_update(None);
        }
        let reply = self.conn.query_pointer(self.screen().root)?.reply()?;
        let corner = if reply.same_screen {
            let fallback = self.work_area();
            let (output, _) = self.snap_zones_at(reply.root_x, reply.root_y, fallback);
            corner_at(i32::from(reply.root_x), i32::from(reply.root_y), output)
        } else {
            None
        };
        self.hot_corner_update(corner)
    }

    /// Per-turn upkeep: follow `hotCorner.*` changes and collect a due dwell.
    pub(super) fn tick_hot_corner(&mut self) -> Result<(), ReplyError> {
        let corners = live_settings::hot_corners_enabled();
        let shake = live_settings::shake_to_locate_enabled();
        if !corners && self.hot_corner.corners {
            // Turning corners off drops any pending dwell and the selected corner, but the root
            // selection is server state: keep `root_motion` so the deselect below is still sent
            // when neither hot corners nor shake-to-locate needs raw motion.
            let root_motion = self.hot_corner.root_motion;
            self.hot_corner = HotCornerState::new();
            self.hot_corner.root_motion = root_motion;
        }
        self.hot_corner.corners = corners;
        // Corners that cannot fire (fullscreen client, see `corner_sampling_allowed`) do not need
        // raw motion, so a corners-only fullscreen session stops waking the loop per mouse sample.
        let corners_live = corners && corner_sampling_allowed(self.fullscreen_active());
        if corners && !corners_live && self.hot_corner.dwell_deadline.is_some() {
            // Entering fullscreen cancels a pending dwell. Raw samples used to do this on the next
            // motion; with the selection dropped, do it here so a dwell cannot outlive the gate.
            self.hot_corner_update(None)?;
        }
        let motion = raw_motion_selected(corners_live, shake);
        if motion != self.hot_corner.root_motion {
            self.hot_corner.root_motion = motion;
            // Without XInput there is no raw feed, and hot corners stay inert.
            if let Some(opcode) = self.raw_keys.as_ref().map(|raw| raw.opcode) {
                self.send_root_xi_select(opcode, motion)?;
            }
        }
        // Nothing can sample and no dwell or trailing sample is owed: skip the clock read
        // and the sampler bookkeeping on every idle turn.
        if !corners_live
            && self.hot_corner.dwell_deadline.is_none()
            && !self.hot_corner.sample_pending
        {
            return Ok(());
        }
        let now = Instant::now();
        let due = self
            .hot_corner
            .dwell_deadline
            .is_some_and(|deadline| now >= deadline);
        let pending = std::mem::take(&mut self.hot_corner.sample_pending);
        let since_ms = self
            .hot_corner
            .last_sample
            .map_or(u64::MAX, |last| millis_since(last, now));
        if sample_due(pending, due, since_ms, SAMPLE_GAP_MS) {
            self.hot_corner.last_sample = Some(now);
            self.hot_corner.sample_wake = None;
            self.hot_corner.refresh_deadline();
            self.hot_corner_sample()?;
        } else if let (true, Some(last)) = (pending, self.hot_corner.last_sample) {
            // Gated: keep the sample owed and wake when the gap ends, so the loop neither drops
            // the record nor spins on it.
            self.hot_corner.sample_pending = true;
            self.hot_corner.sample_wake = Some(last + Duration::from_millis(SAMPLE_GAP_MS));
            self.hot_corner.refresh_deadline();
        }
        Ok(())
    }

    fn hot_corner_update(&mut self, corner: Option<Corner>) -> Result<(), ReplyError> {
        let now_ms = u64::try_from(self.hot_corner.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        let fired = match self.hot_corner.dwell.update(corner, now_ms) {
            Dwell::Idle => {
                self.hot_corner.dwell_deadline = None;
                None
            }
            Dwell::Pending { deadline_ms, .. } => {
                self.hot_corner.dwell_deadline =
                    Some(self.hot_corner.epoch + Duration::from_millis(deadline_ms));
                None
            }
            Dwell::Fire(corner) => {
                self.hot_corner.dwell_deadline = None;
                Some(corner)
            }
        };
        self.hot_corner.refresh_deadline();
        if let Some(corner) = fired {
            self.run_hot_corner(corner)?;
        }
        Ok(())
    }

    fn run_hot_corner(&mut self, corner: Corner) -> Result<(), ReplyError> {
        match live_settings::hot_corner_action(corner) {
            // Overview has no X11 backend yet; the setting is accepted and ignored.
            HotCornerAction::None | HotCornerAction::Overview => {}
            HotCornerAction::ShowDesktop => self.toggle_show_desktop()?,
            HotCornerAction::Lock => {
                if let Err(error) = flamewm_x11_desktop::start_lock_screen() {
                    eprintln!("flamewm: hot corner lock failed: {error:?}");
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output() -> Rect {
        Rect::new(0, 0, 1000, 800)
    }

    #[test]
    fn corner_zones_are_the_outer_pixels_of_each_corner() {
        assert_eq!(corner_at(0, 0, output()), Some(Corner::TopLeft));
        assert_eq!(corner_at(999, 0, output()), Some(Corner::TopRight));
        assert_eq!(corner_at(0, 799, output()), Some(Corner::BottomLeft));
        assert_eq!(corner_at(999, 799, output()), Some(Corner::BottomRight));
        assert_eq!(
            corner_at(CORNER_PX - 1, CORNER_PX - 1, output()),
            Some(Corner::TopLeft)
        );
        assert_eq!(corner_at(CORNER_PX, 0, output()), None);
        assert_eq!(corner_at(500, 0, output()), None);
        assert_eq!(corner_at(0, 400, output()), None);
    }

    #[test]
    fn points_outside_the_output_are_not_corners() {
        assert_eq!(corner_at(-1, 0, output()), None);
        assert_eq!(corner_at(1000, 0, output()), None);
        assert_eq!(corner_at(0, 800, output()), None);
    }

    #[test]
    fn wait_is_capped_by_a_pending_dwell_and_untouched_when_idle() {
        let now = Instant::now();
        let ten = Duration::from_millis(10);
        let hundred = Duration::from_millis(100);
        assert_eq!(hot_corner_wait(None, now, Some(hundred)), Some(hundred));
        assert_eq!(hot_corner_wait(None, now, None), None);
        assert_eq!(
            hot_corner_wait(Some(now + hundred), now, None),
            Some(hundred)
        );
        assert_eq!(
            hot_corner_wait(Some(now + hundred), now, Some(ten)),
            Some(ten)
        );
        assert_eq!(
            hot_corner_wait(Some(now + ten), now, Some(hundred)),
            Some(ten)
        );
    }

    #[test]
    fn a_turn_with_many_raw_records_owes_one_sample() {
        // 1000 raw motion records in one turn set the flag; the turn's upkeep takes it once.
        let mut pending = false;
        let mut samples = 0u32;
        for _ in 0..1000 {
            pending = true;
        }
        let taken = std::mem::take(&mut pending);
        if sample_due(taken, false, u64::MAX, SAMPLE_GAP_MS) {
            samples += 1;
        }
        assert_eq!(samples, 1, "one QueryPointer per turn, not per record");
        assert!(!pending, "the flag is consumed by the turn");
        assert!(
            !sample_due(false, false, u64::MAX, SAMPLE_GAP_MS),
            "no record and no dwell: no round trip"
        );
        assert!(
            sample_due(false, true, 0, SAMPLE_GAP_MS),
            "a due dwell still samples"
        );
    }

    #[test]
    fn sample_due_table() {
        // (pending, due, since_ms, gap_ms, expected)
        let rows: [(bool, bool, u64, u64, bool); 10] = [
            (false, false, u64::MAX, 20, false),
            (false, false, 0, 20, false),
            (true, false, u64::MAX, 20, true),
            (true, false, 0, 20, false),
            (true, false, 19, 20, false),
            (true, false, 20, 20, true),
            (true, false, 250, 20, true),
            (false, true, 0, 20, true),
            (false, true, 0, 0, true),
            (true, true, 0, 20, true),
        ];
        for (pending, due, since_ms, gap_ms, expected) in rows {
            assert_eq!(
                sample_due(pending, due, since_ms, gap_ms),
                expected,
                "pending={pending} due={due} since_ms={since_ms} gap_ms={gap_ms}"
            );
        }
    }

    #[test]
    fn folded_deadline_is_the_earlier_of_dwell_and_trailing_sample() {
        let now = Instant::now();
        let at = |ms: u64| Some(now + Duration::from_millis(ms));
        let mut state = HotCornerState::new();
        state.dwell_deadline = at(300);
        state.sample_wake = at(10);
        state.refresh_deadline();
        assert_eq!(state.deadline, at(10));
        state.sample_wake = None;
        state.refresh_deadline();
        assert_eq!(state.deadline, at(300));
        state.dwell_deadline = None;
        state.refresh_deadline();
        assert_eq!(state.deadline, None);
    }

    #[test]
    fn raw_motion_is_selected_while_either_feature_needs_it() {
        assert!(raw_motion_selected(true, false), "hot corners alone");
        assert!(raw_motion_selected(false, true), "shake alone");
        assert!(raw_motion_selected(true, true), "both");
        assert!(!raw_motion_selected(false, false), "neither: deselected");
    }

    #[test]
    fn fullscreen_drops_raw_motion_for_corners_but_keeps_shake() {
        // Mirrors `tick_hot_corner`: corners count only while sampling is allowed.
        let selected = |corners: bool, fullscreen: bool, shake: bool| {
            raw_motion_selected(corners && corner_sampling_allowed(fullscreen), shake)
        };
        assert!(selected(true, false, false), "corners, windowed");
        assert!(!selected(true, true, false), "corners, fullscreen: no wake");
        assert!(
            selected(true, true, true),
            "shake keeps raw motion in fullscreen"
        );
        assert!(selected(false, false, true), "shake alone, windowed");
    }

    #[test]
    fn root_mask_selects_own_configure_for_screen_resize() {
        let mask = root_event_mask();
        assert!(!mask.contains(EventMask::POINTER_MOTION));
        assert!(mask.contains(EventMask::SUBSTRUCTURE_REDIRECT));
        assert!(
            mask.contains(EventMask::STRUCTURE_NOTIFY),
            "the root's own ConfigureNotify must reach the RandR publication handler"
        );
    }

    #[test]
    fn raw_motion_record_is_recognised_by_type_and_opcode() {
        // GenericEvent header: type 35, XInput opcode, sequence, length, then evtype at byte 8.
        let mut record = [0u8; 32];
        record[0] = 35;
        record[1] = 131;
        record[8..10].copy_from_slice(&17u16.to_ne_bytes());
        assert!(super::super::raw_keys::is_raw_motion(&record, 131));
        assert!(!super::super::raw_keys::is_raw_motion(&record, 130));
        record[8..10].copy_from_slice(&13u16.to_ne_bytes());
        assert!(!super::super::raw_keys::is_raw_motion(&record, 131));
        assert!(!super::super::raw_keys::is_raw_motion(&record[..9], 131));
    }
}
