//! Standalone, managed display confirmation window. The WM owns the actual rollback deadline.

use std::cell::Cell;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use flamewm_ui_x11::{
    UiActionPhase, UiControllerEvent, UiDocumentAccess, UiKeyPhase, UiWakeDrain, UiWindowConfig,
    UiWindowRole, X11WindowIdentity, decode_document, pointer_work_area,
    run_with_controller_events_role_and_two_readable_fds,
};

const DOCUMENT: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/flamewm-display-confirmation.rwr"
));
const WIDTH: u32 = 440;
const HEIGHT: u32 = 190;
const FINISHED: &str = "display confirmation finished";

fn countdown_text(remaining_ms: u64) -> String {
    let seconds = remaining_ms.div_ceil(1_000);
    let unit = if seconds == 1 { "second" } else { "seconds" };
    format!("Previous settings will be restored in {seconds} {unit}.")
}

/// Opens a normal WM-managed window. The deadline uses the host monotonic clock, so process
/// startup time is included. Closing stdin cancels the prompt without keeping.
pub(crate) fn run_display_confirmation(deadline_ms: u64) -> Result<bool, String> {
    let remaining =
        move || deadline_ms.saturating_sub(crate::display_prompt::confirmation_now_ms());
    if remaining() == 0 {
        return Ok(false);
    }
    let mut document = decode_document(DOCUMENT)?.with_keyboard_focus();
    document.text("display-countdown", countdown_text(remaining()))?;

    // The window loop sleeps on native readable descriptors. A cancellable timer source wakes it
    // for countdown updates, while stdin EOF cancels a superseded transaction from the parent.
    let (mut reader, mut writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    writer
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let timer_fd = reader.as_raw_fd();
    let (stop, stopped) = mpsc::channel::<()>();
    let timer = thread::Builder::new()
        .name("display-confirmation-countdown".into())
        .spawn(move || {
            // The label changes only when the whole-second count does, so sleep to the next such
            // boundary instead of waking the window four times a second. Expiry is still polled.
            loop {
                let left = remaining();
                let until_change = match left % 1_000 {
                    0 if left > 0 => 1_000,
                    0 => 250,
                    rest => rest,
                };
                match stopped.recv_timeout(Duration::from_millis(until_change)) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                }
                match writer.write(&[1]) {
                    Ok(_) => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
        })
        .map_err(|error| format!("cannot start display confirmation timer: {error}"))?;

    let decision = Rc::new(Cell::new(None));
    let event_decision = Rc::clone(&decision);
    let wake_decision = Rc::clone(&decision);
    let cancelled = Rc::new(Cell::new(false));
    let drain_cancelled = Rc::clone(&cancelled);
    let wake_cancelled = Rc::clone(&cancelled);
    let mut displayed_seconds = remaining().div_ceil(1_000);
    let stdin_fd = std::io::stdin().as_raw_fd();
    let area = pointer_work_area();
    let (x, y) = area.map_or((0, 0), |area| {
        (
            area.x
                .saturating_add((area.width - WIDTH as i32).max(0) / 2),
            area.y
                .saturating_add((area.height - HEIGHT as i32).max(0) / 2),
        )
    });
    let outcome = run_with_controller_events_role_and_two_readable_fds(
        document,
        UiWindowConfig {
            width: WIDTH,
            height: HEIGHT,
            x,
            y,
            title: "Confirm display settings".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-display-confirmation".into(),
                class: "FlameWM Display Confirmation".into(),
            }),
        },
        UiWindowRole::Normal,
        timer_fd,
        move || {
            let mut bytes = [0_u8; 64];
            loop {
                match reader.read(&mut bytes) {
                    Ok(0) => return UiWakeDrain::Retire,
                    Ok(_) => {}
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return UiWakeDrain::Keep,
                }
            }
        },
        Some((
            stdin_fd,
            Box::new(move || {
                let mut byte = [0_u8; 1];
                // The reactor reported stdin readable. Any input or EOF cancels the obsolete window.
                let _ = std::io::stdin().read(&mut byte);
                drain_cancelled.set(true);
                UiWakeDrain::Retire
            }),
        )),
        move |event, _document| {
            let choice = match event {
                UiControllerEvent::Action(action)
                    if action.phase == UiActionPhase::Release && action.inside =>
                {
                    match action.action.as_str() {
                        "display-confirm.keep" => Some(remaining() > 0),
                        "display-confirm.revert" => Some(false),
                        _ => None,
                    }
                }
                UiControllerEvent::Key(key)
                    if key.phase == UiKeyPhase::Press && key.key == "Escape" =>
                {
                    Some(false)
                }
                _ => None,
            };
            if let Some(choice) = choice {
                event_decision.set(Some(choice));
                return Err(FINISHED.into());
            }
            Ok(())
        },
        move |document| {
            if wake_cancelled.get() || remaining() == 0 {
                wake_decision.set(Some(false));
                return Err(FINISHED.into());
            }
            let left = remaining();
            let seconds = left.div_ceil(1_000);
            if seconds != displayed_seconds {
                displayed_seconds = seconds;
                document.text("display-countdown", countdown_text(left))?;
            }
            Ok(())
        },
    );
    drop(stop);
    let _ = timer.join();
    match decision.get() {
        Some(keep) => Ok(keep),
        None => outcome.map(|()| false), // Closing the window declines the change.
    }
}

#[cfg(test)]
mod tests {
    use super::countdown_text;

    #[test]
    fn countdown_rounds_up_to_the_next_second() {
        assert_eq!(
            countdown_text(1),
            "Previous settings will be restored in 1 second."
        );
        assert_eq!(
            countdown_text(1_001),
            "Previous settings will be restored in 2 seconds."
        );
    }
}
