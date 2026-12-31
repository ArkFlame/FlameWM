//! Did a launched application open a window?
//!
//! A single-instance application hands its request to a copy that is already running and exits 0,
//! so a clean exit proves nothing. The count of windows the window manager adopted, plus the
//! activations it honoured for a window already open, is the evidence that the launch reached the
//! user. Both window managers count here; the compositor checks the count on its loop, the X11
//! manager on the thread that waits for the child.
//!
//! Only a window manager process can see that count move. Every other `FlameWM` process that launches
//! applications (the explorer, for one) shares this code, so it must not judge its launches by a
//! count that never changes there. Such a process never calls [`observe_windows`].
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a launch that expects a window may stay windowless after its child exits cleanly.
/// A single-instance hand-off opens its window within moments of the child exiting.
pub const WINDOW_GRACE: Duration = Duration::from_secs(8);

/// The second line of the notification for a launch that opened no window.
pub const WINDOWLESS_DETAIL: &str = "It opened no window. It may already be running on another display or session; close it there and start it again.";

/// Windows adopted by either window manager since the process started.
pub static OPENED_WINDOWS: WindowCount = WindowCount::new();

/// Counts a launch as satisfied by a window that already exists. A single-instance hand-off ends
/// with the running copy's window being activated, not a new window being mapped, so the window
/// manager calls this when it honours an activation request. Waiting launches and the launch badge
/// then treat it like an adopted window.
pub fn note_honoured_activation() {
    OPENED_WINDOWS.note();
}

/// Set once by a window manager at startup; see [`observe_windows`].
static OBSERVED: AtomicBool = AtomicBool::new(false);

/// Marks this process as a window manager, which adopts windows and can therefore judge its own
/// launches by [`OPENED_WINDOWS`]. Each window manager calls this before it launches anything.
pub fn observe_windows() {
    OBSERVED.store(true, Ordering::Release);
}

/// Whether this process adopts windows, so its launches may be judged by [`OPENED_WINDOWS`].
#[must_use]
pub fn observes_windows() -> bool {
    OBSERVED.load(Ordering::Acquire)
}

/// Whether a clean exit that came `elapsed` after its launch may count as a launch that opened no
/// window. A child that ran past [`WINDOW_GRACE`] had its time to open a window, and a window it
/// opened and later closed is not a failed launch, so only a quick clean exit is judged.
#[must_use]
pub fn is_quick_clean_exit(elapsed: Duration) -> bool {
    elapsed < WINDOW_GRACE
}

/// A monotonically increasing count of opened windows, with a bounded wait for the next one.
#[derive(Debug)]
pub struct WindowCount {
    count: Mutex<u64>,
    opened: Condvar,
}

impl WindowCount {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            count: Mutex::new(0),
            opened: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, u64> {
        self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records one adopted window and wakes every launch waiting for one. The lock is held while
    /// notifying, so a waiter that has just checked the count cannot miss this wake-up.
    pub fn note(&self) {
        let mut count = self.lock();
        *count = count.saturating_add(1);
        self.opened.notify_all();
    }

    #[must_use]
    pub fn count(&self) -> u64 {
        *self.lock()
    }

    /// Waits until a window opens after `baseline` was read, or `grace` elapses. Returns whether one
    /// opened. A window that is already there returns at once; nothing polls.
    #[must_use]
    pub fn opened_since(&self, baseline: u64, grace: Duration) -> bool {
        let deadline = Instant::now() + grace;
        let mut count = self.lock();
        while *count <= baseline {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            count = self
                .opened
                .wait_timeout(count, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl Default for WindowCount {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a launch of this entry must open a window to count as started. Terminal entries run a
/// CLI tool inside a terminal and are never judged by a window. `NoDisplay` entries are helpers
/// with no window by design, unless they declare `StartupNotify` (a window-owning GUI app).
#[must_use]
pub fn expects_window(terminal: bool, no_display: bool, startup_notify: Option<bool>) -> bool {
    !terminal && (startup_notify == Some(true) || !no_display)
}

/// Arguments for the freedesktop `Notify` call that reports a launch failure. Each entry is its own
/// argv element, so no shell parses the program name or the detail.
#[must_use]
pub fn failure_notification_args(program: &str, detail: &str) -> Vec<String> {
    notification_args(&format!("Could not start {program}"), detail)
}

/// Arguments for a `dbus-send` call that shows a dialog-error notification with `summary` and
/// `body`. Shared by launch failures and session notices, so both use one argv shape.
#[must_use]
pub fn notification_args(summary: &str, body: &str) -> Vec<String> {
    vec![
        "--session".to_owned(),
        "--dest=org.freedesktop.Notifications".to_owned(),
        "--type=method_call".to_owned(),
        "/org/freedesktop/Notifications".to_owned(),
        "org.freedesktop.Notifications.Notify".to_owned(),
        "string:FlameWM".to_owned(),
        "uint32:0".to_owned(),
        "string:dialog-error".to_owned(),
        format!("string:{summary}"),
        format!("string:{body}"),
        "array:string:".to_owned(),
        "dict:string:variant:".to_owned(),
        "int32:-1".to_owned(),
    ]
}

/// Shows a failed launch through the notification service the shell hosts. The X11 manager uses
/// this; the compositor sends the same arguments through its own signal worker.
pub fn notify_launch_failure(program: &str, detail: &str) {
    send_failure_notice(failure_notification_args(program, detail), program);
}

/// Shows a file the user asked to open that its handler rejected at once. Same dialog as a failed
/// launch, titled with the file name.
pub fn notify_open_failure(target: &str, detail: &str) {
    send_failure_notice(open_failure_args(target, detail), target);
}

/// Arguments for the notice that the file `target` could not be opened. Titled with the file name,
/// never with a path the user did not see.
#[must_use]
pub fn open_failure_args(target: &str, detail: &str) -> Vec<String> {
    notification_args(&format!("Could not open {target}"), detail)
}

fn send_failure_notice(args: Vec<String>, subject: &str) {
    let mut command = std::process::Command::new("dbus-send");
    command.args(args);
    if let Err(error) = crate::spawn_reaped(&mut command) {
        eprintln!("flamewm: failure notice for {subject} not shown: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn launches_that_expect_a_window_are_gui_entries_only() {
        // A GUI entry in the menu expects a window.
        assert!(expects_window(false, false, None));
        assert!(expects_window(false, false, Some(false)));
        // StartupNotify=true declares a window even for a NoDisplay entry.
        assert!(expects_window(false, true, Some(true)));
        // NoDisplay helpers and terminal entries never do, unless they declare StartupNotify.
        assert!(!expects_window(false, true, None));
        assert!(!expects_window(false, true, Some(false)));
        assert!(!expects_window(true, false, None));
        assert!(!expects_window(true, false, Some(true)));
    }

    #[test]
    fn only_a_quick_clean_exit_is_judged_for_a_missing_window() {
        assert!(is_quick_clean_exit(Duration::ZERO));
        assert!(is_quick_clean_exit(
            WINDOW_GRACE.checked_sub(Duration::from_millis(1)).unwrap()
        ));
        // The boundary is a child that ran the full grace: it had its time, so it is not judged.
        assert!(!is_quick_clean_exit(WINDOW_GRACE));
        // A child that ran a long session and then exited 0 is not a failed launch.
        assert!(!is_quick_clean_exit(Duration::from_secs(30)));
    }

    #[test]
    fn a_window_opened_after_the_baseline_satisfies_the_launch() {
        let count = Arc::new(WindowCount::new());
        let baseline = count.count();
        let opener = Arc::clone(&count);
        let thread = std::thread::spawn(move || opener.note());
        assert!(count.opened_since(baseline, Duration::from_secs(5)));
        thread.join().expect("opener thread");
    }

    #[test]
    fn a_window_opened_before_the_baseline_does_not_count() {
        let count = WindowCount::new();
        count.note();
        let baseline = count.count();
        assert!(!count.opened_since(baseline, Duration::from_millis(20)));
    }

    #[test]
    fn no_window_within_the_grace_is_reported_as_none() {
        let count = WindowCount::new();
        let baseline = count.count();
        let started = Instant::now();
        assert!(!count.opened_since(baseline, Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn open_failure_notice_names_the_file_and_the_exit() {
        let args = open_failure_args("report.odt", "It exited with status 1.");
        assert!(args.contains(&"string:Could not open report.odt".to_owned()));
        assert!(args.contains(&"string:It exited with status 1.".to_owned()));
        // A file name with spaces stays inside one summary argument, never split across argv elements.
        let spaced = open_failure_args("my notes.txt", "It was stopped by a signal.");
        assert!(spaced.contains(&"string:Could not open my notes.txt".to_owned()));
        assert!(args.contains(&"string:dialog-error".to_owned()));
    }

    #[test]
    fn notification_names_the_program_and_says_it_may_run_elsewhere() {
        let args = failure_notification_args("helium", WINDOWLESS_DETAIL);
        assert!(args.contains(&"string:Could not start helium".to_owned()));
        assert!(
            args.iter()
                .any(|arg| arg.contains("already be running on another display"))
        );
    }
}
