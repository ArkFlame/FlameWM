//! Pre-flight validation for file operations. Pure: callers pass filesystem facts in,
//! so every rule is unit-testable. A `NoOp` is silently ignored; `Refuse` explains why.
use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

/// `path` with `.` and `..` folded away, lexically and without touching the filesystem. Borrowed when there is
/// nothing to fold, so the common case allocates nothing. A typed address such as `/x/q/../dir` keeps its `..`,
/// and the self-placement check below compares components, so it needs the folded form.
/// This is a pre-flight approximation: a `..` after a symlink folds somewhere else than the kernel resolves it.
/// The authoritative checks resolve symlinks (`jobs::reject_into_self`, the canonical guard in `lib.rs`, and the
/// kernel's rename EINVAL), so a lexical miss can only give a wrong `NoOp` or Run verdict here, never a placement.
fn folded(path: &Path) -> Cow<'_, Path> {
    if !path.components().any(|c| c == Component::ParentDir) {
        return Cow::Borrowed(path);
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            // `pop` at the root is a no-op, so `..` never climbs above `/`.
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    Cow::Owned(out)
}

/// Filesystem facts for one selected source, gathered by the caller with `symlink_metadata`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub path: PathBuf,
    pub exists: bool,
    pub is_dir: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Trash,
    Delete,
    Move,
    Copy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Run the operation on these sources (missing and duplicate entries removed).
    Run(Vec<PathBuf>),
    /// Redundant or empty: do nothing and show no confirmation.
    NoOp,
    /// Invalid: show this message in the status line.
    Refuse(&'static str),
}

/// Validates an operation. `dest` is the target directory for `Move`/`Copy`; `dest_writable`
/// is the caller's access check for that directory.
#[must_use]
pub fn validate(
    kind: Kind,
    sources: &[Source],
    dest: Option<&Path>,
    dest_writable: bool,
) -> Verdict {
    // Both passes dedup with a hash set: a select-all of 100k rows made the old linear
    // `seen.contains` / `runnable.contains` scans quadratic (billions of path comparisons) on the
    // UI thread before a trash/delete/copy. A `HashSet` keeps the same first-seen order and result.
    let mut seen: std::collections::HashSet<&Path> =
        std::collections::HashSet::with_capacity(sources.len());
    let mut kept: Vec<PathBuf> = Vec::new();
    for source in sources {
        if !source.exists || !seen.insert(source.path.as_path()) {
            continue;
        }
        kept.push(source.path.clone());
    }
    if kept.is_empty() {
        return Verdict::NoOp;
    }
    let Some(dest) = dest else {
        return Verdict::Run(kept);
    };
    if matches!(kind, Kind::Move | Kind::Copy) && !dest_writable {
        return Verdict::Refuse("Destination is read-only");
    }
    let dest_folded = folded(dest);
    let dest: &Path = &dest_folded;
    let kept_set: std::collections::HashSet<&Path> = kept.iter().map(PathBuf::as_path).collect();
    let mut run_seen: std::collections::HashSet<&Path> = std::collections::HashSet::new();
    let mut runnable = Vec::new();
    for source in sources
        .iter()
        .filter(|s| kept_set.contains(s.path.as_path()))
    {
        if !run_seen.insert(source.path.as_path()) {
            continue;
        }
        let source_folded = folded(&source.path);
        // Moving an item into the folder it already lives in changes nothing.
        if kind == Kind::Move && source_folded.parent() == Some(dest) {
            continue;
        }
        if source.is_dir && (dest == &*source_folded || dest.starts_with(&*source_folded)) {
            return Verdict::Refuse("Cannot place a folder inside itself");
        }
        runnable.push(source.path.clone());
    }
    if runnable.is_empty() {
        Verdict::NoOp
    } else {
        Verdict::Run(runnable)
    }
}

/// Shortens a directory for display: the home directory becomes `~`.
#[must_use]
pub fn display_location(dir: &Path, home: &Path) -> String {
    // A synthetic `/` home (no real `$HOME`) would label every absolute path `~`.
    if home == Path::new("/") && crate::home_dir_opt().is_none() {
        return dir.display().to_string();
    }
    match dir.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => dir.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(path: &str, is_dir: bool) -> Source {
        Source {
            path: PathBuf::from(path),
            exists: true,
            is_dir,
        }
    }

    #[test]
    fn empty_and_missing_sources_are_noops() {
        assert_eq!(validate(Kind::Trash, &[], None, true), Verdict::NoOp);
        let gone = Source {
            path: "/x/a".into(),
            exists: false,
            is_dir: false,
        };
        assert_eq!(validate(Kind::Delete, &[gone], None, true), Verdict::NoOp);
    }

    #[test]
    fn duplicate_sources_are_collapsed() {
        let sources = [src("/x/a", false), src("/x/a", false), src("/x/b", false)];
        assert_eq!(
            validate(Kind::Trash, &sources, None, true),
            Verdict::Run(vec!["/x/a".into(), "/x/b".into()])
        );
    }

    #[test]
    fn move_into_same_parent_is_noop_but_copy_is_kept() {
        let sources = [src("/x/a", false)];
        assert_eq!(
            validate(Kind::Move, &sources, Some(Path::new("/x")), true),
            Verdict::NoOp
        );
        // Copy into the same folder is allowed; the caller keeps both names.
        assert_eq!(
            validate(Kind::Copy, &sources, Some(Path::new("/x")), true),
            Verdict::Run(vec!["/x/a".into()])
        );
    }

    #[test]
    fn folder_into_itself_or_descendant_is_refused() {
        let folder = [src("/x/dir", true)];
        assert_eq!(
            validate(Kind::Move, &folder, Some(Path::new("/x/dir")), true),
            Verdict::Refuse("Cannot place a folder inside itself")
        );
        assert_eq!(
            validate(Kind::Copy, &folder, Some(Path::new("/x/dir/sub")), true),
            Verdict::Refuse("Cannot place a folder inside itself")
        );
        // A file whose name merely prefixes the destination is not a descendant.
        let file = [src("/x/dir", false)];
        assert_eq!(
            validate(Kind::Move, &file, Some(Path::new("/x/dir2")), true),
            Verdict::Run(vec!["/x/dir".into()])
        );
    }

    #[test]
    fn dotdot_in_paths_is_folded_before_the_self_placement_check() {
        // A typed address keeps its `..`: "/x/q/../dir/sub" is "/x/dir/sub", inside the folder.
        let folder = [src("/x/dir", true)];
        assert_eq!(
            validate(
                Kind::Move,
                &folder,
                Some(Path::new("/x/q/../dir/sub")),
                true
            ),
            Verdict::Refuse("Cannot place a folder inside itself")
        );
        // A source reached through `..` is still the folder it names.
        let via_dotdot = [src("/x/q/../dir", true)];
        assert_eq!(
            validate(Kind::Copy, &via_dotdot, Some(Path::new("/x/dir/sub")), true),
            Verdict::Refuse("Cannot place a folder inside itself")
        );
        // Folding stops at the root, and a copy into the same folder is still allowed.
        assert_eq!(
            validate(
                Kind::Copy,
                &[src("/x/dir", false)],
                Some(Path::new("/../x")),
                true
            ),
            Verdict::Run(vec!["/x/dir".into()])
        );
    }

    #[test]
    fn read_only_destination_is_refused_for_transfers_only() {
        let sources = [src("/x/a", false)];
        assert_eq!(
            validate(Kind::Copy, &sources, Some(Path::new("/ro")), false),
            Verdict::Refuse("Destination is read-only")
        );
        assert_eq!(
            validate(Kind::Trash, &sources, None, false),
            Verdict::Run(vec!["/x/a".into()])
        );
    }

    #[test]
    fn display_location_shortens_home() {
        let home = Path::new("/home/u");
        assert_eq!(display_location(Path::new("/home/u"), home), "~");
        assert_eq!(display_location(Path::new("/home/u/Docs"), home), "~/Docs");
        assert_eq!(display_location(Path::new("/home/ux"), home), "/home/ux");
        assert_eq!(display_location(Path::new("/media/d"), home), "/media/d");
    }
}
