//! Stops the applications `FlameWM` launched when the user logs out.
//!
//! Every launch leads its own process group, so the group id is the one handle that reaches the
//! whole tree the app started, including helpers and forked background processes. Groups are
//! addressed by id, never by name, and only a deliberate logout calls [`stop_launched_apps`]; a
//! compositor crash or restart leaves the apps running.
//!
//! Shape follows Plasma's `ksmserver` (`logout.cpp`): wait for clients to quit, then kill what is
//! left. Plasma waits `clientShutdownTimeoutSecs` (default 15 s); the grace here is longer so a
//! browser or editor can flush its state before anything is killed.
//!
//! This module only sends `SIGTERM` to the groups. It does not ask windows to close
//! (`xdg_toplevel.close` or `WM_DELETE_WINDOW`), so an app with no `SIGTERM` handler gets no chance
//! to prompt to save. The compositor sends those close requests and waits for the windows to go
//! first (see [`crate::session_exit`]); only then does it call [`stop_launched_apps`].
//!
//! Known gap: a process that calls `setsid()` leaves its group and is not reached here.
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

/// Time launched applications get to exit after `SIGTERM` before their groups are `SIGKILL`ed.
/// Must outlast Plasma's 15 s client timeout, as the module doc promises; a shorter grace kills apps
/// mid-save.
pub const LOGOUT_GRACE: Duration = Duration::from_secs(20);
const _: () = assert!(LOGOUT_GRACE.as_secs() > 15);
/// How often the stop checks whether the groups have emptied. Bounded by [`LOGOUT_GRACE`].
const POLL: Duration = Duration::from_millis(50);

/// Process groups `FlameWM` launched and that may still have members.
static GROUPS: Mutex<Vec<Pid>> = Mutex::new(Vec::new());

fn groups() -> MutexGuard<'static, Vec<Pid>> {
    GROUPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Spawns `command` as the leader of a new process group, resets its priority to default, and
/// tracks that group for logout.
pub fn spawn_in_own_group(command: &mut Command) -> std::io::Result<Child> {
    command.process_group(0);
    // The X11 WM runs boosted (nice and OOM shield), and children inherit both: reset them here so
    // every launched program starts at default priority, as the Wayland compositor already does.
    let child = flamewm_integrations_linux::realtime::spawn_user_program(command)?;
    track_group(child.id());
    Ok(child)
}

/// As [`spawn_in_own_group`], but leaves the priority reset to the caller. For a caller that already
/// queues the reset elsewhere, so the `/proc` writes do not run on the spawning thread.
pub fn spawn_in_own_group_unreset(command: &mut Command) -> std::io::Result<Child> {
    command.process_group(0);
    let child = command.spawn()?;
    track_group(child.id());
    Ok(child)
}

/// Records the group led by `pid`. Groups with no members left are dropped first, so the list
/// tracks only live groups and does not grow over a long session.
fn track_group(pid: u32) {
    let Some(group) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return;
    };
    let mut groups = groups();
    groups.retain(|live| test_kill_process_group(*live).is_ok());
    if !groups.contains(&group) {
        groups.push(group);
    }
}

/// Stops every tracked application group: `SIGTERM`, then up to [`LOGOUT_GRACE`] for them to exit,
/// then `SIGKILL` for any group still alive. Call only on a deliberate logout.
pub fn stop_launched_apps() {
    let tracked = std::mem::take(&mut *groups());
    stop_groups(tracked, LOGOUT_GRACE);
}

/// Runs [`stop_launched_apps`] on a worker thread, so a loop that calls this keeps serving while the
/// applications take up to [`LOGOUT_GRACE`] to exit. The receiver yields once the groups are stopped.
/// If the worker panics its sender is dropped, which also ends a wait on the receiver. Fails only
/// when the thread cannot start; the caller then stops the groups itself.
pub fn stop_launched_apps_in_background() -> io::Result<Receiver<()>> {
    run_in_background(stop_launched_apps)
}

/// Runs `work` on a named worker thread and returns a receiver that yields once it has returned.
fn run_in_background(work: impl FnOnce() + Send + 'static) -> io::Result<Receiver<()>> {
    let (done, finished) = mpsc::channel();
    std::thread::Builder::new()
        .name("flamewm-logout-apps".into())
        .spawn(move || {
            work();
            let _ = done.send(());
        })
        .map(|_worker| finished)
}

fn stop_groups(tracked: Vec<Pid>, grace: Duration) {
    let mut pending: Vec<Pid> = tracked
        .into_iter()
        .filter(|group| kill_process_group(*group, Signal::TERM).is_ok())
        .collect();
    let deadline = Instant::now() + grace;
    loop {
        pending.retain(|group| test_kill_process_group(*group).is_ok());
        if pending.is_empty() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POLL);
    }
    for group in pending {
        eprintln!(
            "flamewm: application group {} ignored SIGTERM; killing it",
            group.as_raw_nonzero()
        );
        let _ = kill_process_group(group, Signal::KILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spawns a shell script as its own group and reaps it on a thread, the way the launcher does.
    /// Returns the group id; the reaper keeps zombies from making the group look alive.
    fn spawn_app(script: &str) -> Pid {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let child = spawn_in_own_group(&mut command).expect("spawn fake app");
        let group = Pid::from_raw(child.id() as i32).expect("pid");
        std::thread::spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
        group
    }

    fn alive(group: Pid) -> bool {
        test_kill_process_group(group).is_ok()
    }

    #[test]
    fn app_that_handles_sigterm_exits_without_a_kill() {
        // Exits on TERM, so the stop returns well before the grace expires.
        let group = spawn_app("trap 'exit 0' TERM; while :; do sleep 0.05; done");
        let started = Instant::now();
        stop_groups(vec![group], Duration::from_secs(10));
        assert!(!alive(group));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn helper_in_the_same_group_is_stopped_with_its_leader() {
        // The background `sleep` shares the group; TERM to the group must reach it too.
        let group = spawn_app("sleep 100 & wait");
        std::thread::sleep(Duration::from_millis(100));
        stop_groups(vec![group], Duration::from_secs(10));
        assert!(!alive(group));
    }

    #[test]
    fn app_that_ignores_sigterm_is_killed_after_the_grace() {
        let group = spawn_app("trap '' TERM; while :; do sleep 0.05; done");
        // Give the shell time to install its trap before TERM arrives.
        std::thread::sleep(Duration::from_millis(200));
        let started = Instant::now();
        stop_groups(vec![group], Duration::from_millis(400));
        assert!(started.elapsed() >= Duration::from_millis(400));
        // SIGKILL is asynchronous; the group drains within a moment.
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(group) && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        assert!(!alive(group));
    }

    #[test]
    fn background_stop_reports_only_after_the_work_has_returned() {
        let (release, released) = mpsc::channel::<()>();
        let finished = run_in_background(move || {
            let _ = released.recv();
        })
        .expect("worker thread");
        // The work is still blocked on `released`, so the caller sees no completion yet.
        assert!(finished.try_recv().is_err());
        release.send(()).expect("release the worker");
        assert_eq!(finished.recv_timeout(Duration::from_secs(5)), Ok(()));
    }

    #[test]
    fn a_panicking_background_stop_still_ends_the_wait() {
        let finished = run_in_background(|| panic!("worker failed")).expect("worker thread");
        assert!(finished.recv_timeout(Duration::from_secs(5)).is_err());
    }

    #[test]
    fn groups_that_are_already_gone_are_ignored() {
        let group = spawn_app("exit 0");
        std::thread::sleep(Duration::from_millis(300));
        stop_groups(vec![group], Duration::from_millis(100));
        assert!(!alive(group));
    }
}
