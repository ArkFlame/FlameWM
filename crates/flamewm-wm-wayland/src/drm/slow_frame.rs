//! Slow-frame diagnostics for the DRM loop, written to the session log on stderr.
//!
//! `FLAMEWM_FRAME_LOG` is read once per process:
//! * unset, or any value other than `0`/`1`: **summary**. A frame (a paint pass that rendered at
//!   least one output) or an event-source callback that overran the frame budget is counted. At
//!   most one `slow-frame` line per [`WINDOW`] carries the counts and the worst cases, and only
//!   when something was slow. A healthy session logs nothing from here.
//!   A loop turn over budget is counted as `slow_turns`; its longest step comes from
//!   [`crate::loop_turn`].
//! * `1`: **frame**. Every painted frame also gets one `frame` line.
//! * `0`: **off**. Every entry point returns after one `OnceLock` load.
//!
//! Clocks are the `Instant` reads the paint path already makes (`render_started`, the fence wait,
//! the submit call), plus one read per event-source callback. No profiler span is opened, so this
//! stays independent of `FLAMEWM_PROFILE_COMPOSE`. Refusal reasons come from the presentation
//! counters (`PresentationStats`), and a missed vblank is the cadence diagnostic's `lost` predicate.
//!
//! Lines carry stage times, counts, a CRTC index bit mask and fixed labels only. No window titles,
//! app paths or other client data are read or printed.
//!
//! Not measured: the damage area. Smithay exposes damage per surface, not per frame, and a
//! per-frame count would need a walk of every element on the hot path. Fences that are deferred
//! (async mode) are counted, not timed; their wait shows up as the frame gap, not in `fence_us`.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::{PresentationStats, presentation_stats};
use crate::loop_turn::{self, Turn, thread_cpu};

/// Length of one summary window. A summary line is printed at most once per window.
const WINDOW: Duration = Duration::from_secs(10);
/// Budget used before the first paint has read a refresh interval (60 Hz).
const DEFAULT_BUDGET: Duration = Duration::from_micros(16_667);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    Summary,
    Frame,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("FLAMEWM_FRAME_LOG").as_deref() {
        Ok("0") => Mode::Off,
        Ok("1") => Mode::Frame,
        _ => Mode::Summary,
    })
}

/// Stage times of one painted frame. `prep` is scene and element work before the first render.
#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    total: Duration,
    prep: Duration,
    /// Thread CPU time spent in `prep`. Far below `prep` means the loop blocked or was preempted.
    prep_cpu: Duration,
    /// The longest named step inside `prep`, so a stall names what blocked the loop.
    prep_phase: (&'static str, Duration),
    /// Sum of the named steps inside `prep`; the rest of `prep` is untimed.
    prep_timed: Duration,
    render: Duration,
    fence: Duration,
    submit: Duration,
    input_age: Duration,
    /// Bit `i` set when CRTC index `i` was rendered this frame (indices past 63 are not recorded).
    outputs: u64,
    deferred: u32,
    /// First presentation refusal reason that moved during this frame.
    refusal: Option<&'static str>,
}

impl Frame {
    /// Raises each stage of `self` to the worst value seen in `other`.
    fn raise_worst(&mut self, other: &Frame) {
        if other.prep > self.prep {
            self.prep = other.prep;
            self.prep_cpu = other.prep_cpu;
            self.prep_timed = other.prep_timed;
        }
        if other.prep_phase.1 > self.prep_phase.1 {
            self.prep_phase = other.prep_phase;
        }
        self.render = self.render.max(other.render);
        self.fence = self.fence.max(other.fence);
        self.submit = self.submit.max(other.submit);
        self.input_age = self.input_age.max(other.input_age);
    }
}

#[derive(Default)]
struct Window {
    since: Option<Instant>,
    frames: u64,
    slow_frames: u64,
    slow_dispatch: u64,
    missed_vblank: u64,
    /// Accepted flips that arrived over 1.5 vblanks after the previous one with none skipped.
    late_flips: u64,
    deferred: u64,
    /// Componentwise worst stage times over the slow frames.
    worst_stages: Frame,
    /// The slow frame with the largest total, with its outputs and refusal reason.
    worst_frame: Frame,
    worst_dispatch: (&'static str, Duration),
    slow_turns: u64,
    worst_turn: Option<Turn>,
    /// Refusal reasons that moved during slow frames, with the number of refusals.
    refusals: Vec<(&'static str, u64)>,
}

struct Live {
    budget: Duration,
    in_pass: bool,
    pass_started: Instant,
    pass_cpu: Duration,
    render_seen: bool,
    cur: Frame,
    /// Earliest input event not yet painted.
    input_since: Option<Instant>,
    window: Window,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            budget: DEFAULT_BUDGET,
            in_pass: false,
            pass_started: Instant::now(),
            pass_cpu: Duration::ZERO,
            render_seen: false,
            cur: Frame::default(),
            input_since: None,
            window: Window::default(),
        }
    }
}

thread_local! {
    static LIVE: RefCell<Live> = RefCell::new(Live::default());
}

fn with<R>(f: impl FnOnce(&mut Live) -> R) -> R {
    LIVE.with(|live| f(&mut live.borrow_mut()))
}

/// One paint pass. Dropping it closes the frame, whatever path `paint` took out of the function.
pub(crate) struct Pass {
    active: bool,
    started: Instant,
    before: PresentationStats,
}

/// Opens a paint pass. `budget` is the frame period of the outputs being painted; `None` (no
/// output) keeps the 60 Hz default.
pub(crate) fn begin(budget: Option<Duration>) -> Pass {
    if mode() == Mode::Off {
        return Pass {
            active: false,
            started: Instant::now(),
            before: PresentationStats::default(),
        };
    }
    let started = Instant::now();
    with(|live| {
        live.budget = budget.unwrap_or(DEFAULT_BUDGET);
        live.in_pass = true;
        live.pass_started = started;
        live.pass_cpu = thread_cpu();
        live.render_seen = false;
        live.cur = Frame::default();
    });
    Pass {
        active: true,
        started,
        before: presentation_stats(),
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let now = Instant::now();
        let after = presentation_stats();
        let started = self.started;
        let before = self.before;
        with(|live| finish(live, started, now, &before, &after));
    }
}

fn finish(
    live: &mut Live,
    started: Instant,
    now: Instant,
    before: &PresentationStats,
    after: &PresentationStats,
) {
    live.in_pass = false;
    let mut frame = live.cur;
    if frame.outputs == 0 {
        // No output was rendered: nothing reached the screen, so the input stays pending.
        return;
    }
    frame.total = now.saturating_duration_since(started);
    if let Some(since) = live.input_since.take() {
        frame.input_age = started.saturating_duration_since(since);
    }
    let slow = frame.total > live.budget;
    for (new, old) in after.rejections.iter().zip(before.rejections.iter()) {
        if new.0 == old.0 && new.1 > old.1 {
            frame.refusal.get_or_insert(new.0);
            if slow {
                live.window.refuse(new.0, new.1 - old.1);
            }
        }
    }
    let window = &mut live.window;
    window.start(now);
    window.frames += 1;
    window.deferred += u64::from(frame.deferred);
    if slow {
        window.slow_frames += 1;
        window.worst_stages.raise_worst(&frame);
        if frame.total > window.worst_frame.total {
            window.worst_frame = frame;
        }
    }
    if mode() == Mode::Frame {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: frame total_us={} prep_us={} prep_cpu_us={} prep_phase={}:{} prep_untimed_us={} render_us={} fence_us={} submit_us={} \
             outputs={:#x} deferred={} input_age_us={} slow={} refusal={}",
            micros(frame.total),
            micros(frame.prep),
            micros(frame.prep_cpu),
            frame.prep_phase.0,
            micros(frame.prep_phase.1),
            micros(frame.prep.saturating_sub(frame.prep_timed)),
            micros(frame.render),
            micros(frame.fence),
            micros(frame.submit),
            frame.outputs,
            frame.deferred,
            micros(frame.input_age),
            u8::from(slow),
            frame.refusal.unwrap_or("-"),
        );
    }
    window_end(live, now);
}

impl Window {
    fn start(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    fn refuse(&mut self, reason: &'static str, count: u64) {
        match self.refusals.iter_mut().find(|(name, _)| *name == reason) {
            Some(slot) => slot.1 += count,
            None => self.refusals.push((reason, count)),
        }
    }

    fn any_slow(&self) -> bool {
        self.slow_frames
            + self.slow_dispatch
            + self.slow_turns
            + self.missed_vblank
            + self.late_flips
            > 0
    }
}

/// Prints the window's summary once it has run for [`WINDOW`], then starts a new one. Quiet windows
/// are dropped without a line.
fn window_end(live: &mut Live, now: Instant) {
    let Some(since) = live.window.since else {
        return;
    };
    if now.saturating_duration_since(since) < WINDOW {
        return;
    }
    let window = std::mem::take(&mut live.window);
    if !window.any_slow() {
        return;
    }
    let turn = window.worst_turn.unwrap_or(Turn {
        total: Duration::ZERO,
        cpu: Duration::ZERO,
        step: ("-", Duration::ZERO),
    });
    let refusals = if window.refusals.is_empty() {
        "-".to_owned()
    } else {
        window
            .refusals
            .iter()
            .map(|(reason, count)| format!("{reason}={count}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: slow-frame window_s={} budget_us={} frames={} slow_frames={} \
         slow_dispatch={} missed_vblank={} late_flips={} deferred={} worst_total_us={} \
         worst_outputs={:#x} worst_prep_us={} worst_prep_cpu_us={} worst_prep_phase={}:{} worst_render_us={} worst_fence_us={} worst_submit_us={} \
         worst_input_age_us={} worst_dispatch={}:{} worst_refusal={} refusals={} \
         worst_prep_untimed_us={} slow_turns={} worst_turn_us={} worst_turn_cpu_us={} worst_turn_step={}:{}",
        WINDOW.as_secs(),
        micros(live.budget),
        window.frames,
        window.slow_frames,
        window.slow_dispatch,
        window.missed_vblank,
        window.late_flips,
        window.deferred,
        micros(window.worst_frame.total),
        window.worst_frame.outputs,
        micros(window.worst_stages.prep),
        micros(window.worst_stages.prep_cpu),
        window.worst_stages.prep_phase.0,
        micros(window.worst_stages.prep_phase.1),
        micros(window.worst_stages.render),
        micros(window.worst_stages.fence),
        micros(window.worst_stages.submit),
        micros(window.worst_stages.input_age),
        window.worst_dispatch.0,
        micros(window.worst_dispatch.1),
        window.worst_frame.refusal.unwrap_or("-"),
        refusals,
        micros(
            window
                .worst_stages
                .prep
                .saturating_sub(window.worst_stages.prep_timed)
        ),
        window.slow_turns,
        micros(turn.total),
        micros(turn.cpu),
        turn.step.0,
        micros(turn.step.1),
    );
}

/// An output is about to render. Sets its bit and, on the first output, the prep time.
pub(crate) fn note_output(index: usize, started: Instant) {
    if mode() == Mode::Off {
        return;
    }
    with(|live| {
        if !live.in_pass {
            return;
        }
        if !live.render_seen {
            live.render_seen = true;
            live.cur.prep = started.saturating_duration_since(live.pass_started);
            live.cur.prep_cpu = thread_cpu().saturating_sub(live.pass_cpu);
        }
        if index < 64 {
            live.cur.outputs |= 1 << index;
        }
    });
}

/// Runs one preparation step, keeping the longest of the pass. Steps after the first render are ignored.
pub(crate) fn phase<R>(name: &'static str, step: impl FnOnce() -> R) -> R {
    if mode() == Mode::Off {
        return step();
    }
    let started = Instant::now();
    let result = step();
    let elapsed = started.elapsed();
    loop_turn::record(name, elapsed);
    with(|live| {
        if live.in_pass && !live.render_seen {
            live.cur.prep_timed += elapsed;
            if elapsed > live.cur.prep_phase.1 {
                live.cur.prep_phase = (name, elapsed);
            }
        }
    });
    result
}

/// `render_frame` returned after `elapsed`.
pub(crate) fn note_render(elapsed: Duration) {
    loop_turn::record("render", elapsed);
    if mode() == Mode::Off {
        return;
    }
    with(|live| {
        if live.in_pass {
            live.cur.render += elapsed;
        }
    });
}

/// Milliseconds the loop thread spent in this frame's bounded render-fence wait
/// (`frame_sync_wait`).
pub(crate) fn note_fence(waited_ms: u128) {
    if mode() == Mode::Off {
        return;
    }
    let waited = Duration::from_millis(u64::try_from(waited_ms).unwrap_or(u64::MAX));
    loop_turn::record("fence", waited);
    with(|live| {
        if live.in_pass {
            live.cur.fence += waited;
        }
    });
}

/// `queue_frame` took `elapsed` to hand the atomic commit to KMS.
pub(crate) fn note_submit(elapsed: Duration) {
    loop_turn::record("submit", elapsed);
    if mode() == Mode::Off {
        return;
    }
    with(|live| {
        if live.in_pass {
            live.cur.submit += elapsed;
        }
    });
}

/// An output's frame was held behind an async render fence rather than waited on.
pub(crate) fn note_deferred() {
    if mode() == Mode::Off {
        return;
    }
    with(|live| {
        if live.in_pass {
            live.cur.deferred += 1;
        }
    });
}

/// An input event reached the loop; it stays pending until a frame paints.
pub(crate) fn note_input() {
    if mode() == Mode::Off {
        return;
    }
    with(|live| {
        live.input_since.get_or_insert_with(Instant::now);
    });
}

/// An event-source callback took `elapsed`. A callback over budget is a slow dispatch. The
/// callbacks that paint (the DRM notifier) include the paint pass, so their time overlaps
/// `slow_frames`.
pub(crate) fn note_dispatch(source: &'static str, elapsed: Duration) {
    // Only `input` is a turn step: `drm` wraps the paint, whose phases are finer.
    if source == "input" {
        loop_turn::record(source, elapsed);
    }
    if mode() == Mode::Off {
        return;
    }
    let now = Instant::now();
    with(|live| {
        live.window.start(now);
        if elapsed > live.budget {
            live.window.slow_dispatch += 1;
            if elapsed > live.window.worst_dispatch.1 {
                live.window.worst_dispatch = (source, elapsed);
            }
        }
        window_end(live, now);
    });
}

/// A loop turn ended. One over budget is counted and the worst is kept.
pub(crate) fn note_turn(turn: Turn) {
    if mode() == Mode::Off {
        return;
    }
    let now = Instant::now();
    with(|live| {
        live.window.start(now);
        if turn.total > live.budget {
            live.window.slow_turns += 1;
            if live
                .window
                .worst_turn
                .is_none_or(|worst| turn.total > worst.total)
            {
                live.window.worst_turn = Some(turn);
            }
        }
        window_end(live, now);
    });
}

/// A vblank arrived with owed work and no flip in flight (the cadence diagnostic's `lost` case).
pub(crate) fn note_missed_vblank() {
    if mode() == Mode::Off {
        return;
    }
    let now = Instant::now();
    with(|live| {
        live.window.start(now);
        live.window.missed_vblank += 1;
    });
}

/// An accepted fixed-refresh flip arrived over 1.5 nominal periods after the previous flip despite
/// consecutive sequence numbers. This flags unusual timestamp cadence, not proof of a dropped frame.
pub(crate) fn note_late_flip() {
    if mode() == Mode::Off {
        return;
    }
    let now = Instant::now();
    with(|live| {
        live.window.start(now);
        live.window.late_flips += 1;
    });
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: Duration = Duration::from_micros(16_667);

    fn live() -> Live {
        Live {
            budget: BUDGET,
            in_pass: true,
            ..Live::default()
        }
    }

    #[test]
    fn quiet_frame_counts_without_marking_slow() {
        let mut l = live();
        let start = l.pass_started;
        l.cur.outputs = 1;
        let stats = PresentationStats::default();
        finish(
            &mut l,
            start,
            start + Duration::from_millis(5),
            &stats,
            &stats,
        );
        assert_eq!(l.window.frames, 1);
        assert_eq!(l.window.slow_frames, 0);
        assert!(!l.window.any_slow());
        assert!(!l.in_pass);
    }

    #[test]
    fn frame_without_rendered_output_is_not_a_frame() {
        let mut l = live();
        let start = l.pass_started;
        l.input_since = Some(start);
        let stats = PresentationStats::default();
        finish(
            &mut l,
            start,
            start + Duration::from_millis(40),
            &stats,
            &stats,
        );
        assert_eq!(l.window.frames, 0);
        assert_eq!(l.window.slow_frames, 0);
        // Nothing reached the screen, so the input is still pending for the next painted frame.
        assert!(l.input_since.is_some());
    }

    #[test]
    fn slow_frame_keeps_worst_stages_refusal_and_input_age() {
        let mut l = live();
        let start = l.pass_started;
        l.cur.outputs = 0b11;
        l.cur.render = Duration::from_millis(9);
        l.cur.fence = Duration::from_millis(2);
        l.input_since = Some(
            start
                .checked_sub(Duration::from_millis(3))
                .expect("test clock is more than 3 ms past its origin"),
        );
        let mut before = PresentationStats::default();
        before.rejections[0] = ("not_fullscreen", 0);
        let mut after = before;
        after.rejections[0] = ("not_fullscreen", 2);
        finish(
            &mut l,
            start,
            start + Duration::from_millis(20),
            &before,
            &after,
        );

        assert_eq!(l.window.slow_frames, 1);
        assert_eq!(l.window.worst_stages.render, Duration::from_millis(9));
        assert_eq!(l.window.worst_stages.fence, Duration::from_millis(2));
        assert_eq!(l.window.worst_stages.input_age, Duration::from_millis(3));
        assert_eq!(l.window.worst_frame.outputs, 0b11);
        assert_eq!(l.window.worst_frame.refusal, Some("not_fullscreen"));
        assert_eq!(l.window.refusals, vec![("not_fullscreen", 2)]);
        assert!(l.input_since.is_none());
    }

    #[test]
    fn refusals_of_quiet_frames_are_not_summarised() {
        let mut l = live();
        let start = l.pass_started;
        l.cur.outputs = 1;
        let mut before = PresentationStats::default();
        before.rejections[0] = ("not_fullscreen", 0);
        let mut after = before;
        after.rejections[0] = ("not_fullscreen", 50);
        finish(
            &mut l,
            start,
            start + Duration::from_millis(5),
            &before,
            &after,
        );
        assert_eq!(l.window.refusals.len(), 0);
    }

    #[test]
    fn window_closes_after_its_length_and_resets() {
        let mut l = live();
        let start = l.pass_started;
        l.window.slow_frames = 3;
        l.window.start(start);
        window_end(
            &mut l,
            (start + WINDOW)
                .checked_sub(Duration::from_millis(1))
                .expect("window end is more than 1 ms past its origin"),
        );
        assert_eq!(
            l.window.slow_frames, 3,
            "window must stay open inside its length"
        );
        window_end(&mut l, start + WINDOW);
        assert_eq!(l.window.slow_frames, 0);
        assert!(l.window.since.is_none());
    }

    #[test]
    fn raise_worst_takes_componentwise_maxima() {
        let mut worst = Frame {
            render: Duration::from_millis(5),
            ..Frame::default()
        };
        let other = Frame {
            render: Duration::from_millis(3),
            submit: Duration::from_millis(4),
            ..Frame::default()
        };
        worst.raise_worst(&other);
        assert_eq!(worst.render, Duration::from_millis(5));
        assert_eq!(worst.submit, Duration::from_millis(4));
    }
}
