//! Worker-thread glue for the one-click voice setup and the notice text it shows.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use flamewm_assistant_core::AssistantError;

use crate::voice_background::await_ready;
use crate::voice_setup::{SETUP_BUSY, default_voice_dir, setup_default, setup_in_progress};

/// How often a busy window re-reads the background status, and how long it waits in total.
const POLL: Duration = Duration::from_secs(2);
const WAIT: Duration = Duration::from_secs(90 * 60);

/// Runs the setup on a worker thread. `on_progress` and `on_done` run on that thread. When a setup
/// already runs elsewhere, including a background run between its attempts, the worker follows its
/// status until the voice is ready, so the mic works as soon as the background finishes.
pub fn spawn(
    mut on_progress: impl FnMut(u8, String) + Send + 'static,
    on_done: impl FnOnce(Result<PathBuf, AssistantError>) + Send + 'static,
) {
    thread::spawn(move || {
        // The model download reports once per network chunk, but the notice shows only the whole
        // percent and the step. An identical step repeats no visible change, so it is not forwarded:
        // one UI wake per visible change instead of one per chunk.
        let mut last: Option<(u8, String)> = None;
        let mut progress = |percent: u8, label: &str| {
            if last
                .as_ref()
                .is_some_and(|(sent, text)| *sent == percent && text.as_str() == label)
            {
                return;
            }
            last = Some((percent, label.to_owned()));
            on_progress(percent, label.to_owned());
        };
        // Checked first: a background run in its retry delay holds no setup lock, so the lock alone
        // would let this window start a second full setup.
        let elsewhere = default_voice_dir().is_some_and(|dir| setup_in_progress(&dir));
        let result = if elsewhere {
            follow(&mut progress)
        } else {
            match setup_default(&mut progress) {
                Err(AssistantError::Io(message)) if message == SETUP_BUSY => follow(&mut progress),
                other => other,
            }
        };
        on_done(result);
    });
}

/// Follows the setup that another process runs, until the voice is ready, that setup stops, or the
/// wait ends.
fn follow(progress: &mut dyn FnMut(u8, &str)) -> Result<PathBuf, AssistantError> {
    let dir = default_voice_dir()
        .ok_or_else(|| AssistantError::Config("no data directory is available".into()))?;
    let mut alive = || setup_in_progress(&dir);
    await_ready(
        &dir,
        POLL,
        WAIT,
        &mut |delay| thread::sleep(delay),
        &mut alive,
        progress,
    )
}

/// Notice text for one setup step, such as `Setting up voice 40%... Installing the speech runtimes`.
pub fn progress_notice(percent: u8, label: &str) -> String {
    format!("Setting up voice {percent}%... {label}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_notice_shows_percent_and_step() {
        assert_eq!(
            super::progress_notice(40, "Installing the speech runtimes"),
            "Setting up voice 40%... Installing the speech runtimes"
        );
    }
}
