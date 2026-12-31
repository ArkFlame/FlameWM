//! Batch rename planning for a multi-selection: one name pattern whose `#` runs become counters.
//!
//! [`plan`] is pure: no filesystem access. The caller lists the folder's names, calls [`plan`], and
//! performs the renames with [`rename_all_or_none`] only when every target is accepted. Extensions
//! are kept, so `IMG.jpg` with the pattern `Trip #` (counter starting at 1) becomes `Trip 1.jpg`.

use std::collections::HashSet;
use std::path::PathBuf;

use flamewm_desktop_core::file_actions::rename_entry_no_replace;

/// One rename to perform: the item's current path and the path it takes, in the same folder.
pub type Rename = (PathBuf, PathBuf);

/// A batch that stopped part-way: the step that failed, and the earlier steps that could not be put back.
#[derive(Debug)]
pub struct BatchFailure {
    /// The current path of the step that failed.
    pub source: PathBuf,
    /// Why that step failed, as a user-facing message.
    pub error: String,
    /// Renames still in effect because putting them back failed, as `(from, to)`.
    pub stuck: Vec<Rename>,
}

/// Performs every rename in order, or none of them. Each step is a no-replace rename, so no existing
/// item is overwritten. When a step fails, the earlier steps are put back in reverse order with the raw
/// no-replace rename, which restores the original name exactly, even for a name the rename validator
/// would refuse.
///
/// # Errors
///
/// Returns the failed step. Its `stuck` list is empty when every earlier step was put back.
pub fn rename_all_or_none(renames: &[Rename]) -> Result<(), BatchFailure> {
    for (index, (from, to)) in renames.iter().enumerate() {
        if let Err(error) = rename_entry_no_replace(from, to) {
            let stuck = renames[..index]
                .iter()
                .rev()
                .filter(|(from, to)| {
                    flamewm_desktop_core::paste::rename_no_replace(to, from).is_err()
                })
                .cloned()
                .collect();
            return Err(BatchFailure {
                source: from.clone(),
                error: error.to_string(),
                stuck,
            });
        }
    }
    Ok(())
}

/// Returns the new name of each source, in the order given.
///
/// * `pattern`: every maximal run of `#` becomes the counter, zero-padded to the run's width.
///   A pattern without `#` gets ` N` appended, zero-padded to the width of the last counter.
/// * `start`: the counter of the first source; the rest count up from it.
/// * `existing`: every name currently in the folder. A target may equal its own source (a
///   no-op), but may not equal any other existing name, so a batch never overwrites a file or
///   depends on the order in which its own renames run.
///
/// # Errors
///
/// Returns a user-facing message when the pattern is empty, nothing is selected, a name is not a
/// valid file name, a target collides with an existing name, or the counter overflows `u64`.
pub fn plan<S: ::std::hash::BuildHasher>(
    sources: &[&str],
    pattern: &str,
    start: u64,
    existing: &HashSet<&str, S>,
) -> Result<Vec<String>, String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Err("Enter a name pattern".to_owned());
    }
    if sources.is_empty() {
        return Err("Select items to rename".to_owned());
    }
    let last = start
        .checked_add(sources.len() as u64 - 1)
        .ok_or_else(|| "The numbering runs past the largest number".to_owned())?;
    let digits = last.to_string().len();

    let mut names = Vec::with_capacity(sources.len());
    let mut seen = HashSet::with_capacity(sources.len());
    for (offset, &source) in sources.iter().enumerate() {
        let number = start + offset as u64;
        let candidate = format!(
            "{}{}",
            expand(pattern, number, digits),
            extension_of(source)
        );
        let name = flamewm_desktop_core::file_actions::validate_rename_name(&candidate)
            .map_err(|_| format!("\"{candidate}\" is not a valid file name"))?;
        if name != source && existing.contains(name.as_str()) {
            return Err(format!("\"{name}\" already exists in this folder"));
        }
        if !seen.insert(name.clone()) {
            return Err(format!("More than one item would be named \"{name}\""));
        }
        names.push(name);
    }
    Ok(names)
}

/// Fills the counter into `pattern`: each `#` run becomes `number` padded to the run's width.
fn expand(pattern: &str, number: u64, digits: usize) -> String {
    if !pattern.contains('#') {
        return format!("{pattern} {number:0digits$}");
    }
    let mut out = String::with_capacity(pattern.len() + digits);
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '#' {
            out.push(ch);
            continue;
        }
        let mut width = 1;
        while chars.peek() == Some(&'#') {
            chars.next();
            width += 1;
        }
        out.push_str(&format!("{number:0width$}"));
    }
    out
}

/// The extension to keep, dot included (`.jpg` for `IMG.jpg`, `.gz` for `a.tar.gz`). Empty for
/// names without one: a leading dot (`.rc`) or a trailing dot does not start an extension.
fn extension_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => &name[dot..],
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> HashSet<&'static str> {
        HashSet::new()
    }

    #[test]
    fn hash_runs_are_zero_padded_to_their_width() {
        let names = plan(&["a.txt", "b.txt"], "Holiday ###", 7, &none()).unwrap();
        assert_eq!(names, ["Holiday 007.txt", "Holiday 008.txt"]);
    }

    #[test]
    fn each_hash_run_takes_its_own_counter_text() {
        assert_eq!(plan(&["x"], "a#b##", 7, &none()).unwrap(), ["a7b07"]);
    }

    #[test]
    fn a_pattern_without_hashes_gets_the_counter_appended_at_the_widest_width() {
        let sources: Vec<String> = (0..10).map(|i| format!("f{i}.png")).collect();
        let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
        let names = plan(&refs, "Photo", 1, &none()).unwrap();
        assert_eq!(names[0], "Photo 01.png");
        assert_eq!(names[9], "Photo 10.png");
    }

    #[test]
    fn extensions_are_kept_and_names_without_one_are_not_split() {
        let names = plan(&["IMG.JPG", "README"], "Trip #", 1, &none()).unwrap();
        assert_eq!(names, ["Trip 1.JPG", "Trip 2"]);
        assert_eq!(plan(&["a.tar.gz"], "#", 3, &none()).unwrap(), ["3.gz"]);
    }

    #[test]
    fn a_target_that_exists_outside_the_selection_is_refused() {
        let existing: HashSet<&str> = ["Trip 1.jpg", "IMG.jpg"].into_iter().collect();
        let err = plan(&["IMG.jpg"], "Trip #", 1, &existing).unwrap_err();
        assert!(err.contains("Trip 1.jpg"), "{err}");
    }

    #[test]
    fn a_target_equal_to_its_own_source_is_allowed() {
        let existing: HashSet<&str> = ["1.txt"].into_iter().collect();
        assert_eq!(plan(&["1.txt"], "#", 1, &existing).unwrap(), ["1.txt"]);
    }

    #[test]
    fn a_target_that_is_another_selected_items_current_name_is_refused() {
        let existing: HashSet<&str> = ["1.txt", "2.txt"].into_iter().collect();
        assert!(plan(&["1.txt", "2.txt"], "#", 2, &existing).is_err());
    }

    #[test]
    fn empty_pattern_empty_selection_invalid_names_and_overflow_are_refused() {
        assert!(plan(&["a"], "   ", 1, &none()).is_err());
        assert!(plan(&[], "x", 1, &none()).is_err());
        assert!(plan(&["a"], "x/#", 1, &none()).is_err());
        assert!(plan(&["a", "b"], "#", u64::MAX, &none()).is_err());
    }

    /// A fresh folder under the system temp directory, named per test and process.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-bulk-rename-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_batch_renames_every_item() {
        let dir = scratch("all");
        std::fs::write(dir.join("a"), b"a").unwrap();
        std::fs::write(dir.join("b"), b"b").unwrap();
        let renames = [
            (dir.join("a"), dir.join("1")),
            (dir.join("b"), dir.join("2")),
        ];
        rename_all_or_none(&renames).unwrap();
        assert_eq!(std::fs::read(dir.join("1")).unwrap(), b"a");
        assert_eq!(std::fs::read(dir.join("2")).unwrap(), b"b");
        assert!(!dir.join("a").exists() && !dir.join("b").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_step_puts_the_earlier_steps_back_and_overwrites_nothing() {
        let dir = scratch("rollback");
        std::fs::write(dir.join("a"), b"a").unwrap();
        std::fs::write(dir.join("b"), b"b").unwrap();
        std::fs::write(dir.join("taken"), b"x").unwrap();
        let renames = [
            (dir.join("a"), dir.join("1")),
            (dir.join("b"), dir.join("taken")),
        ];
        let failure = rename_all_or_none(&renames).unwrap_err();
        assert_eq!(failure.source, dir.join("b"));
        assert!(failure.stuck.is_empty(), "{failure:?}");
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"a");
        assert_eq!(std::fs::read(dir.join("b")).unwrap(), b"b");
        assert_eq!(std::fs::read(dir.join("taken")).unwrap(), b"x");
        assert!(!dir.join("1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
