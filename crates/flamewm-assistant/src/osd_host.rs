//! Hosts the voice OSD in a child process of this binary (`flamewm-assistant --osd`).
//!
//! The chat window runs its own event loop with one surface, so the overlay needs a loop of its
//! own. The child exists only while the OSD is visible: no window and no timer when hidden.
//! The parent writes one state word per line to the child's stdin (`listening`, `working`,
//! `speaking`, `hide`) and reads `click` lines from its stdout.

use std::cell::RefCell;
use std::env;
use std::io::{BufRead, BufReader, Write, stdin, stdout};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use flamewm_reactor::{Reactor, ReactorHandle};
use flamewm_ui_x11::{
    ActionPhase, SurfaceConfig, SurfaceEvent, SurfaceHandle, SurfaceInputMode, SurfaceRole,
    SurfaceRuntime, UiBackendError, UiTemplate, decode_document, run_surface_runtime_until,
    surface_visibility,
};

use crate::osd::{self, Osd, OsdFrame, OsdState};

/// Most children kept waiting to exit after a hide before the oldest are killed.
const MAX_RETIRING: usize = 4;

const OSD_UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-assistant-osd.rwr"));
/// Command-line flag that selects the OSD child in `main`.
pub const HOST_ARG: &str = "--osd";
const CLICK_ACTION: &str = "osd.click";
const CLICK_LINE: &str = "click";
/// Stdin line prefix carrying `motion_scale` (`motion 0` = reducedMotion) before a state word.
const MOTION_PREFIX: &str = "motion ";
/// Gap between the top edge of the work area and the OSD when it is docked at the top.
const TOP_MARGIN: i32 = 24;

fn state_word(state: OsdState) -> &'static str {
    match state {
        OsdState::Hidden => "hide",
        OsdState::Listening => "listening",
        OsdState::Working => "working",
        OsdState::Speaking => "speaking",
    }
}

fn parse_state(line: &str) -> Option<OsdState> {
    match line {
        "listening" => Some(OsdState::Listening),
        "working" => Some(OsdState::Working),
        "speaking" => Some(OsdState::Speaking),
        _ => None,
    }
}

/// Makes the child's stdin non-blocking. The window thread writes state words to it; a child that
/// stopped reading would fill the pipe, and a blocking write would then hold the window. Non-blocking,
/// a full pipe fails the write and `sync` retires the child.
fn set_nonblocking(stdin: &ChildStdin) {
    if let Ok(flags) = rustix::fs::fcntl_getfl(stdin) {
        let _ = rustix::fs::fcntl_setfl(stdin, flags | rustix::fs::OFlags::NONBLOCK);
    }
}

/// Parent side: keeps at most one OSD child and forwards state words to it.
#[derive(Default)]
pub struct OsdProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    /// Children asked to exit by `hide`. Kept until they exit and are reaped on a later
    /// `sync`, so a show/hide cycle never leaves a zombie process behind.
    retiring: Vec<Child>,
}

impl OsdProcess {
    /// Make the screen match `state`. `click` runs on a reader thread when the user clicks the OSD.
    /// Hidden asks the child to exit; the child is spawned only for a visible state.
    /// `motion` is `motion_scale` of the parent's settings; it is sent before each state word.
    pub fn sync(&mut self, state: OsdState, motion: u16, click: impl Fn() + Send + 'static) {
        // A child that ignored its hide word (stalled before reading stdin) must not accumulate
        // one process per show/hide cycle: past the bound the oldest are killed, then reaped below.
        let excess = self.retiring.len().saturating_sub(MAX_RETIRING);
        for child in self.retiring.iter_mut().take(excess) {
            let _ = child.kill();
        }
        // Reap children that have exited since the last sync; keep the ones still shutting down.
        self.retiring
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        let exited = match self.child.as_mut() {
            Some(child) => !matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        if exited {
            self.child = None;
            self.stdin = None;
        }
        if state == OsdState::Hidden {
            if let Some(mut stdin) = self.stdin.take() {
                let _ = writeln!(stdin, "{}", state_word(state));
            }
            if let Some(child) = self.child.take() {
                self.retiring.push(child);
            }
            return;
        }
        if self.stdin.is_none() {
            let Ok(exe) = env::current_exe() else { return };
            let Ok(mut child) = Command::new(exe)
                .arg(HOST_ARG)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
            else {
                return;
            };
            if let Some(out) = child.stdout.take() {
                thread::spawn(move || {
                    for line in BufReader::new(out).lines() {
                        match line {
                            Ok(line) if line == CLICK_LINE => click(),
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                });
            }
            self.stdin = child.stdin.take();
            if let Some(stdin) = self.stdin.as_ref() {
                set_nonblocking(stdin);
            }
            self.child = Some(child);
        }
        let failed = match self.stdin.as_mut() {
            Some(stdin) => writeln!(stdin, "{MOTION_PREFIX}{motion}")
                .and_then(|()| writeln!(stdin, "{}", state_word(state)))
                .and_then(|()| stdin.flush())
                .is_err(),
            None => false,
        };
        if failed {
            // The pipe is dead but the process may not be: kill it and let the next sync reap it.
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                self.retiring.push(child);
            }
            self.stdin = None;
        }
    }
}

struct Host {
    osd: Osd,
    surface: SurfaceHandle,
    rx: Receiver<String>,
    done: bool,
    /// The frame last written to the document. A breathing tick whose frame is identical (the
    /// triangle wave repeats a diameter at its turning points) skips the repaint.
    painted: Option<OsdFrame>,
    /// Fully obscured (`VisibilityNotify`). The frame timer stops and nothing is painted until uncover.
    obscured: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FireAction {
    Rearm,
    Stop,
}

/// Pure frame-timer state. A hidden OSD has no registration and no pending frames;
/// each fire re-arms only while visible, so an uncovered OSD pays one wake per frame
/// and a covered OSD pays none after the one already-scheduled callback runs.
#[derive(Debug, Default)]
struct FrameTimer {
    visible: bool,
    armed: bool,
    pending: u32,
}

impl FrameTimer {
    fn show(&mut self) {
        self.visible = true;
    }

    fn hide(&mut self) {
        self.visible = false;
        // The in-flight one-shot remains the sole registration owner: clearing
        // `armed` here would let a show-before-fire start a second timer chain.
        self.pending = 0;
    }

    /// Frames run only while the OSD is visible and breathing (`Osd::wants_timer`).
    fn set_visible(&mut self, visible: bool) {
        if visible {
            self.show();
        } else {
            self.hide();
        }
    }

    /// True only when a timer must be registered; guards against duplicate arms.
    fn arm(&mut self) -> bool {
        if !self.visible || self.armed {
            false
        } else {
            self.armed = true;
            true
        }
    }

    fn fire(&mut self) -> FireAction {
        self.armed = false;
        if !self.visible {
            return FireAction::Stop;
        }
        self.pending = self.pending.saturating_add(1);
        if self.arm() {
            FireAction::Rearm
        } else {
            FireAction::Stop
        }
    }

    fn take_pending(&mut self) -> u32 {
        std::mem::take(&mut self.pending)
    }
}

/// Registers one frame timer only while `state` says the OSD is visible and unarmed.
fn arm_timer(
    handle: &ReactorHandle,
    state: &Rc<RefCell<FrameTimer>>,
) -> Result<(), UiBackendError> {
    if !state.borrow_mut().arm() {
        return Ok(());
    }
    // The callback owns its own clones; the borrowed arguments stay available for
    // the registration-error path below.
    let callback_handle = handle.clone();
    let callback_state = Rc::clone(state);
    let result = handle.register_timer(Osd::frame_interval(), move || {
        let rearm = callback_state.borrow_mut().fire() == FireAction::Rearm;
        if rearm {
            // No UI surface to report a registration error from a reactor callback.
            let _ = arm_timer(&callback_handle, &callback_state);
        }
    });
    if let Err(error) = result {
        state.borrow_mut().armed = false;
        return Err(error.to_string().into());
    }
    Ok(())
}

/// Child side: runs one overlay surface until it receives `hide` or stdin closes.
pub fn run_host() -> Result<(), String> {
    flamewm_ui_x11::install_default_layout_measure();
    let mut runtime =
        SurfaceRuntime::new().map_err(|error| format!("create UI runtime: {error:?}"))?;
    let document = decode_document(OSD_UI)?;
    let surface = runtime
        .create_surface(
            UiTemplate::new(document),
            SurfaceConfig {
                width: osd::WIDTH,
                height: osd::HEIGHT,
                title: "ARK AI OSD".into(),
                role: SurfaceRole::Overlay,
                input: SurfaceInputMode::Interactive,
                initially_visible: false,
                x: 0,
                y: 0,
                identity: None,
            },
        )
        .map_err(|error| format!("create OSD surface: {error:?}"))?;
    runtime.watch_root_changes();

    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line.trim().to_owned()).is_err() {
                return;
            }
        }
        // The parent closed its end: nothing can drive the OSD any more.
        let _ = tx.send(state_word(OsdState::Hidden).into());
    });

    let mut reactor = Reactor::new().map_err(|error| error.to_string())?;
    let handle = reactor.handle();
    // No frame timer is registered until the first visible state arrives; hiding
    // leaves at most one already-scheduled one-shot, which does nothing and stops.
    let frames = Rc::new(RefCell::new(FrameTimer::default()));

    let host = Rc::new(RefCell::new(Host {
        osd: Osd::new(),
        surface,
        rx,
        done: false,
        painted: None,
        obscured: false,
    }));
    let event_host = Rc::clone(&host);
    let tick_host = Rc::clone(&host);
    let stop_host = Rc::clone(&host);
    run_surface_runtime_until(
        &mut runtime,
        &mut reactor,
        move |event: SurfaceEvent, _runtime: &mut SurfaceRuntime| {
            if let Some(obscured) = surface_visibility(&event) {
                let mut host = event_host.borrow_mut();
                host.obscured = obscured;
                if !obscured {
                    // Uncover repaints once at the phase the frozen OSD was left on.
                    host.painted = None;
                }
                return Ok(());
            }
            if event.action.action == CLICK_ACTION && event.action.phase == ActionPhase::Release {
                let mut out = stdout().lock();
                let _ = writeln!(out, "{CLICK_LINE}").and_then(|()| out.flush());
            }
            Ok(())
        },
        move |runtime: &mut SurfaceRuntime| {
            tick(runtime, &mut tick_host.borrow_mut(), &frames, &handle)
        },
        move |_runtime: &SurfaceRuntime| !stop_host.borrow().done,
    )
    .map_err(|error| format!("run OSD: {error:?}"))
}

fn tick(
    runtime: &mut SurfaceRuntime,
    host: &mut Host,
    frames: &Rc<RefCell<FrameTimer>>,
    handle: &ReactorHandle,
) -> Result<(), UiBackendError> {
    // A state change repaints once, including under reducedMotion where no frame ever advances.
    let mut changed = false;
    while let Ok(line) = host.rx.try_recv() {
        if line == state_word(OsdState::Hidden) {
            host.osd.hide();
            frames.borrow_mut().hide();
            host.done = true;
            return runtime.hide(host.surface);
        }
        if let Some(scale) = line.strip_prefix(MOTION_PREFIX) {
            // Unparsable scale keeps the full-motion default.
            host.osd.set_motion(scale.parse().unwrap_or(100));
            continue;
        }
        let Some(state) = parse_state(&line) else {
            continue;
        };
        host.osd.show(state);
        changed = true;
        place(runtime, host.surface, state)?;
        runtime.show(host.surface)?;
    }
    // The frame timer is registered only while breathing and uncovered; a motion change or an
    // obscure/uncover event may start or stop it.
    let animating = host.osd.wants_timer() && !host.obscured;
    frames.borrow_mut().set_visible(animating);
    if animating && let Err(error) = arm_timer(handle, frames) {
        frames.borrow_mut().hide();
        return Err(error);
    }
    let pending = frames.borrow_mut().take_pending();
    for _ in 0..pending {
        host.osd.tick();
    }
    let frame: OsdFrame = host.osd.view();
    // While obscured nothing is painted; a state change stays unpainted and uncover repaints it.
    if frame.visible && !host.obscured && (changed || host.painted != Some(frame)) {
        runtime.with_document(host.surface, |doc| osd::paint(&frame, doc))?;
        runtime.mark_full(host.surface)?;
        runtime.redraw_dirty()?;
        host.painted = Some(frame);
    }
    Ok(())
}

/// Listening is centred on the work area; the other states dock at the top centre.
fn place(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    state: OsdState,
) -> Result<(), UiBackendError> {
    let (root_w, root_h) = runtime.root_geometry();
    let x = (root_w as i32 - osd::WIDTH as i32) / 2;
    let y = match state {
        OsdState::Listening => (root_h as i32 - osd::HEIGHT as i32) / 2,
        _ => TOP_MARGIN,
    };
    runtime.move_resize(surface, x, y, osd::WIDTH, osd::HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_words_round_trip_and_hide_is_not_a_show_state() {
        for state in [OsdState::Listening, OsdState::Working, OsdState::Speaking] {
            assert_eq!(parse_state(state_word(state)), Some(state));
        }
        assert_eq!(state_word(OsdState::Hidden), "hide");
        assert_eq!(parse_state("hide"), None);
        assert_eq!(parse_state("bogus"), None);
    }

    #[test]
    fn hidden_osd_registers_no_timer_and_produces_no_wakes() {
        let mut frames = FrameTimer::default();
        assert!(!frames.arm(), "hidden OSD must not register a timer");
        assert_eq!(frames.fire(), FireAction::Stop);
        assert_eq!(frames.take_pending(), 0);
    }

    #[test]
    fn show_before_the_late_fire_can_not_double_arm() {
        let mut frames = FrameTimer::default();
        frames.show();
        assert!(frames.arm());
        frames.hide();
        frames.show();
        assert!(!frames.arm(), "the in-flight one-shot is the sole owner");
        assert_eq!(frames.fire(), FireAction::Rearm);
        assert_eq!(frames.take_pending(), 1);
    }

    #[test]
    fn show_hide_and_reshow_keep_the_frame_cadence_without_stray_wakes() {
        let mut frames = FrameTimer::default();
        frames.show();
        assert!(frames.arm());
        assert!(!frames.arm(), "one registration per show");
        assert_eq!(frames.fire(), FireAction::Rearm);
        assert_eq!(frames.take_pending(), 1);

        frames.hide();
        assert_eq!(frames.take_pending(), 0, "hidden frames are dropped");
        assert_eq!(
            frames.fire(),
            FireAction::Stop,
            "late callback must not re-arm"
        );
        assert_eq!(frames.take_pending(), 0);

        frames.show();
        assert!(frames.arm(), "reshow registers again");
        assert_eq!(frames.fire(), FireAction::Rearm);
        assert_eq!(
            frames.take_pending(),
            1,
            "final visible frame is not missed"
        );
    }
}
