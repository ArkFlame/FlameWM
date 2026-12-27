//! image/png clipboard hand-off. Ownership lives in `flamewm-clipboard`; this module only
//! reads the saved file and runs the short-lived helper process that holds the selection.

use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use rustix::time::Timespec;
use x11rb::NONE;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEvent};
use x11rb::protocol::xproto::{Atom, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

const READY_TIMEOUT: Duration = Duration::from_millis(500);
/// Poll cap used when nothing in the wait can wake the poll for the state being
/// sampled: without a pidfd the child's exit is sampled on this tick, and without
/// `XFixes` no selection-ownership event is subscribed, so a claim can only be found
/// by re-reading the owner on this tick.
const NO_PIDFD_TICK: Duration = Duration::from_millis(10);
const EXITED: &str = "clipboard owner exited before claiming selection";
const NOT_READY: &str = "clipboard owner did not become ready";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn atom<C: Connection>(conn: &C, name: &[u8]) -> Result<Atom, String> {
    conn.intern_atom(false, name)
        .map_err(err)?
        .reply()
        .map(|a| a.atom)
        .map_err(err)
}

/// `path` is read once and then no longer needed, so clipboard ownership is
/// independent of subsequent screenshot file deletion or replacement. Blocks until
/// another client takes CLIPBOARD.
pub fn serve(path: &Path, temporary: bool) -> Result<(), String> {
    // The temporary copy is removed even when the read fails: no later step would remove it.
    let read = std::fs::read(path);
    if temporary {
        let _ = std::fs::remove_file(path);
    }
    flamewm_clipboard::serve_png_owned(None, read.map_err(err)?)
}

#[derive(Debug, PartialEq, Eq)]
enum Readiness {
    /// A new owner holds the selection: the helper is ready.
    Ready,
    /// The helper exited without being replaced: report the original error.
    Exited,
    /// Nothing yet: keep waiting until the deadline.
    Pending,
}

/// A non-cleared owner different from the one we saw before spawning is taken as the
/// helper. That identification is a heuristic, and its false-Ready bound is narrow but
/// real: a third party claiming CLIPBOARD after `previous` was captured (in
/// `spawn_owner`, before subscribing and spawning) and before the helper's own claim
/// also satisfies this predicate. Two facts keep that window benign in practice:
///
/// * apart from the claimed-then-replaced case noted below, `readiness` returns
///   `Ready` on an iteration where `try_wait` sampled the helper still running, so
///   the third-party owner must coexist with a live helper that has not claimed yet;
///   and
/// * the helper claims unconditionally once ready (`set_selection_owner` in
///   `flamewm-clipboard`, after verifying it retained ownership) and then serves
///   until replaced, so its imminent claim overwrites the third party and the final
///   clipboard content is still the screenshot.
///
/// The residual false-Ready is therefore: helper alive at the `try_wait` sample, then
/// exits before its claim completes (e.g. file read or X setup fails in the helper).
/// Nobody then serves the screenshot; the selection stays with the third party while
/// the caller was told `Ok`. No cheaper discriminator exists with the owner `Window`
/// alone — the helper's pid does not map to its generated window through X11, a
/// third-party owner is just as stable across repeated checks as the helper, and
/// probing the owner's `TARGETS` is neither sound (a third party may also offer
/// `image/png`) nor cheap. The symmetric ambiguity is intentional in `readiness`:
/// `Ready` beats `Exited`, because a helper that claimed and was then replaced also
/// exits with a non-`previous` owner in place, and that hand-off genuinely succeeded;
/// owner-plus-exit cannot separate it from died-before-claim.
fn ready_owner(owner: Window, previous: Window) -> bool {
    owner != NONE && owner != previous
}

fn readiness(owner: Option<Window>, previous: Window, child_exited: bool) -> Readiness {
    if owner.is_some_and(|owner| ready_owner(owner, previous)) {
        Readiness::Ready
    } else if child_exited {
        Readiness::Exited
    } else {
        Readiness::Pending
    }
}

/// `XFixes` `SelectionNotify` names the new owner. Only a real ownership change counts; a clear
/// or a client/window close carries no owner and must not be mistaken for readiness.
fn owner_change(event: &Event, selection: Atom) -> Option<Window> {
    match event {
        Event::XfixesSelectionNotify(note)
            if note.selection == selection
                && note.subtype == SelectionEvent::SET_SELECTION_OWNER =>
        {
            Some(note.owner)
        }
        _ => None,
    }
}

fn deadline_remaining(deadline: Instant) -> Result<Duration, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NOT_READY.into());
    }
    Ok(remaining)
}

/// Blocks on the X socket and the child's pidfd instead of sleeping and re-polling the
/// owner. The pidfd wakes us at once when the helper exits; the caller caps the wait
/// when neither the pidfd nor an `XFixes` event can wake us for the sampled state.
fn wait_fds(
    conn: &RustConnection,
    pidfd: Option<&OwnedFd>,
    timeout: Duration,
) -> Result<(), String> {
    let timeout = Timespec::try_from(timeout).map_err(err)?;
    let mut fds = vec![PollFd::new(conn.stream(), PollFlags::IN)];
    if let Some(fd) = pidfd {
        fds.push(PollFd::new(fd, PollFlags::IN));
    }
    match poll(&mut fds, Some(&timeout)) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => Ok(()),
        Err(error) => Err(err(error)),
    }
}

/// Event-driven wait. With `XFixes` the only roundtrips are the one initial owner read and
/// the one-time watch setup; every later wake comes from a selection-change event or the
/// child's pidfd. Without `XFixes` nothing is subscribed (no `XFixes` input, and no core
/// root event mask is selected), so no ownership event can wake this connection: the
/// fd wait is capped at `NO_PIDFD_TICK` and each wake re-reads the owner, bounding
/// claim detection to one tick instead of letting a present pidfd (which only reports
/// the child's death) hold the wait open for the full remaining timeout.
fn wait_ready(
    conn: &RustConnection,
    selection: Atom,
    previous: Window,
    child: &mut Child,
    deadline: Instant,
    xfixes: bool,
) -> Result<(), String> {
    let pidfd =
        Pid::from_raw(child.id() as i32).and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok());
    loop {
        let mut owner = None;
        if xfixes {
            while let Some(event) = conn.poll_for_event().map_err(err)? {
                if let Some(change) = owner_change(&event, selection)
                    && ready_owner(change, previous)
                {
                    owner = Some(change);
                    break;
                }
            }
        } else {
            owner = Some(
                conn.get_selection_owner(selection)
                    .map_err(err)?
                    .reply()
                    .map_err(err)?
                    .owner,
            );
        }
        let exited = child.try_wait().map_err(err)?.is_some();
        match readiness(owner, previous, exited) {
            Readiness::Ready => return Ok(()),
            Readiness::Exited => return Err(EXITED.into()),
            Readiness::Pending => {}
        }
        let remaining = deadline_remaining(deadline)?;
        // A full-length wait is sound only when both wakes exist: an XFixes event for
        // a claim and the pidfd for the child's death. In the fallback the pidfd
        // alone cannot report a claim, so cap the wait even when it is present.
        let timeout = if xfixes && pidfd.is_some() {
            remaining
        } else {
            remaining.min(NO_PIDFD_TICK)
        };
        wait_fds(conn, pidfd.as_ref(), timeout)?;
    }
}

/// Makes clipboard persistence optional: no resident process unless --copy is requested.
pub fn spawn_owner(path: &Path, temporary: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(err)?;
    let (conn, screen) = x11rb::connect(None).map_err(err)?;
    let selection = atom(&conn, b"CLIPBOARD")?;
    let previous = conn
        .get_selection_owner(selection)
        .map_err(err)?
        .reply()
        .map_err(err)?
        .owner;

    // Subscribe before spawning: a fast helper must not emit its ownership change before
    // the watch exists. If XFixes is missing or refuses the request, use the X11 fallback.
    let xfixes = conn
        .xfixes_query_version(5, 0)
        .map_err(err)?
        .reply()
        .is_ok()
        && conn
            .xfixes_select_selection_input(
                conn.setup().roots[screen].root,
                selection,
                x11rb::protocol::xfixes::SelectionEventMask::SET_SELECTION_OWNER,
            )
            .map_err(err)?
            .check()
            .is_ok();
    conn.flush().map_err(err)?;

    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--serve-clipboard").arg(path);
    if temporary {
        cmd.arg("--temporary-clipboard");
    }
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(err)?;
    let mut result = wait_ready(
        &conn,
        selection,
        previous,
        &mut child,
        Instant::now() + READY_TIMEOUT,
        xfixes,
    );
    if result.is_err() && matches!(child.try_wait(), Ok(None)) {
        // The parent abandons this copy on error (its caller propagates), so a helper
        // that is still running must not outlive the failure and claim the selection
        // late. An already-exited helper was reaped by `try_wait` inside `wait_ready`:
        // signalling its (possibly recycled) pid would be wrong, so only a child
        // confirmed still running here reaches the kill below.
        //
        // Grace recheck before killing: the helper may have claimed CLIPBOARD after
        // `wait_ready`'s last readiness check but before this cleanup, in which case
        // killing it would undo a copy the selection briefly served while the caller
        // was already told it failed. One authoritative owner read (not the queued
        // XFixes events) reuses `wait_ready`'s own `ready_owner` heuristic — any new
        // non-NONE owner counts, helper or racing third party, exactly as on the
        // success path — and a hit converts the result to `Ok` and detaches below.
        // This only narrows the race to the interval between this reply and the kill
        // syscall; a claim landing inside that interval is still killed, matching
        // the reported error. A failed recheck falls through to the kill.
        let claimed = if let Ok(cookie) = conn.get_selection_owner(selection)
            && let Ok(reply) = cookie.reply()
        {
            ready_owner(reply.owner, previous)
        } else {
            false
        };
        if claimed {
            result = Ok(());
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    // On success the child is deliberately detached: by dropping the handle without
    // killing, the surviving owner keeps serving the selection after this short-lived
    // parent exits and the helper is reparented.
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xfixes::{SELECTION_NOTIFY_EVENT, SelectionNotifyEvent};

    fn note(selection: Atom, owner: Window, subtype: SelectionEvent) -> Event {
        Event::XfixesSelectionNotify(SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            subtype,
            sequence: 0,
            window: 1,
            owner,
            selection,
            timestamp: 0,
            selection_timestamp: 0,
        })
    }

    #[test]
    fn new_owner_is_ready() {
        // Owner present: a fresh window taking CLIPBOARD satisfies the wait.
        let event = note(7, 42, SelectionEvent::SET_SELECTION_OWNER);
        assert_eq!(
            owner_change(&event, 7),
            Some(42),
            "XFixes SelectionNotify must name the new owner"
        );
        assert_eq!(
            readiness(Some(42), 9, false),
            Readiness::Ready,
            "a live helper that claimed the selection is ready"
        );
    }

    #[test]
    fn absent_old_and_unrelated_owners_are_not_ready() {
        // Owner absent: an explicit clear, the previous owner and a different selection
        // must all leave the wait pending.
        for owner in [NONE, 9] {
            let event = note(7, owner, SelectionEvent::SET_SELECTION_OWNER);
            assert_eq!(
                readiness(owner_change(&event, 7), 9, false),
                Readiness::Pending
            );
        }
        assert_eq!(
            owner_change(&note(8, 42, SelectionEvent::SET_SELECTION_OWNER), 7),
            None
        );
        assert_eq!(
            owner_change(&note(7, 42, SelectionEvent::SELECTION_CLIENT_CLOSE), 7),
            None,
            "a client close is not an ownership change"
        );
    }

    #[test]
    fn child_exit_and_deadline_have_final_errors() {
        assert_eq!(readiness(None, 9, true), Readiness::Exited);
        assert_eq!(readiness(Some(42), 9, true), Readiness::Ready);
        assert_eq!(
            deadline_remaining(Instant::now()).unwrap_err(),
            NOT_READY,
            "expired wait reports the original final error"
        );
        assert!(
            deadline_remaining(Instant::now() + Duration::from_secs(1)).unwrap() > Duration::ZERO
        );
    }
}
