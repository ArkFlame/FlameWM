//! Answers one polkit prompt. A dialog `Submission` starts `polkit-agent-helper-1`, its pipe is
//! registered on the reactor, the helper's single password prompt is answered from the submission,
//! and the helper's result is reported through `settle`. The shell's `settle` finishes the pending
//! `BeginAuthentication` call and dismisses the dialog entry.
//!
//! After the password is written, a timer kills the helper if it has not finished within
//! `HELPER_ANSWER_TIMEOUT`. Its output then closes and the conversation settles as `Failed`.

use std::cell::{Cell, RefCell};
use std::io;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use flamewm_integrations_linux::polkit_agent::{AuthOutcome, PolkitAgent, PolkitEvent};
use flamewm_integrations_linux::polkit_helper::{
    drive, spawn_helper, start_helper, user_name_for_uid, HelperConversation, HelperStart,
    HelperStep, PendingSocketHelper,
};
use flamewm_reactor::child_pipe::KillHandle;
use flamewm_reactor::{ChildPipe, FdAction, ReactorHandle};

use crate::polkit_dialog::{PolkitDialog, Submission};

/// Time the helper gets after the password is written before it is killed and the answer fails.
pub const HELPER_ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest a helper conversation may run from its start to its result. A helper that never prompts,
/// or stalls after the password, is cut off here so the dialog cannot hang on it.
pub const HELPER_CONVERSATION_LIMIT: Duration = Duration::from_secs(120);

/// One helper conversation's shared lifecycle. The pipe callback advances it; the answer and
/// conversation timers and the external cancel read it. `finished` is the single stale-kill
/// guard: it is set before the helper is reaped, so a late timer or cancel never signals a pid
/// that may already belong to another process. `kill` is empty while a socket connect is still
/// waiting on the helper's backlog: there is no process to signal yet.
struct ActiveAuth {
    cookie: String,
    kill: RefCell<Option<KillHandle>>,
    finished: Cell<bool>,
}

impl ActiveAuth {
    /// Stops the helper only while it is still running. A settled conversation has already been
    /// (or is being) reaped, so its pid must not be signalled again.
    fn kill_if_running(&self) {
        if !self.finished.get() {
            self.stop();
        }
    }

    /// Signals the helper if it is connected. Callers own the `finished` guard.
    fn stop(&self) {
        if let Some(kill) = self.kill.borrow().as_ref() {
            let _ = kill.kill();
        }
    }
}

/// Where a settled outcome goes. Shared by the pipe callback and the connect retry timer, which
/// both settle the same conversation, so each needs its own handle.
type Settle = Rc<RefCell<Box<dyn FnMut(&str, AuthOutcome)>>>;

/// Everything a conversation needs once its helper is connected.
struct Job {
    submission: Submission,
    answer_timeout: Duration,
    conversation_limit: Duration,
    settle: Settle,
}

/// A socket connect the backlog refused. The reactor timer owns it until it connects, fails, or
/// the prompt is cancelled.
struct Waiting {
    helper: PendingSocketHelper,
    auth: Rc<ActiveAuth>,
    job: Job,
}

std::thread_local! {
    static ACTIVE_AUTH: RefCell<Option<Rc<ActiveAuth>>> = const { RefCell::new(None) };
}

fn cancelled(cookie: &str) -> bool {
    ACTIVE_AUTH.with(|active| {
        active
            .borrow()
            .as_ref()
            .is_none_or(|auth| auth.cookie != cookie)
    })
}

fn clear_active(cookie: &str) {
    ACTIVE_AUTH.with(|active| {
        let mut active = active.borrow_mut();
        if active.as_ref().is_some_and(|auth| auth.cookie == cookie) {
            *active = None;
        }
    });
}

/// Kills and reaps the running helper for `cookie`, if that cookie is the one being answered.
/// Shared by the UI cancel and the bus dismiss (`PolkitDialog::remove`), so every way a prompt
/// leaves the dialog stops its helper.
pub(crate) fn cancel_running(cookie: &str) {
    // Take the conversation out first: `cancelled` then reports true, so the pipe callback cannot
    // settle it a second time. Timers keep their own `Rc` and see the same `finished` guard.
    let active = ACTIVE_AUTH.with(|active| {
        let mut active = active.borrow_mut();
        if active.as_ref().is_some_and(|auth| auth.cookie == cookie) {
            active.take()
        } else {
            None
        }
    });
    if let Some(auth) = active {
        auth.finished.set(true);
        auth.stop();
    }
}

/// Starts the real helper for `submission` and answers it on the reactor.
///
/// # Errors
/// Returns `InvalidInput` when the identity has no uid, `NotFound` when the uid has no account
/// or the helper is not installed, or the spawn and registration error.
pub fn start(
    reactor: &ReactorHandle,
    agent: Rc<RefCell<PolkitAgent>>,
    dialog: Rc<RefCell<PolkitDialog>>,
    submission: Submission,
) -> io::Result<()> {
    let uid = submission
        .uid
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "identity has no uid"))?;
    let user = user_name_for_uid(uid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no account for identity uid"))?;
    // The transport (setuid helper or agent socket) is chosen when the helper starts.
    start_with_spawn(
        reactor,
        submission,
        HELPER_ANSWER_TIMEOUT,
        HELPER_CONVERSATION_LIMIT,
        move |cookie, outcome| finish_and_dismiss(&agent, &dialog, cookie, outcome),
        move |cookie| start_helper(&user, cookie),
    )
}

pub fn finish_and_dismiss(
    agent: &Rc<RefCell<PolkitAgent>>,
    dialog: &Rc<RefCell<PolkitDialog>>,
    cookie: &str,
    outcome: AuthOutcome,
) {
    if let Err(error) = agent.borrow_mut().finish(cookie, outcome) {
        flamewm_api::diag_eprintln!("flamewm-shell: polkit reply failed: {error}");
    }
    dialog
        .borrow_mut()
        .apply(PolkitEvent::Dismiss(cookie.to_owned()));
}

/// Runs `command` (the helper, or a test double) for `user` and answers its prompt with the
/// submitted password. `settle` gets the cookie and the outcome exactly once. If the helper is
/// still running `answer_timeout` after the password is written, it is killed and settles `Failed`.
/// The whole conversation is also bounded by [`HELPER_CONVERSATION_LIMIT`].
///
/// # Errors
/// Returns the spawn or registration error. Errors after registration are reported as `Failed`.
pub fn start_with<F>(
    reactor: &ReactorHandle,
    command: Command,
    user: &str,
    submission: Submission,
    answer_timeout: Duration,
    settle: F,
) -> io::Result<()>
where
    F: FnMut(&str, AuthOutcome) + 'static,
{
    let user = user.to_owned();
    start_with_spawn(
        reactor,
        submission,
        answer_timeout,
        HELPER_CONVERSATION_LIMIT,
        settle,
        move |cookie| spawn_helper(command, &user, cookie).map(HelperStart::Ready),
    )
}

/// [`start_with`] with the helper supplied by `spawn`, which receives the submitted cookie, so the
/// transport is whatever `spawn` builds. `conversation_limit` bounds the whole conversation from
/// the connect: at the limit a still-pending helper is killed through its [`KillHandle`] and
/// settles `Failed`. A socket connect that the backlog refuses is retried from a reactor timer, so
/// the caller never sleeps; a connect that never lands settles `Failed` at its own deadline.
///
/// # Errors
/// Returns the spawn error, or the registration error when the first arming fails. Errors that
/// happen later, on a retry, are reported as `Failed`.
pub fn start_with_spawn<F, S>(
    reactor: &ReactorHandle,
    submission: Submission,
    answer_timeout: Duration,
    conversation_limit: Duration,
    settle: F,
    spawn: S,
) -> io::Result<()>
where
    F: FnMut(&str, AuthOutcome) + 'static,
    S: FnOnce(&str) -> io::Result<HelperStart>,
{
    let cookie = submission.cookie.clone();
    let helper = spawn(&cookie)?;
    let job = Job {
        submission,
        answer_timeout,
        conversation_limit,
        settle: Rc::new(RefCell::new(
            Box::new(settle) as Box<dyn FnMut(&str, AuthOutcome)>
        )),
    };
    // One owner for the helper's lifecycle: kill handle, stale-kill guard and cookie. It is the
    // active conversation from here, so a cancel reaches it even while a socket connect waits.
    let auth = Rc::new(ActiveAuth {
        cookie,
        kill: RefCell::new(None),
        finished: Cell::new(false),
    });
    ACTIVE_AUTH.with(|active| {
        *active.borrow_mut() = Some(Rc::clone(&auth));
    });
    let armed = match helper {
        HelperStart::Ready(pipe) => attach(reactor, pipe, &auth, job),
        HelperStart::Backlogged(helper) => {
            let delay = helper.delay();
            let waiting = Waiting {
                helper,
                auth: Rc::clone(&auth),
                job,
            };
            retry_later(reactor, waiting, delay)
        }
    };
    if armed.is_err() {
        clear_active(&auth.cookie);
    }
    armed
}

/// Registers a connected helper's pipe and arms its conversation limit. Consumes the job: from
/// here the pipe callback settles the conversation.
///
/// # Errors
/// Returns the kill-handle, timer or registration error. The helper is stopped and reaped first.
fn attach(
    reactor: &ReactorHandle,
    pipe: ChildPipe,
    auth: &Rc<ActiveAuth>,
    job: Job,
) -> io::Result<()> {
    *auth.kill.borrow_mut() = Some(pipe.kill_handle()?);
    let Job {
        submission,
        answer_timeout,
        conversation_limit,
        settle,
    } = job;
    let limit_auth = Rc::clone(auth);
    if let Err(error) = reactor
        .register_timer(conversation_limit, move || limit_auth.kill_if_running())
        .map(|_| ())
    {
        // The timer never armed, so this path still owns the helper: stop it, guard its pid, then
        // reap without waiting before reporting the failure.
        let mut pipe = pipe;
        let _ = pipe.kill();
        auth.finished.set(true);
        let _ = pipe.try_reap();
        return Err(io::Error::other(format!(
            "arm polkit conversation limit: {error}"
        )));
    }
    let mut pending = Some(submission);
    let mut conversation = HelperConversation::default();
    let handle = reactor.clone();
    let callback_auth = Rc::clone(auth);
    reactor
        .register_child_pipe_recoverable(pipe, move |_fd, pipe: &mut ChildPipe, _| {
            let step = match drive(pipe, &mut conversation) {
                Ok(step) => step,
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: polkit helper read failed: {error}"
                    );
                    finish_helper(pipe, &callback_auth, AuthOutcome::Failed, true, &settle);
                    return FdAction::Remove;
                }
            };
            match step {
                HelperStep::Idle => FdAction::Continue,
                HelperStep::NeedsPassword => {
                    // The submission is dropped after the write, which wipes its buffer.
                    let answered = pending.take().is_some_and(|submission| {
                        std::str::from_utf8(submission.password_bytes())
                            .is_ok_and(|text| pipe.write_line(text).is_ok())
                    });
                    if !answered {
                        finish_helper(pipe, &callback_auth, AuthOutcome::Failed, true, &settle);
                        return FdAction::Remove;
                    }
                    conversation.answered();
                    let timer_auth = Rc::clone(&callback_auth);
                    let armed = handle.register_timer(answer_timeout, move || {
                        // Only a helper still pending is killed; a finished one may have been
                        // reaped, and its pid could then belong to another process.
                        timer_auth.kill_if_running();
                    });
                    if armed.is_err() {
                        finish_helper(pipe, &callback_auth, AuthOutcome::Failed, true, &settle);
                        return FdAction::Remove;
                    }
                    FdAction::Continue
                }
                HelperStep::Done(outcome) => {
                    finish_helper(pipe, &callback_auth, outcome, false, &settle);
                    FdAction::Remove
                }
            }
        })
        .map(|_| ())
        .map_err(|(mut pipe, error)| {
            // Registration does not reap the helper: stop it, guard its pid, then reap without
            // waiting before reporting the failure.
            let _ = pipe.kill();
            auth.finished.set(true);
            let _ = pipe.try_reap();
            io::Error::other(format!("register polkit helper: {error}"))
        })?;
    Ok(())
}

/// Arms one reactor timer that makes the next connect attempt for `waiting`. When the attempt
/// connects, the conversation is attached; when it is refused again, the timer re-arms with the
/// backoff delay; when it fails or the prompt was cancelled, the timer stops.
///
/// # Errors
/// Returns the timer registration error. Later failures settle `Failed` instead.
fn retry_later(reactor: &ReactorHandle, waiting: Waiting, delay: Duration) -> io::Result<()> {
    let handle = reactor.clone();
    let slot = Cell::new(Some(waiting));
    reactor
        .register_timer(delay, move || {
            let Some(Waiting { helper, auth, job }) = slot.take() else {
                return;
            };
            // A cancel already reported its outcome and took the active slot; stay silent.
            if cancelled(&auth.cookie) {
                return;
            }
            let settle = Rc::clone(&job.settle);
            match helper.retry() {
                Ok(HelperStart::Ready(pipe)) => {
                    if let Err(error) = attach(&handle, pipe, &auth, job) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: polkit helper attach failed: {error}"
                        );
                        fail_connecting(&auth, &settle);
                    }
                }
                Ok(HelperStart::Backlogged(helper)) => {
                    let delay = helper.delay();
                    let next = Waiting {
                        helper,
                        auth: Rc::clone(&auth),
                        job,
                    };
                    if let Err(error) = retry_later(&handle, next, delay) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: polkit helper retry failed: {error}"
                        );
                        fail_connecting(&auth, &settle);
                    }
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: polkit helper connect failed: {error}"
                    );
                    fail_connecting(&auth, &settle);
                }
            }
        })
        .map(|_| ())
        .map_err(|error| io::Error::other(format!("arm polkit helper retry: {error}")))
}

/// Settles a conversation whose helper never connected, unless it was cancelled meanwhile.
fn fail_connecting(auth: &ActiveAuth, settle: &Settle) {
    auth.finished.set(true);
    if !cancelled(&auth.cookie) {
        clear_active(&auth.cookie);
        settle_with(settle, &auth.cookie, AuthOutcome::Failed);
    }
}

fn settle_with(settle: &Settle, cookie: &str, outcome: AuthOutcome) {
    (*settle.borrow_mut())(cookie, outcome);
}

/// One cleanup path for every terminal branch of a helper conversation: optionally stop the
/// helper, set the stale-kill guard, reap without waiting, and settle once unless the prompt was
/// cancelled or replaced by another.
fn finish_helper(
    pipe: &mut ChildPipe,
    auth: &ActiveAuth,
    outcome: AuthOutcome,
    kill: bool,
    settle: &Settle,
) {
    if kill {
        let _ = pipe.kill();
    }
    // Guard before the reap: after this no timer or cancel may signal the pid.
    auth.finished.set(true);
    // Non-blocking: a helper still running is handed to the reactor's detached reaper on drop.
    let _ = pipe.try_reap();
    if !cancelled(&auth.cookie) {
        clear_active(&auth.cookie);
        settle_with(settle, &auth.cookie, outcome);
    }
}

/// Cancels the active prompt: a running helper is killed and reaped, the pending call gets
/// `Error.Cancelled`, and the next prompt, if any, becomes active. Returns whether a prompt was active.
pub fn cancel_active(agent: &Rc<RefCell<PolkitAgent>>, dialog: &Rc<RefCell<PolkitDialog>>) -> bool {
    cancel_with(dialog, |cookie, outcome| {
        if let Err(error) = agent.borrow_mut().finish(cookie, outcome) {
            flamewm_api::diag_eprintln!("flamewm-shell: polkit cancel reply failed: {error}");
        }
    })
}

/// Cancel without the bus: removes the active prompt, kills a running helper, and reports
/// `Cancelled` through `finish`. Cancel before submit has no helper to kill.
fn cancel_with(
    dialog: &Rc<RefCell<PolkitDialog>>,
    mut finish: impl FnMut(&str, AuthOutcome),
) -> bool {
    let Some(cookie) = dialog.borrow_mut().cancel() else {
        return false;
    };
    cancel_running(&cookie);
    finish(&cookie, AuthOutcome::Cancelled);
    true
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use flamewm_integrations_linux::polkit_agent::{BeginRequest, Identity};
    use flamewm_reactor::Reactor;

    use super::*;

    const FAKE: &str = r#"
read cookie
printf 'PAM_PROMPT_ECHO_OFF Password: \n'
read answer
if [ "$cookie" = "cookie-x" ] && [ "$answer" = "hunter2" ] && [ "$1" = "alice" ]; then
  printf 'PAM_TEXT_INFO ok\nSUCCESS\n'
else
  printf 'PAM_ERROR_MSG wrong\nFAILURE\n'
fi
"#;

    /// Prompts, reads the answer, then hangs. `exec` makes the shell itself the sleeper, so killing
    /// the pid closes the output pipe at once.
    const HANG: &str = r"
read cookie
printf 'PAM_PROMPT_ECHO_OFF Password: \n'
read answer
exec sleep 30
";

    fn dialog_with(cookies: &[&str]) -> Rc<RefCell<PolkitDialog>> {
        let mut dialog = PolkitDialog::default();
        for cookie in cookies {
            dialog.apply(PolkitEvent::Show(request(cookie)));
        }
        Rc::new(RefCell::new(dialog))
    }

    fn request(cookie: &str) -> BeginRequest {
        BeginRequest {
            action_id: "org.example.action".into(),
            message: "Authentication is required".into(),
            icon_name: "dialog-password".into(),
            details: Vec::new(),
            cookie: cookie.into(),
            identities: vec![Identity {
                kind: "unix-user".into(),
                uid: Some(1000),
            }],
        }
    }

    fn submission(typed: &str) -> Submission {
        let dialog = dialog_with(&["cookie-x"]);
        let mut dialog = dialog.borrow_mut();
        dialog.active_mut().expect("active").input(typed);
        dialog.submit().expect("submission")
    }

    /// Runs `script` as the helper with `typed` as the password. Returns what `settle` saw.
    fn run_script(
        script: &str,
        typed: &str,
        answer_timeout: Duration,
    ) -> Vec<(String, AuthOutcome)> {
        let settled = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&settled);
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).arg("sh");
        let mut reactor = Reactor::new().expect("reactor");
        start_with(
            &reactor.handle(),
            command,
            "alice",
            submission(typed),
            answer_timeout,
            move |cookie, outcome| sink.borrow_mut().push((cookie.to_owned(), outcome)),
        )
        .expect("start");
        let deadline = Instant::now() + Duration::from_secs(10);
        while settled.borrow().is_empty() {
            assert!(Instant::now() < deadline, "helper answer timed out");
            reactor
                .dispatch(Some(Duration::from_millis(20)))
                .expect("dispatch");
        }
        settled.take()
    }

    #[test]
    fn right_password_settles_success_once() {
        assert_eq!(
            run_script(FAKE, "hunter2", HELPER_ANSWER_TIMEOUT),
            vec![("cookie-x".to_owned(), AuthOutcome::Success)]
        );
    }

    #[test]
    fn wrong_password_settles_failed_once() {
        assert_eq!(
            run_script(FAKE, "nope", HELPER_ANSWER_TIMEOUT),
            vec![("cookie-x".to_owned(), AuthOutcome::Failed)]
        );
    }

    #[test]
    fn hung_helper_is_killed_and_settles_failed() {
        assert_eq!(
            run_script(HANG, "hunter2", Duration::from_millis(200)),
            vec![("cookie-x".to_owned(), AuthOutcome::Failed)]
        );
    }

    /// Every terminal path reaps its helper exactly once; dialog cancellation never starts one.
    #[test]
    fn terminal_paths_wait_once_except_cancel() {
        use flamewm_reactor::child_pipe::{reset_wait_calls, wait_calls};

        reset_wait_calls();
        assert_eq!(
            run_script(FAKE, "hunter2", HELPER_ANSWER_TIMEOUT),
            vec![("cookie-x".to_owned(), AuthOutcome::Success)]
        );
        // The reap never sleeps on the loop: a child not yet exited is left to the detached reaper.
        assert!(wait_calls() <= 1, "success must reap at most once");

        reset_wait_calls();
        assert_eq!(
            run_script(HANG, "hunter2", Duration::from_millis(200)),
            vec![("cookie-x".to_owned(), AuthOutcome::Failed)]
        );
        assert!(wait_calls() <= 1, "timeout kill must reap at most once");

        reset_wait_calls();
        assert!(cancel_with(&dialog_with(&["a"]), |_, _| {}));
        assert_eq!(wait_calls(), 0, "cancel without a helper must not wait");
    }

    #[test]
    fn cancel_reaches_finish_with_cancelled_and_promotes_next() {
        let dialog = dialog_with(&["a", "b"]);
        let mut seen = Vec::new();
        assert!(cancel_with(&dialog, |cookie, outcome| seen
            .push((cookie.to_owned(), outcome))));
        assert_eq!(seen, vec![("a".to_owned(), AuthOutcome::Cancelled)]);
        assert_eq!(dialog.borrow().active().expect("next").cookie, "b");
    }

    /// A cancel after submit kills the running helper, reaps it without waiting for the answer
    /// timeout, and never lets the helper settle or dismiss a second time.
    #[test]
    fn cancel_after_submit_reaps_helper_and_settles_only_cancelled() {
        use flamewm_reactor::child_pipe::{reset_wait_calls, wait_calls};

        let dialog = dialog_with(&["cookie-x", "cookie-y"]);
        dialog
            .borrow_mut()
            .active_mut()
            .expect("active")
            .input("hunter2");
        let submission = dialog.borrow_mut().submit().expect("submission");
        let settled = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&settled);
        let mut command = Command::new("sh");
        command.arg("-c").arg(HANG).arg("sh");
        let mut reactor = Reactor::new().expect("reactor");
        reset_wait_calls();
        start_with(
            &reactor.handle(),
            command,
            "alice",
            submission,
            Duration::from_secs(30),
            move |cookie, outcome| sink.borrow_mut().push((cookie.to_owned(), outcome)),
        )
        .expect("start");
        reactor
            .dispatch(Some(Duration::from_millis(50)))
            .expect("dispatch");

        let mut seen = Vec::new();
        assert!(cancel_with(&dialog, |cookie, outcome| seen
            .push((cookie.to_owned(), outcome))));
        assert_eq!(seen, vec![("cookie-x".to_owned(), AuthOutcome::Cancelled)]);

        // The kill reaches the helper; its pipe closes and the loop reaps or hands it off without
        // blocking. The helper must not settle a second time.
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            reactor
                .dispatch(Some(Duration::from_millis(20)))
                .expect("dispatch");
        }
        assert!(wait_calls() <= 1, "cancelled helper reaped at most once");
        assert!(settled.borrow().is_empty(), "no second settle after cancel");
        assert_eq!(dialog.borrow().active().expect("next").cookie, "cookie-y");
    }

    /// A bus-side dismiss (`CancelAuthentication` after submit) must reap the running helper the
    /// same way the UI cancel does, and must not let the helper settle the cookie afterwards.
    #[test]
    fn bus_dismiss_after_submit_reaps_helper_and_never_settles() {
        use flamewm_reactor::child_pipe::{reset_wait_calls, wait_calls};

        let dialog = dialog_with(&["cookie-x", "cookie-y"]);
        dialog
            .borrow_mut()
            .active_mut()
            .expect("active")
            .input("hunter2");
        let submission = dialog.borrow_mut().submit().expect("submission");
        let settled = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&settled);
        let mut command = Command::new("sh");
        command.arg("-c").arg(HANG).arg("sh");
        let mut reactor = Reactor::new().expect("reactor");
        reset_wait_calls();
        start_with(
            &reactor.handle(),
            command,
            "alice",
            submission,
            Duration::from_millis(200),
            move |cookie, outcome| sink.borrow_mut().push((cookie.to_owned(), outcome)),
        )
        .expect("start");
        reactor
            .dispatch(Some(Duration::from_millis(50)))
            .expect("dispatch");

        dialog
            .borrow_mut()
            .apply(PolkitEvent::Dismiss("cookie-x".to_owned()));
        assert_eq!(dialog.borrow().active().expect("next").cookie, "cookie-y");

        // Let the answer timeout pass: a settle or a late kill would show up here. Reaping is
        // non-blocking, so at most one reap is counted, from the loop or the detached reaper.
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            reactor
                .dispatch(Some(Duration::from_millis(20)))
                .expect("dispatch");
        }
        assert!(settled.borrow().is_empty(), "no settle after bus dismiss");
        assert!(wait_calls() <= 1, "no second reap after the answer timeout");
    }

    #[test]
    fn cancel_without_prompt_finishes_nothing() {
        let dialog = dialog_with(&[]);
        let mut seen = Vec::new();
        assert!(!cancel_with(&dialog, |cookie, outcome| seen
            .push((cookie.to_owned(), outcome))));
        assert_eq!(seen.len(), 0);
    }

    /// Submit path: the typed bytes leave the dialog, the field is empty afterwards, and no Debug
    /// output carries the password. The settle that the helper path reaches is covered by
    /// `right_password_settles_success_once`, which runs the same `start_with` the submit route uses.
    #[test]
    fn submit_empties_field_and_debug_never_prints_password() {
        let dialog = dialog_with(&["cookie-x"]);
        dialog
            .borrow_mut()
            .active_mut()
            .expect("active")
            .input("s3cret-value");
        let submission = dialog.borrow_mut().submit().expect("submission");
        assert_eq!(submission.password_bytes(), b"s3cret-value");
        assert!(dialog
            .borrow()
            .active()
            .expect("active")
            .password
            .is_empty());
        let rendered = format!("{:?} {:?}", dialog.borrow(), submission);
        assert!(!rendered.contains("s3cret-value"), "{rendered}");
    }

    /// A socket helper that accepts and then never prompts is cut off at the conversation limit:
    /// the socket is shut down, the read sees end of file, and the request settles `Failed` once.
    #[test]
    fn silent_socket_helper_is_cut_off_at_the_conversation_limit() {
        use std::os::unix::net::UnixListener;

        use flamewm_integrations_linux::polkit_helper::start_socket_helper;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "flamewm-polkit-answer-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let socket = dir.join("agent-helper.socket");
        let listener = UnixListener::bind(&socket).expect("bind");
        // Accept and hold the connection without ever writing a prompt.
        std::thread::spawn(move || {
            let (_held, _) = listener.accept().expect("accept");
            std::thread::sleep(Duration::from_secs(10));
        });

        let settled = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&settled);
        let mut reactor = Reactor::new().expect("reactor");
        start_with_spawn(
            &reactor.handle(),
            submission("hunter2"),
            Duration::from_secs(30),
            Duration::from_millis(200),
            move |cookie, outcome| sink.borrow_mut().push((cookie.to_owned(), outcome)),
            |cookie| start_socket_helper(&socket, "alice", cookie).map(HelperStart::Ready),
        )
        .expect("start");
        let deadline = Instant::now() + Duration::from_secs(5);
        while settled.borrow().is_empty() {
            assert!(Instant::now() < deadline, "conversation limit never fired");
            reactor
                .dispatch(Some(Duration::from_millis(20)))
                .expect("dispatch");
        }
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            reactor
                .dispatch(Some(Duration::from_millis(20)))
                .expect("dispatch");
        }
        assert_eq!(
            settled.take(),
            vec![("cookie-x".to_owned(), AuthOutcome::Failed)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
