//! Files dropped onto the terminal. Their paths are pasted at the prompt as shell-quoted words through
//! the normal paste path, so a shell or editor that enabled bracketed paste receives them as one paste.
//! Nothing is ever executed: no trailing newline is sent, and a path that would need a newline or any
//! other control character to be typed is skipped. ARK drops are extracted on a worker thread into a
//! fresh temporary folder; the worker wakes the UI loop when the extraction finishes. Each folder is
//! kept for its pasted paths, the newest [`MAX_ARK_DROP_DIRS`] only, and all are removed on exit.

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flamewm_api::shell::single_quote;
use flamewm_explorer::dndext::{ExtractError, ExtractReport, spawn_ark_extract};
use flamewm_explorer::jobs::CancellationToken;
use flamewm_ui_x11::{DropPayload, UiDragEvent};

use crate::app::App;

/// Most paths one drop may paste; the rest are ignored.
pub const MAX_DROP_PATHS: usize = 64;
/// Longest single path, in bytes, that a drop may paste.
pub const MAX_DROP_PATH_BYTES: usize = 4096;
/// Largest total text one drop may paste.
pub const MAX_DROP_TEXT_BYTES: usize = 32 * 1024;
/// Most finished ARK drop folders kept at once; the oldest is removed first.
pub const MAX_ARK_DROP_DIRS: usize = 8;
/// Longest exit waits for cancelled extractions to clear their staging folders before removal.
const ARK_EXIT_WAIT: Duration = Duration::from_secs(1);

/// A finished ARK extraction: what happened. The folder is known to the caller that started it.
pub type ArkDropDone = Result<ExtractReport, ExtractError>;

/// An ARK extraction still running: the folder it writes into, its cancel flag and the channel its outcome
/// arrives on.
pub struct PendingArkDrop {
    pub dir: PathBuf,
    pub cancel: CancellationToken,
    pub done: Receiver<ArkDropDone>,
}

/// Keeps `dir` as the newest drop folder and returns the oldest folders now past [`MAX_ARK_DROP_DIRS`], for the
/// caller to remove.
#[must_use]
pub fn keep_ark_dir(kept: &mut VecDeque<PathBuf>, dir: PathBuf) -> Vec<PathBuf> {
    kept.push_back(dir);
    let excess = kept.len().saturating_sub(MAX_ARK_DROP_DIRS);
    kept.drain(..excess).collect()
}

/// The text a drop pastes: each usable path shell-quoted, separated by single spaces, with no trailing
/// newline. Paths are skipped when they are not UTF-8, empty, longer than [`MAX_DROP_PATH_BYTES`], or
/// contain a control character (a newline would run the line). Stops at [`MAX_DROP_PATHS`] paths and
/// [`MAX_DROP_TEXT_BYTES`] bytes. `None` when nothing is usable.
#[must_use]
pub fn drop_text(paths: &[PathBuf]) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    let mut total = 0_usize;
    for path in paths.iter().take(MAX_DROP_PATHS) {
        let Some(text) = path.to_str() else { continue };
        if text.is_empty() || text.len() > MAX_DROP_PATH_BYTES || text.chars().any(char::is_control)
        {
            continue;
        }
        let word = single_quote(text);
        // The separating space counts toward the cap as well.
        let cost = word.len() + usize::from(!words.is_empty());
        if total + cost > MAX_DROP_TEXT_BYTES {
            break;
        }
        total += cost;
        words.push(word);
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// Drag feedback for one XDND event: `Some(hovered)` for enter, over and leave; `None` for a drop, which
/// always ends the hover.
#[must_use]
pub fn hover_after(drag: &UiDragEvent) -> Option<bool> {
    match drag {
        UiDragEvent::Enter { .. } | UiDragEvent::Over { .. } => Some(true),
        UiDragEvent::Leave => Some(false),
        UiDragEvent::Drop { .. } => None,
    }
}

/// Fresh folder under the system temporary directory for one ARK drop.
fn drop_folder() -> std::io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flamewm-terminal-drop-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

impl App {
    /// Handles one XDND event for the terminal. Returns `true` when the frame must be projected.
    pub fn drag(&mut self, drag: &UiDragEvent) -> bool {
        match drag {
            UiDragEvent::Drop { paths, payload, .. } => {
                self.drop_hover = false;
                match payload {
                    DropPayload::Uris => self.drop_paths(paths),
                    DropPayload::ArkExtract { service, path } => self.start_ark_drop(service, path),
                    DropPayload::Text(text) => self.send_paste(text.clone()),
                }
                true
            }
            other => match hover_after(other) {
                Some(hovered) => std::mem::replace(&mut self.drop_hover, hovered) != hovered,
                None => false,
            },
        }
    }

    /// Pastes the quoted paths into the focused pane. Nothing is pasted for an empty or unusable list.
    pub fn drop_paths(&mut self, paths: &[PathBuf]) {
        if let Some(text) = drop_text(paths) {
            self.send_paste(text);
        }
    }

    /// Starts an ARK extraction into a fresh folder without touching the UI thread. The worker sends
    /// the outcome to a channel and writes one byte to the wake socket, so the UI loop collects it in
    /// [`App::poll_ark_drops`] instead of polling.
    pub fn start_ark_drop(&mut self, service: &str, path: &str) {
        // The wake clone comes first: if it fails, no folder or extraction has been started yet.
        let Ok(mut wake) = self.wake.try_clone() else {
            return;
        };
        let dest = match drop_folder() {
            Ok(dest) => dest,
            Err(error) => {
                eprintln!("flamewm-terminal: ARK drop folder: {error}");
                return;
            }
        };
        let cancel = CancellationToken::new();
        let extraction = spawn_ark_extract(
            service.to_owned(),
            path.to_owned(),
            dest.clone(),
            cancel.clone(),
        );
        let (done_tx, done_rx) = mpsc::channel::<ArkDropDone>();
        let spawned = std::thread::Builder::new()
            .name("flamewm-terminal-ark-drop".to_owned())
            .spawn(move || {
                let result = extraction.recv().unwrap_or_else(|_| {
                    Err(ExtractError::Failed("extraction worker stopped".into()))
                });
                let _ = done_tx.send(result);
                let _ = wake.write(&[1]);
            });
        match spawned {
            Ok(_) => self.ark_drops.push(PendingArkDrop {
                dir: dest,
                cancel,
                done: done_rx,
            }),
            Err(error) => {
                // The extraction already runs: cancel it and keep its folder for the cap or exit to remove.
                cancel.cancel();
                self.keep_ark_drop_dir(dest);
                eprintln!("flamewm-terminal: start ARK drop: {error}");
            }
        }
    }

    /// Keeps a drop folder and removes the oldest kept folders past the cap.
    fn keep_ark_drop_dir(&mut self, dir: PathBuf) {
        for old in keep_ark_dir(&mut self.ark_dirs, dir) {
            let _ = std::fs::remove_dir_all(old);
        }
    }

    /// Collects finished ARK extractions and pastes their entries. Returns `true` when anything was
    /// pasted or reported, so the caller projects a frame.
    pub fn poll_ark_drops(&mut self) -> bool {
        let mut ready: Vec<(PathBuf, ArkDropDone)> = Vec::new();
        self.ark_drops
            .retain_mut(|pending| match pending.done.try_recv() {
                Ok(done) => {
                    ready.push((std::mem::take(&mut pending.dir), done));
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => {
                    let stopped = Err(ExtractError::Failed("extraction worker stopped".into()));
                    ready.push((std::mem::take(&mut pending.dir), stopped));
                    false
                }
            });
        let changed = !ready.is_empty();
        for (dir, result) in ready {
            match result {
                Ok(report) => {
                    let paths: Vec<PathBuf> =
                        report.created.iter().map(|name| dir.join(name)).collect();
                    self.drop_paths(&paths);
                }
                Err(error) => eprintln!("flamewm-terminal: ARK drop failed: {error:?}"),
            }
            self.keep_ark_drop_dir(dir);
        }
        changed
    }

    /// Removes this session's drop folders on exit: running extractions are cancelled first and given a
    /// short wait to clear their staging folders, then every pending and kept folder is removed.
    pub fn remove_ark_drop_dirs(&mut self) {
        let pending: Vec<PendingArkDrop> = std::mem::take(&mut self.ark_drops);
        for job in &pending {
            job.cancel.cancel();
        }
        let deadline = Instant::now() + ARK_EXIT_WAIT;
        for job in pending {
            // The worker reports only after its staging folder is gone, so the wait keeps the removal
            // below from racing an in-flight commit.
            let _ = job
                .done
                .recv_timeout(deadline.saturating_duration_since(Instant::now()));
            let _ = std::fs::remove_dir_all(job.dir);
        }
        for dir in self.ark_dirs.drain(..) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn plain_and_spaced_paths_are_single_quoted() {
        assert_eq!(single_quote("/tmp/a.txt"), "'/tmp/a.txt'");
        assert_eq!(single_quote("/tmp/my file.txt"), "'/tmp/my file.txt'");
    }

    #[test]
    fn single_quotes_use_the_close_escape_reopen_form() {
        assert_eq!(single_quote("/tmp/it's"), "'/tmp/it'\\''s'");
        assert_eq!(single_quote("'"), "''\\'''");
    }

    #[test]
    fn shell_metacharacters_stay_inside_quotes() {
        let quoted = single_quote("/tmp/$HOME `id` ; rm -rf * & \"x\"");
        assert_eq!(quoted, "'/tmp/$HOME `id` ; rm -rf * & \"x\"'");
    }

    #[test]
    fn unicode_paths_are_kept_as_is() {
        assert_eq!(
            single_quote("/tmp/résumé 日本.txt"),
            "'/tmp/résumé 日本.txt'"
        );
        assert_eq!(
            drop_text(&paths(&["/tmp/🙂 é.md"])),
            Some("'/tmp/🙂 é.md'".to_owned())
        );
    }

    #[test]
    fn multiple_paths_are_space_separated_without_trailing_newline() {
        let text = drop_text(&paths(&["/a b", "/c"])).expect("text");
        assert_eq!(text, "'/a b' '/c'");
        assert!(!text.contains('\n') && !text.contains('\r'));
    }

    #[test]
    fn paths_with_control_characters_are_skipped() {
        let text = drop_text(&paths(&["/ok", "/bad\nname", "/tab\tname", "/ok2"])).expect("text");
        assert_eq!(text, "'/ok' '/ok2'");
        assert_eq!(drop_text(&paths(&["/only\nnewline"])), None);
    }

    #[test]
    fn empty_list_and_empty_paths_paste_nothing() {
        assert_eq!(drop_text(&[]), None);
        assert_eq!(drop_text(&paths(&[""])), None);
    }

    #[test]
    fn path_count_is_capped() {
        let many: Vec<PathBuf> = (0..MAX_DROP_PATHS + 10)
            .map(|i| PathBuf::from(format!("/p{i}")))
            .collect();
        let text = drop_text(&many).expect("text");
        assert_eq!(text.split(' ').count(), MAX_DROP_PATHS);
    }

    #[test]
    fn overlong_path_is_skipped_and_total_text_is_capped() {
        let long = format!("/{}", "x".repeat(MAX_DROP_PATH_BYTES));
        assert_eq!(drop_text(&[PathBuf::from(long)]), None);
        let big = format!("/{}", "y".repeat(MAX_DROP_PATH_BYTES - 1));
        let many: Vec<PathBuf> = (0..MAX_DROP_PATHS).map(|_| PathBuf::from(&big)).collect();
        let text = drop_text(&many).expect("text");
        assert!(text.len() <= MAX_DROP_TEXT_BYTES, "len {}", text.len());
        assert!(text.len() > MAX_DROP_TEXT_BYTES - MAX_DROP_PATH_BYTES - 8);
    }

    #[test]
    fn kept_drop_folders_are_capped_oldest_first() {
        let mut kept = VecDeque::new();
        let mut removed = Vec::new();
        for i in 0..MAX_ARK_DROP_DIRS + 3 {
            removed.extend(keep_ark_dir(&mut kept, PathBuf::from(format!("/d{i}"))));
        }
        assert_eq!(kept.len(), MAX_ARK_DROP_DIRS);
        assert_eq!(kept.front(), Some(&PathBuf::from("/d3")));
        assert_eq!(
            removed,
            vec![
                PathBuf::from("/d0"),
                PathBuf::from("/d1"),
                PathBuf::from("/d2")
            ]
        );
    }

    #[test]
    fn hover_follows_enter_over_leave_and_drop_ends_it() {
        assert_eq!(
            hover_after(&UiDragEvent::Enter { x: 0.0, y: 0.0 }),
            Some(true)
        );
        assert_eq!(
            hover_after(&UiDragEvent::Over { x: 1.0, y: 1.0 }),
            Some(true)
        );
        assert_eq!(hover_after(&UiDragEvent::Leave), Some(false));
        let drop = UiDragEvent::Drop {
            x: 0.0,
            y: 0.0,
            paths: Vec::new(),
            action: flamewm_ui_x11::UiDragAction::Copy,
            payload: DropPayload::Uris,
        };
        assert_eq!(hover_after(&drop), None);
    }
}
