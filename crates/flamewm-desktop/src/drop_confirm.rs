//! Decision logic for files dropped onto the desktop wallpaper.
//!
//! A drop that would MOVE the sources asks first; a copy runs at once; a link is not a desktop
//! operation and is ignored. Nothing is touched before the user confirms. The dialog itself is
//! projected by the desktop popup mechanism; this module only decides and formats.

#[cfg(test)]
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use flamewm_desktop_core::paste::Pasted;

/// The drop action the source application requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAction {
    Move,
    Copy,
    Link,
}

/// What the desktop does with a drop before any file is touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPlan {
    /// Show the Move/Copy/Cancel dialog first.
    Confirm,
    /// Run now. `move_it` is false for a copy.
    RunNow { move_it: bool },
    /// Nothing to do.
    Ignore,
}

/// The user's answer in the confirmation dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropChoice {
    Move,
    Copy,
    Cancel,
}

/// Maps a requested drop action to what the desktop does with it.
#[must_use]
pub const fn plan_drop(action: DropAction) -> DropPlan {
    match action {
        DropAction::Move => DropPlan::Confirm,
        DropAction::Copy => DropPlan::RunNow { move_it: false },
        DropAction::Link => DropPlan::Ignore,
    }
}

/// Key bindings of the confirmation dialog: Enter moves, Escape cancels. Other keys are not
/// answers, so they leave the dialog open.
#[must_use]
pub fn choice_for_key(keysym: &str) -> Option<DropChoice> {
    match keysym {
        "Return" | "KP_Enter" => Some(DropChoice::Move),
        "Escape" => Some(DropChoice::Cancel),
        _ => None,
    }
}

/// Whether a confirmed choice touches files, and whether it moves them. `None` means cancel,
/// which is a no-op.
#[must_use]
pub const fn run_for_choice(choice: DropChoice) -> Option<bool> {
    match choice {
        DropChoice::Move => Some(true),
        DropChoice::Copy => Some(false),
        DropChoice::Cancel => None,
    }
}

/// Names for the dialog body: the first `shown` names, then "and N more". Empty input gives an
/// empty string.
#[must_use]
pub fn summarize_names(names: &[String], shown: usize) -> String {
    use std::fmt::Write as _;
    // Build the one result string directly: the old path cloned the shown names into a
    // temporary Vec, joined it, then formatted a second string for the remainder.
    let mut summary = String::new();
    for (index, name) in names.iter().take(shown).enumerate() {
        if index > 0 {
            summary.push_str(", ");
        }
        summary.push_str(name);
    }
    let more = names.len().saturating_sub(shown);
    if more > 0 {
        let _ = write!(summary, " and {more} more");
    }
    summary
}

/// Sources whose file name already exists in `directory`. A collision asks keep-both or replace
/// before anything is written.
#[cfg(test)]
#[must_use]
pub fn collisions(directory: &Path, sources: &[PathBuf]) -> Vec<PathBuf> {
    sources
        .iter()
        .filter(|source| {
            source
                .file_name()
                .is_some_and(|name| directory.join::<&OsStr>(name).exists())
        })
        .cloned()
        .collect()
}

/// Runs a confirmed drop: moves or copies each source into `directory`. Collisions keep both
/// entries (`paste_destination` names the new one). One outcome per source; failures are
/// per-source so one permission error does not stop the rest. Meant to run on a worker thread.
#[must_use]
pub fn run_drop(
    directory: &Path,
    sources: &[PathBuf],
    move_it: bool,
) -> Vec<Result<Pasted, String>> {
    flamewm_desktop_core::paste::paste_into(directory, sources, move_it)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_relocates_the_source_and_copy_keeps_it() {
        let dest = scratch("run-dest");
        let src = scratch("run-src");
        std::fs::write(src.join("a.txt"), b"hello").expect("write");
        let outcome = run_drop(&dest, &[src.join("a.txt")], false);
        assert!(outcome[0].is_ok());
        assert!(src.join("a.txt").exists(), "copy keeps the source");
        std::fs::remove_file(dest.join("a.txt")).expect("cleanup");

        let outcome = run_drop(&dest, &[src.join("a.txt")], true);
        assert!(outcome[0].is_ok());
        assert!(!src.join("a.txt").exists(), "move removes the source");
        assert_eq!(std::fs::read(dest.join("a.txt")).expect("moved"), b"hello");
    }

    #[test]
    fn collision_keeps_both_files() {
        let dest = scratch("keep-dest");
        let src = scratch("keep-src");
        std::fs::write(dest.join("same.txt"), b"old").expect("write");
        std::fs::write(src.join("same.txt"), b"new").expect("write");
        let outcome = run_drop(&dest, &[src.join("same.txt")], true);
        let placed = &outcome[0].as_ref().expect("moved").destination;
        assert_ne!(placed, &dest.join("same.txt"));
        assert_eq!(std::fs::read(dest.join("same.txt")).expect("old"), b"old");
        assert_eq!(std::fs::read(placed).expect("new"), b"new");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-drop-confirm-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn move_confirms_copy_runs_and_link_is_ignored() {
        assert_eq!(plan_drop(DropAction::Move), DropPlan::Confirm);
        assert_eq!(
            plan_drop(DropAction::Copy),
            DropPlan::RunNow { move_it: false }
        );
        assert_eq!(plan_drop(DropAction::Link), DropPlan::Ignore);
    }

    #[test]
    fn enter_moves_escape_cancels_and_other_keys_do_not_answer() {
        assert_eq!(choice_for_key("Return"), Some(DropChoice::Move));
        assert_eq!(choice_for_key("KP_Enter"), Some(DropChoice::Move));
        assert_eq!(choice_for_key("Escape"), Some(DropChoice::Cancel));
        assert_eq!(choice_for_key("a"), None);
    }

    #[test]
    fn cancel_touches_nothing_and_choices_map_to_move_or_copy() {
        assert_eq!(run_for_choice(DropChoice::Cancel), None);
        assert_eq!(run_for_choice(DropChoice::Move), Some(true));
        assert_eq!(run_for_choice(DropChoice::Copy), Some(false));
    }

    #[test]
    fn names_are_summarised_after_the_first_few() {
        let names: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).to_vec();
        assert_eq!(summarize_names(&names[..3], 3), "a, b, c");
        assert_eq!(summarize_names(&names, 3), "a, b, c and 2 more");
        assert_eq!(summarize_names(&[], 3), "");
    }

    #[test]
    fn collisions_report_only_names_already_in_the_destination() {
        let dest = scratch("dest");
        let src_dir = scratch("src");
        std::fs::write(dest.join("taken.txt"), b"x").expect("write");
        let sources = vec![src_dir.join("taken.txt"), src_dir.join("free.txt")];
        let hit = collisions(&dest, &sources);
        assert_eq!(hit, vec![src_dir.join("taken.txt")]);
    }
}
