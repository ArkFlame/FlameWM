//! One UI dispatch: parse the session output queued since the last wake, in arrival order, then commit one frame.
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::app::App;
use crate::session::{FRAME, SessionEvent};

/// Returned when the last tab closes. The run is a clean exit, not a failure.
pub const ALL_TABS_CLOSED: &str = "all tabs closed";

/// Output bytes parsed per dispatch. Past this, the rest stays queued and the loop is woken again, so a flood
/// (for example `cat` of a large file) cannot hold keyboard and pointer input behind it.
pub const OUTPUT_BUDGET: usize = 256 * 1024;

/// Wall time one dispatch may spend parsing. Parsing is far slower than a memcpy, so a byte budget alone can hold the
/// loop for many milliseconds on dense escape-heavy output; this bound returns to the event loop (input, resize,
/// expose, repaint) well inside one frame. At least one event is always applied, so progress is guaranteed. The check
/// runs between events, and the reader caps each `Output` event at `session::BATCH_BYTES` (8 KiB), so the overrun past
/// this bound is at most one such event; events are never split or re-queued here, so no byte is reordered or lost.
pub const DISPATCH_TIME_BUDGET: Duration = Duration::from_millis(4);

/// The tab an event belongs to; `None` for ticks.
fn tab_of(event: &SessionEvent) -> Option<u64> {
    match event {
        SessionEvent::Output { id, .. } | SessionEvent::Exited { id } => Some(*id),
        SessionEvent::Tick => None,
    }
}

/// Session events pulled off the channel and held per tab, in arrival order within each tab. The channel is one
/// FIFO shared by every tab, so without this a flooding tab would hold every other tab's output behind it for the
/// whole budget. Events without a tab (ticks) are served first.
#[derive(Default)]
pub struct OutputBacklog {
    /// One queue per tab, in first-seen order. A queue is removed as soon as it empties.
    tabs: Vec<(u64, VecDeque<SessionEvent>)>,
    /// Queue slot for each live tab id; removing a drained queue repairs only the shifted suffix.
    tab_slots: HashMap<u64, usize>,
    global: VecDeque<SessionEvent>,
    /// Slot of the tab served next.
    next: usize,
    /// Something the window shows may differ from the last committed frame, and no commit has covered it yet.
    /// Set by applied events and by the caller's `changed`; cleared only by a commit.
    dirty: bool,
    /// The pending change answers input, settings or a resize, so it must not wait for a frame boundary.
    immediate: bool,
    /// The last commit answered such a change. The echo of a keystroke follows it, so that echo is not held either.
    last_immediate: bool,
    /// When the last commit ran. `None` until the first one, so a quiet terminal commits at once.
    last_commit: Option<Instant>,
    /// The wake armed to commit a coalesced frame at its boundary, if one is pending.
    trailing_at: Option<Instant>,
}

impl OutputBacklog {
    /// A frame projected outside the wake path covers all events applied so far. Its change came from input.
    pub fn projected(&mut self) {
        self.dirty = false;
        self.immediate = false;
        self.last_immediate = true;
        self.last_commit = Some(Instant::now());
    }

    /// An input change was held back rather than projected: the next commit must cover it, and must not wait.
    pub fn defer(&mut self) {
        self.dirty = true;
        self.immediate = true;
    }

    /// Moves every event waiting on the channel into its tab's queue.
    pub fn fill(&mut self, events: &Receiver<SessionEvent>) {
        while let Ok(event) = events.try_recv() {
            let Some(id) = tab_of(&event) else {
                self.global.push_back(event);
                continue;
            };
            if let Some(slot) = self.tab_slots.get(&id).copied() {
                self.tabs[slot].1.push_back(event);
            } else {
                self.tab_slots.insert(id, self.tabs.len());
                self.tabs.push((id, VecDeque::from([event])));
            }
        }
    }

    /// The next event in round-robin order across tabs. Each tab's own events stay in arrival order.
    pub fn next_event(&mut self) -> Option<SessionEvent> {
        if let Some(event) = self.global.pop_front() {
            return Some(event);
        }
        if self.tabs.is_empty() {
            return None;
        }
        if self.next >= self.tabs.len() {
            self.next = 0;
        }
        let slot = self.next;
        let event = self.tabs[slot].1.pop_front()?;
        if self.tabs[slot].1.is_empty() {
            // The next tab has moved into this slot, so the rotation resumes at the same index.
            let (id, _) = self.tabs.remove(slot);
            self.tab_slots.remove(&id);
            for shifted in slot..self.tabs.len() {
                self.tab_slots.insert(self.tabs[shifted].0, shifted);
            }
            self.next = slot;
        } else {
            self.next = slot + 1;
        }
        Some(event)
    }

    /// Events held and not yet applied.
    #[must_use]
    pub fn len(&self) -> usize {
        self.global.len()
            + self
                .tabs
                .iter()
                .map(|(_, queue)| queue.len())
                .sum::<usize>()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Whether this dispatch commits a frame. Nothing pending means no commit. A commit that answers input, settings or a
/// resize (now, or the previous commit did) is never held: a drained backlog shows it at once, so a keystroke's echo
/// lands in the dispatch that parses it. Output alone is coalesced: a drained backlog waits for one `FRAME` after the
/// previous commit, so several sessions flooding at once share one commit per frame. While output is still queued, a
/// commit waits for that boundary; the queued rest re-arms the wake, so later dispatches keep parsing and the first
/// dispatch past the boundary commits. A held drained frame gets its wake from `drain_and_commit`.
#[must_use]
pub fn commit_due(
    drained: bool,
    dirty: bool,
    since_last_commit: Option<Duration>,
    immediate: bool,
    last_immediate: bool,
) -> bool {
    dirty
        && (since_last_commit.is_none_or(|elapsed| elapsed >= FRAME)
            || (drained && (immediate || last_immediate)))
}

/// Makes sure one wake arrives at `at`, unless a wake already armed in `(now, at]` covers it. Returns `false` when no
/// wake can be armed, so the caller commits now rather than hold a frame that nothing will wake for.
fn ensure_wake_at(app: &mut App, backlog: &mut OutputBacklog, at: Instant, now: Instant) -> bool {
    if backlog
        .trailing_at
        .is_some_and(|armed| armed > now && armed <= at)
    {
        return true;
    }
    if !app.arm_wake(at) {
        return false;
    }
    backlog.trailing_at = Some(at);
    true
}

/// Parses queued session events until the backlog is empty or `OUTPUT_BUDGET` bytes are parsed, then calls `commit`
/// when `commit_due` allows it. Tabs take turns one event at a time, so a flood in one tab cannot starve another tab's
/// output. `changed` carries changes made outside the channel (settings). Only events that change what the window
/// shows mark the frame dirty: output on a background tab or a hidden pane does not. A dispatch that leaves output
/// queued always re-arms the wake, so the backlog drains and the last dirty state is committed when it empties.
pub fn drain_and_commit(
    app: &mut App,
    backlog: &mut OutputBacklog,
    events: &Receiver<SessionEvent>,
    changed: bool,
    commit: impl FnOnce(&mut App) -> Result<(), String>,
) -> Result<(), String> {
    drain_and_commit_within(app, backlog, events, changed, DISPATCH_TIME_BUDGET, commit)
}

/// `drain_and_commit` with an explicit time budget, so tests can disable the wall-clock cut-off.
fn drain_and_commit_within(
    app: &mut App,
    backlog: &mut OutputBacklog,
    events: &Receiver<SessionEvent>,
    changed: bool,
    time_budget: Duration,
    commit: impl FnOnce(&mut App) -> Result<(), String>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut parsed = 0;
    let mut served = 0_usize;
    backlog.fill(events);
    backlog.dirty |= changed;
    backlog.immediate |= changed;
    while parsed < OUTPUT_BUDGET {
        // Byte and time budgets both yield to the event loop; the first event is always applied so the backlog advances.
        if served > 0 && started.elapsed() >= time_budget {
            break;
        }
        let Some(event) = backlog.next_event() else {
            break;
        };
        served += 1;
        if let SessionEvent::Output { bytes, .. } = &event {
            parsed += bytes.len();
        }
        let outcome = app.apply_session_event(event);
        if outcome.closed {
            return Err(ALL_TABS_CLOSED.to_owned());
        }
        backlog.dirty |= outcome.repaint;
    }
    let drained = backlog.is_empty();
    if !drained {
        // The wake socket was drained before this call, so one byte cannot block; it re-dispatches the rest.
        let _ = app.wake.write(&[1]);
    }
    let now = Instant::now();
    // Inside a synchronized-output window the frame waits for the program's reset or the window's deadline. Parsing
    // went ahead; the screens keep their damage and the backlog stays dirty, so the first commit after the hold
    // covers it.
    if app.presentation_held(now) {
        return Ok(());
    }
    let since_last = backlog
        .last_commit
        .map(|at| now.saturating_duration_since(at));
    let mut due = commit_due(
        drained,
        backlog.dirty,
        since_last,
        backlog.immediate,
        backlog.last_immediate,
    );
    if !due
        && drained
        && backlog.dirty
        && let Some(last) = backlog.last_commit
    {
        // A coalesced frame: the wake at its boundary commits it, even with no output left to parse.
        due = !ensure_wake_at(app, backlog, last + FRAME, now);
    }
    if !due {
        return Ok(());
    }
    backlog.dirty = false;
    backlog.last_immediate = std::mem::take(&mut backlog.immediate);
    backlog.last_commit = Some(now);
    commit(app)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Sender};

    use super::*;
    use crate::pty::Launch;
    use crate::store::{TerminalConfig, ThemeStore};

    /// An App with one `cat` tab, a wake socket whose peer the test can read, and the session channel's sender.
    fn app_with_tab() -> (
        App,
        Sender<SessionEvent>,
        Receiver<SessionEvent>,
        UnixStream,
        u64,
    ) {
        let (events_tx, events_rx) = mpsc::channel();
        let (writer, peer) = UnixStream::pair().expect("socket pair");
        let mut app = App::new(
            TerminalConfig::default(),
            PathBuf::from("/nonexistent/flamewm-terminal/terminal.toml"),
            ThemeStore::new("/nonexistent/flamewm-terminal/themes"),
            None,
            PathBuf::from("/"),
            events_tx.clone(),
            writer,
            (640, 384),
            None,
        );
        app.refresh_metrics();
        app.set_window(640, 384);
        app.open_tab(Launch {
            program: "/bin/cat".into(),
            args: Vec::new(),
            cwd: None,
        })
        .expect("cat tab");
        let id = app.tabs[0].id;
        (app, events_tx, events_rx, peer, id)
    }

    /// The visible grid as text, rows joined without separators (rows are 80 columns, wrapped text fills them).
    fn screen_text(app: &App, id: u64) -> String {
        let screen = &app.pane(id).expect("pane").session.screen;
        (0..screen.rows())
            .map(|row| {
                screen
                    .line(row)
                    .iter()
                    .map(|cell| cell.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn output(id: u64, bytes: &[u8]) -> SessionEvent {
        SessionEvent::Output {
            id,
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn a_single_chunk_commits_one_frame_immediately() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        tx.send(output(id, b"a")).unwrap();
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1);
        assert_eq!(screen_text(&app, id), "a");
        assert!(rx.try_recv().is_err(), "queue drained");
    }

    #[test]
    fn an_empty_queue_commits_nothing() {
        let (mut app, _tx, rx, _peer, _id) = app_with_tab();
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 0);
    }

    #[test]
    fn a_hundred_chunks_in_one_batch_request_one_frame_and_keep_byte_order() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        let alphabet: Vec<u8> = (0..100).map(|i| b'a' + (i % 26) as u8).collect();
        for byte in &alphabet {
            tx.send(output(id, &[*byte])).unwrap();
        }
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1, "one commit for the whole batch");
        let expected: String = alphabet.iter().map(|b| *b as char).collect();
        assert_eq!(screen_text(&app, id), expected);
    }

    #[test]
    fn output_past_the_budget_stays_queued_and_rearms_the_wake() {
        let (mut app, tx, rx, mut peer, id) = app_with_tab();
        let chunk = vec![b'x'; 64 * 1024];
        let chunks = OUTPUT_BUDGET / chunk.len() + 2;
        for _ in 0..chunks {
            tx.send(output(id, &chunk)).unwrap();
        }
        let frames = Cell::new(0);
        let mut backlog = OutputBacklog::default();
        drain_and_commit(&mut app, &mut backlog, &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1);
        let remaining = backlog.len();
        assert!(
            remaining > 0 && remaining < chunks,
            "some output parsed, the rest queued: {remaining}"
        );
        assert!(
            rx.try_recv().is_err(),
            "channel fully pulled into the backlog"
        );
        let mut byte = [0_u8; 1];
        peer.read_exact(&mut byte).expect("wake re-armed");
    }

    #[test]
    fn backlog_serves_tabs_round_robin_and_keeps_each_tabs_order() {
        let (events_tx, events_rx) = mpsc::channel();
        for byte in 0..3_u8 {
            events_tx.send(output(1, &[byte])).unwrap();
        }
        for byte in 10..12_u8 {
            events_tx.send(output(2, &[byte])).unwrap();
        }
        events_tx.send(SessionEvent::Tick).unwrap();
        let mut backlog = OutputBacklog::default();
        backlog.fill(&events_rx);
        assert_eq!(backlog.len(), 6, "tick and five outputs held");
        let served: Vec<SessionEvent> = std::iter::from_fn(|| backlog.next_event()).collect();
        assert_eq!(
            served,
            vec![
                SessionEvent::Tick,
                output(1, &[0]),
                output(2, &[10]),
                output(1, &[1]),
                output(2, &[11]),
                output(1, &[2]),
            ]
        );
        assert_eq!(backlog.len(), 0);
    }

    #[test]
    fn a_flooding_tab_does_not_hold_another_tabs_output_behind_it() {
        let (mut app, tx, rx, _peer, flood_id) = app_with_tab();
        app.open_tab(Launch {
            program: "/bin/cat".into(),
            args: Vec::new(),
            cwd: None,
        })
        .expect("second cat tab");
        let quiet_id = app.tabs[1].id;
        // The reader caps each `Output` event at `session::BATCH_BYTES` (8 KiB), so the flood is sent in events of that
        // size. The wall-clock budget is disabled here so the byte budget alone decides where the dispatch stops:
        // under parallel test load, parsing the first event could exceed the real time budget and defer the quiet
        // tab's event to the next dispatch, which tests timing rather than fairness.
        let chunk = vec![b'x'; 8 * 1024];
        let chunks = OUTPUT_BUDGET / chunk.len() + 2;
        for _ in 0..chunks {
            tx.send(output(flood_id, &chunk)).unwrap();
        }
        tx.send(output(quiet_id, b"b")).unwrap();
        let mut backlog = OutputBacklog::default();
        drain_and_commit_within(
            &mut app,
            &mut backlog,
            &rx,
            false,
            Duration::from_secs(3600),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(
            screen_text(&app, quiet_id),
            "b",
            "the quiet tab's output lands in the first dispatch"
        );
        assert!(
            !backlog.is_empty(),
            "the flood is still queued past the budget"
        );
    }

    #[test]
    fn settings_change_commits_without_output() {
        let (mut app, _tx, rx, _peer, _id) = app_with_tab();
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, true, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1);
    }

    #[test]
    fn a_frame_answering_input_is_never_held() {
        assert!(
            commit_due(true, true, Some(Duration::ZERO), true, false),
            "a keystroke is shown in the dispatch that sees it"
        );
        assert!(
            commit_due(true, true, Some(Duration::ZERO), false, true),
            "the echo of a keystroke is shown at once"
        );
        assert!(commit_due(true, true, None, false, false));
    }

    #[test]
    fn a_drained_output_frame_waits_for_the_frame_boundary() {
        assert!(!commit_due(true, true, Some(Duration::ZERO), false, false));
        assert!(!commit_due(true, true, Some(FRAME / 2), false, false));
        assert!(commit_due(true, true, Some(FRAME), false, false));
    }

    #[test]
    fn nothing_dirty_never_commits() {
        assert!(!commit_due(true, false, None, true, true));
        assert!(!commit_due(false, false, None, false, false));
        assert!(!commit_due(false, false, Some(FRAME * 10), true, false));
    }

    #[test]
    fn a_first_commit_while_queued_is_not_held() {
        assert!(commit_due(false, true, None, false, false));
    }

    #[test]
    fn queued_output_commits_at_most_once_per_frame() {
        assert!(!commit_due(false, true, Some(Duration::ZERO), false, false));
        assert!(!commit_due(false, true, Some(FRAME / 2), false, false));
        assert!(!commit_due(
            false,
            true,
            Some(FRAME.checked_sub(Duration::from_micros(1)).unwrap()),
            false,
            false
        ));
        assert!(
            commit_due(false, true, Some(FRAME), false, false),
            "one full frame allows the next commit"
        );
        assert!(commit_due(false, true, Some(FRAME * 3), false, false));
    }

    #[test]
    fn a_change_with_output_still_queued_keeps_the_frame_pacing() {
        // Only a drained backlog skips the frame boundary; a queued one already paces its commits.
        assert!(!commit_due(false, true, Some(Duration::ZERO), true, true));
    }

    #[test]
    fn output_on_a_background_tab_does_not_request_a_frame() {
        let (mut app, tx, rx, _peer, first) = app_with_tab();
        app.open_tab(Launch {
            program: "/bin/cat".into(),
            args: Vec::new(),
            cwd: None,
        })
        .expect("second cat tab");
        let second = app.tabs[1].id;
        app.active = 0;
        assert_ne!(first, second);
        tx.send(output(second, b"hidden")).unwrap();
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 0, "background output projects nothing");
        assert_eq!(screen_text(&app, second), "hidden", "but is still parsed");
    }

    #[test]
    fn output_on_the_active_tab_requests_a_frame() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        tx.send(output(id, b"shown")).unwrap();
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1);
    }

    #[test]
    fn a_synchronized_output_window_holds_the_frame_until_its_reset() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        let frames = Cell::new(0);
        let mut backlog = OutputBacklog::default();
        tx.send(output(id, b"\x1b[?2026hpart")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 0, "the window is open, so no frame");
        assert!(app.presentation_held(Instant::now()));
        // The parser ran: the text is on the screen, only its presentation waits.
        assert_eq!(screen_text(&app, id), "part");
        tx.send(output(id, b"\x1b[?2026l")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1, "the reset commits the held frame");
        assert!(!app.presentation_held(Instant::now()));
    }

    #[test]
    fn a_window_that_never_resets_releases_the_frame_at_its_deadline() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        tx.send(output(id, b"\x1b[?2026hstuck")).unwrap();
        drain_and_commit(&mut app, &mut OutputBacklog::default(), &rx, false, |_| {
            Ok(())
        })
        .unwrap();
        let deadline = app
            .pane(id)
            .expect("pane")
            .session
            .screen
            .sync_deadline()
            .expect("window open");
        assert!(app.presentation_held(deadline.checked_sub(Duration::from_millis(1)).unwrap()));
        assert!(
            !app.presentation_held(deadline),
            "the deadline ends the hold"
        );
    }

    #[test]
    fn a_deferred_change_is_committed_by_the_next_dispatch() {
        let (mut app, _tx, rx, _peer, _id) = app_with_tab();
        let mut backlog = OutputBacklog::default();
        backlog.defer();
        let frames = Cell::new(0);
        drain_and_commit(&mut app, &mut backlog, &rx, false, |_| {
            frames.set(frames.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.get(), 1, "a held change is not lost");
    }

    #[test]
    fn output_after_an_output_frame_waits_for_the_boundary_and_a_wake_commits_it() {
        let (mut app, tx, rx, mut peer, id) = app_with_tab();
        let frames = Cell::new(0);
        let mut backlog = OutputBacklog::default();
        let commit = |_: &mut App| -> Result<(), String> {
            frames.set(frames.get() + 1);
            Ok(())
        };
        tx.send(output(id, b"a")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, commit).unwrap();
        tx.send(output(id, b"b")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, commit).unwrap();
        assert_eq!(
            frames.get(),
            1,
            "the second batch waits for the frame boundary"
        );
        assert_eq!(screen_text(&app, id), "ab", "but is parsed at once");
        let mut byte = [0_u8; 1];
        peer.read_exact(&mut byte)
            .expect("a trailing wake arrives at the frame boundary");
        drain_and_commit(&mut app, &mut backlog, &rx, false, commit).unwrap();
        assert_eq!(
            frames.get(),
            2,
            "the trailing dispatch commits the held frame"
        );
    }

    #[test]
    fn the_echo_of_a_keystroke_after_a_frame_is_not_held() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        let frames = Cell::new(0);
        let mut backlog = OutputBacklog::default();
        let commit = |_: &mut App| -> Result<(), String> {
            frames.set(frames.get() + 1);
            Ok(())
        };
        tx.send(output(id, b"a")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, commit).unwrap();
        // The event path projected the keystroke itself, so the echo that follows answers input.
        backlog.projected();
        tx.send(output(id, b"b")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, commit).unwrap();
        assert_eq!(frames.get(), 2, "the echo commits in its own dispatch");
    }

    #[test]
    fn a_settings_change_after_an_output_frame_is_not_held() {
        let (mut app, tx, rx, _peer, id) = app_with_tab();
        let frames = Cell::new(0);
        let mut backlog = OutputBacklog::default();
        let commit = |_: &mut App| -> Result<(), String> {
            frames.set(frames.get() + 1);
            Ok(())
        };
        tx.send(output(id, b"a")).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, false, commit).unwrap();
        drain_and_commit(&mut app, &mut backlog, &rx, true, commit).unwrap();
        assert_eq!(frames.get(), 2, "a settings change commits at once");
    }
}
