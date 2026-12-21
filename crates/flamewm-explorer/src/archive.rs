//! Archive actions delegated to the `ark` CLI. Actions are offered only when `ark` is executable on PATH.
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::jobs::CancellationToken;

/// Finds an executable named `ark` in a PATH-style list. Relative PATH entries are ignored.
#[must_use]
pub fn find_ark_in(path_var: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("ark"))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

#[must_use]
pub fn find_ark() -> Option<PathBuf> {
    find_ark_in(&std::env::var_os("PATH").unwrap_or_default())
}

/// Arguments for "Extract Here": extract into the archive's directory, in a subfolder when needed.
#[must_use]
pub fn extract_here_args(archive: &Path) -> Vec<OsString> {
    use std::os::unix::ffi::OsStrExt;
    let parent = archive
        .parent()
        .unwrap_or(Path::new("/"))
        .as_os_str()
        .to_owned();
    // A relative name that starts with '-' would be parsed as an option by the extractor; `./`
    // names the same file without changing what it refers to.
    let archive_arg = if archive.as_os_str().as_bytes().first() == Some(&b'-') {
        let mut prefixed = OsString::from("./");
        prefixed.push(archive.as_os_str());
        prefixed
    } else {
        archive.as_os_str().to_owned()
    };
    vec![
        "--batch".into(),
        "--autosubfolder".into(),
        "--destination".into(),
        parent,
        archive_arg,
    ]
}

/// Arguments for compressing absolute `items` into `archive` (created when missing).
/// Refuses empty input and relative paths so that option-like names cannot be injected.
pub fn compress_args(archive: &Path, items: &[PathBuf]) -> Result<Vec<OsString>, String> {
    if items.is_empty() {
        return Err("Nothing selected to compress".into());
    }
    if items.iter().any(|item| !item.is_absolute()) || !archive.is_absolute() {
        return Err("Compress needs absolute paths".into());
    }
    let mut args: Vec<OsString> = vec![
        "--batch".into(),
        "--add-to".into(),
        archive.as_os_str().to_owned(),
    ];
    args.extend(items.iter().map(|item| item.as_os_str().to_owned()));
    Ok(args)
}

/// Picks a non-existing archive name in `dir`: `<base>.zip`, then `<base> (2).zip`, and so on.
#[must_use]
pub fn unique_archive_name(dir: &Path, base: &str, extension: &str) -> PathBuf {
    let first = dir.join(format!("{base}.{extension}"));
    if first.symlink_metadata().is_err() {
        return first;
    }
    (2_u32..=u32::MAX)
        .map(|n| dir.join(format!("{base} ({n}).{extension}")))
        .find(|candidate| candidate.symlink_metadata().is_err())
        .unwrap_or(first)
}

/// Default archive base name: a single item keeps its name; several items become "Archive".
#[must_use]
pub fn default_archive_base(items: &[PathBuf]) -> String {
    match items {
        [only] => only
            .file_name()
            .unwrap_or(OsStr::new("Archive"))
            .to_string_lossy()
            .into_owned(),
        _ => "Archive".to_owned(),
    }
}

/// Suffixes the native extractor reads (the archiver's format table). `.rar`, `.jar` and `.deb` stay out.
const NATIVE_SUFFIXES: &[&str] = &[
    ".zip", ".7z", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz",
    ".tar.zst", ".tzst",
];

/// Whether the native extractor can open `path`, judged by its file name.
#[must_use]
pub fn is_native_archive(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    NATIVE_SUFFIXES.iter().any(|suffix| {
        name.len() >= suffix.len()
            && name
                .get(name.len() - suffix.len()..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
    })
}

/// Top-level names an archive writes, from its raw entry paths (the first normal component).
#[must_use]
pub fn top_level_names(entries: &[PathBuf]) -> Vec<OsString> {
    flamewm_archiver::top_level_names(entries.iter().map(PathBuf::as_path))
}

/// Where "Extract here" writes: `dir` itself when no top-level name exists there yet, otherwise a new
/// folder named after the archive (`<name>`, `<name> (2)`, ...) so no existing file is replaced.
#[must_use]
pub fn extract_here_destination(archive: &Path, dir: &Path, top_level: &[OsString]) -> PathBuf {
    if top_level
        .iter()
        .all(|name| dir.join(name).symlink_metadata().is_err())
    {
        return dir.to_path_buf();
    }
    // Raw bytes, not a lossy name: a non-UTF-8 archive name must keep its exact bytes in the folder.
    use std::os::unix::ffi::OsStrExt;
    let name = archive.file_name().unwrap_or_default().as_bytes();
    let cut = NATIVE_SUFFIXES
        .iter()
        .filter(|suffix| {
            name.len() >= suffix.len()
                && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
        })
        .map(|suffix| suffix.len())
        .max()
        .unwrap_or(0);
    let base = &name[..name.len() - cut];
    let base = if base.is_empty() {
        OsStr::new("Extracted")
    } else {
        OsStr::from_bytes(base)
    };
    let first = dir.join(base);
    if first.symlink_metadata().is_err() {
        return first;
    }
    (2_u32..=u32::MAX)
        .map(|n| {
            let mut numbered = base.to_os_string();
            numbered.push(format!(" ({n})"));
            dir.join(numbered)
        })
        .find(|candidate| candidate.symlink_metadata().is_err())
        .unwrap_or(first)
}

/// Status text of a cancelled "Extract here"; the UI compares against it to stay silent in notifications.
pub const EXTRACT_CANCELLED: &str = "Extraction cancelled";

/// Message for an encrypted archive. The explorer has no password prompt yet, so the user is pointed at Ark.
pub const ENCRYPTED_MESSAGE: &str = "Archive is encrypted: a password is needed, and Extract here cannot ask for one yet. Open it in Ark.";

// Stops the watcher on every exit path, including a panic while extracting: the scoped thread
// is joined before this function returns, so it must always be told to finish.
struct StopWatcher<'a> {
    finished: &'a AtomicBool,
    changed: &'a std::sync::Condvar,
}
impl Drop for StopWatcher<'_> {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::SeqCst);
        self.changed.notify_one();
    }
}

/// Extracts every entry of `archive` into its own folder, with the archiver's path-safety and caps.
/// `cancel` stops the job; `progress` receives archiver snapshots (bytes and entries). Encrypted
/// archives fail with `ENCRYPTED_MESSAGE` instead of prompting. A cancelled or failed run removes
/// only a destination it created itself (the archiver's rule).
pub fn extract_here(
    archive: &Path,
    cancel: &CancellationToken,
    progress: &mut dyn FnMut(flamewm_archiver::Progress),
) -> Result<PathBuf, String> {
    let dir = archive
        .parent()
        .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
    // The archiver polls its own token, so a watcher forwards the job's cancel intent to it.
    let token = flamewm_archiver::CancelToken::new();
    let finished = AtomicBool::new(false);
    let wake = Mutex::new(());
    let changed = std::sync::Condvar::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::SeqCst) {
                if cancel.is_cancelled() {
                    token.cancel();
                    break;
                }
                // A poisoned wake mutex only guards a unit value: keep watching.
                let guard = wake
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if finished.load(Ordering::SeqCst) {
                    break;
                }
                let _ = changed
                    .wait_timeout(guard, CANCEL_WATCH)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        });
        let stop = StopWatcher {
            finished: &finished,
            changed: &changed,
        };
        // Extracting in place never writes straight into the archive's folder: the archiver fills a
        // private hidden staging folder created by this job, and the finished top-level items are
        // then published with a no-replace rename. A failed or cancelled run removes only that
        // staging folder, which this job owns, so a same-named folder the user made meanwhile is
        // never touched. The destination policy runs inside the archiver's planning pass, so the
        // staging path is recorded here for the cleanup.
        let mut staging: Option<PathBuf> = None;
        let mut claim_error: Option<std::io::Error> = None;
        let result = {
            let mut choose = |top: &[OsString]| {
                let dest = extract_here_destination(archive, &dir, top);
                if dest == dir {
                    let stage = staging_folder(&dir);
                    // A claim that fails (an existing entry or a planted symlink at the stage path)
                    // must never be written into: the archiver is cancelled before its first write.
                    match std::fs::create_dir(&stage) {
                        Ok(()) => staging = Some(stage.clone()),
                        Err(error) => {
                            claim_error = Some(error);
                            token.cancel();
                        }
                    }
                    stage
                } else {
                    dest
                }
            };
            flamewm_archiver::extract_once(archive, &[], &mut choose, &token, progress)
        };
        drop(stop);
        if let Some(error) = claim_error {
            return Err(format!("Could not create the extraction folder: {error}"));
        }
        match result {
            Ok((dest, _)) => match staging {
                Some(stage) => publish_staged(&stage, &dir)
                    .map(|()| dir.clone())
                    .map_err(|error| format!("Could not move the extracted files: {error}")),
                None => Ok(dest),
            },
            Err(error) => {
                if let Some(stage) = &staging {
                    let _ = std::fs::remove_dir_all(stage);
                }
                Err(archive_text(&error))
            }
        }
    })
}

/// A hidden, job-unique folder next to the archive that receives an in-place extraction.
fn staging_folder(dir: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    dir.join(format!(".flamewm-extract-{}-{stamp}", std::process::id()))
}

/// Moves each top-level item of `stage` into `dir` without replacing anything: a name that exists by
/// now (made after the destination was chosen) gets ` (2)`, ` (3)`, ... appended. Whatever could not
/// be moved stays in `stage`, so nothing is deleted on an error.
fn publish_staged(stage: &Path, dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(stage)? {
        let entry = entry?;
        let from = entry.path();
        let name = entry.file_name();
        let mut to = dir.join(&name);
        let mut n = 1_u32;
        loop {
            let taken = match crate::jobs::rename_into(&from, &to, false) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => true,
                // No RENAME_NOREPLACE on this filesystem: publish only onto a free name.
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
                    ) =>
                {
                    if to.symlink_metadata().is_err() {
                        std::fs::rename(&from, &to)?;
                        break;
                    }
                    true
                }
                Err(error) => return Err(error),
            };
            if taken && n < 10_000 {
                n += 1;
                let mut numbered = name.clone();
                numbered.push(format!(" ({n})"));
                to = dir.join(numbered);
            } else {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
        }
    }
    let _ = std::fs::remove_dir(stage);
    Ok(())
}

/// Removes what a failed in-place extraction wrote: each top-level name under `dir`, without following
/// symlinks. Superseded by the staging folder in `extract_here`; kept for its pinned tests.
#[cfg_attr(not(test), allow(dead_code))]
pub fn discard_in_place_output(dir: &Path, top_level: &[OsString]) {
    for name in top_level {
        let path = dir.join(name);
        if let Ok(meta) = path.symlink_metadata() {
            let _ = if meta.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

/// Cancel-watch period: bounds how long a cancel takes to reach the archiver. The
/// watcher is woken by the condvar when the job finishes, so the period only
/// caps cancel latency: 100 ms is imperceptible and costs five times fewer wakes
/// than the old 20 ms tick over a long extraction.
const CANCEL_WATCH: Duration = Duration::from_millis(100);

/// User-facing text for an archiver failure. Encryption and cancellation get their own wording.
#[must_use]
pub fn archive_text(error: &flamewm_archiver::ArchiveError) -> String {
    match error {
        flamewm_archiver::ArchiveError::PasswordRequired => ENCRYPTED_MESSAGE.to_owned(),
        flamewm_archiver::ArchiveError::Cancelled => EXTRACT_CANCELLED.to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_here_is_offered_for_zip_7z_and_tar_family_by_extension() {
        for name in [
            "a.zip",
            "A.ZIP",
            "b.7z",
            "c.tar",
            "d.tar.gz",
            "e.tgz",
            "f.tar.bz2",
            "g.tbz2",
            "h.tar.xz",
            "i.txz",
            "j.tar.zst",
            "k.tzst",
        ] {
            assert!(
                is_native_archive(Path::new(&format!("/x/{name}"))),
                "{name}"
            );
        }
        for name in [
            "a.rar",
            "a.jar",
            "a.deb",
            "a.txt",
            "zip",
            "a.zip.txt",
            "a.gz",
        ] {
            assert!(
                !is_native_archive(Path::new(&format!("/x/{name}"))),
                "{name}"
            );
        }
    }

    #[test]
    fn archiver_errors_map_to_encryption_and_cancel_wording() {
        assert_eq!(
            archive_text(&flamewm_archiver::ArchiveError::PasswordRequired),
            ENCRYPTED_MESSAGE
        );
        assert_eq!(
            archive_text(&flamewm_archiver::ArchiveError::Cancelled),
            EXTRACT_CANCELLED
        );
        assert!(archive_text(&flamewm_archiver::ArchiveError::WrongPassword).contains("password"));
    }

    #[test]
    fn extract_here_menu_item_is_in_explorer_menu_markup() {
        let html = include_str!("../../../ui/explorer/explorer.html");
        assert!(html.contains(r#"id="menu-extracthere""#));
        assert!(html.contains(r#"data-action="explorer.menu.extracthere""#));
    }

    #[test]
    fn top_level_names_use_first_normal_component() {
        let entries = [
            PathBuf::from("./docs/a.txt"),
            PathBuf::from("docs/b.txt"),
            PathBuf::from("/abs/c.txt"),
            PathBuf::from("single.txt"),
        ];
        assert_eq!(
            top_level_names(&entries),
            vec![
                OsString::from("abs"),
                OsString::from("docs"),
                OsString::from("single.txt"),
            ]
        );
    }

    #[test]
    fn extract_here_destination_avoids_existing_top_level_names() {
        let dir = std::env::temp_dir().join(format!("flamewm-extract-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("bundle.tar.gz");
        let names = [OsString::from("notes.txt")];
        assert_eq!(extract_here_destination(&archive, &dir, &names), dir);
        std::fs::write(dir.join("notes.txt"), b"keep").unwrap();
        assert_eq!(
            extract_here_destination(&archive, &dir, &names),
            dir.join("bundle")
        );
        std::fs::create_dir(dir.join("bundle")).unwrap();
        assert_eq!(
            extract_here_destination(&archive, &dir, &names),
            dir.join("bundle (2)")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_in_place_extract_removes_its_top_level_output_only() {
        let root = std::env::temp_dir().join(format!("flamewm-discard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("folder");
        let outside = root.join("outside");
        std::fs::create_dir_all(dir.join("tree/inner")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("precious.txt"), b"keep").unwrap();
        std::fs::write(dir.join("tree/inner/partial.bin"), b"half").unwrap();
        std::fs::write(dir.join("unrelated.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        let names = [
            OsString::from("tree"),
            OsString::from("single.txt"),
            OsString::from("link"),
        ];
        std::fs::write(dir.join("single.txt"), b"partial").unwrap();

        discard_in_place_output(&dir, &names);

        assert!(!dir.join("tree").exists(), "partial folder is removed");
        assert!(!dir.join("single.txt").exists(), "partial file is removed");
        assert!(
            dir.join("link").symlink_metadata().is_err(),
            "symlink itself is removed"
        );
        assert_eq!(
            std::fs::read(outside.join("precious.txt")).unwrap(),
            b"keep"
        );
        assert_eq!(std::fs::read(dir.join("unrelated.txt")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_here_keeps_non_utf8_archive_base_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let dir = std::env::temp_dir().join(format!("flamewm-extract-raw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join(OsStr::from_bytes(b"a\xff.tar.gz"));
        let names = [OsString::from("notes.txt")];
        std::fs::write(dir.join("notes.txt"), b"keep").unwrap();
        let base = dir.join(OsStr::from_bytes(b"a\xff"));
        assert_eq!(extract_here_destination(&archive, &dir, &names), base);
        std::fs::create_dir(&base).unwrap();
        assert_eq!(
            extract_here_destination(&archive, &dir, &names),
            dir.join(OsStr::from_bytes(b"a\xff (2)"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_here_destinations_stay_unique_across_repeated_runs() {
        let dir = std::env::temp_dir().join(format!("flamewm-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("pack.zip");
        let names = [OsString::from("pack"), OsString::from("readme.txt")];
        // A clashing top-level name forces a new folder; each run must pick a name nobody holds yet.
        std::fs::write(dir.join("readme.txt"), b"keep").unwrap();
        let mut seen = Vec::new();
        for _ in 0..3 {
            let next = extract_here_destination(&archive, &dir, &names);
            assert!(next.symlink_metadata().is_err(), "{next:?} must be free");
            std::fs::create_dir(&next).unwrap();
            seen.push(next);
        }
        assert_eq!(
            seen,
            vec![dir.join("pack"), dir.join("pack (2)"), dir.join("pack (3)")]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ark_is_found_only_as_executable_absolute_path_entry() {
        let dir = std::env::temp_dir().join(format!("flamewm-ark-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let ark = bin.join("ark");
        std::fs::write(&ark, b"#!/bin/sh\n").unwrap();
        let path_var = std::env::join_paths([PathBuf::from("relative"), bin.clone()]).unwrap();
        assert_eq!(
            find_ark_in(&path_var),
            None,
            "non-executable file must not count"
        );
        std::fs::set_permissions(&ark, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_ark_in(&path_var), Some(ark.clone()));
        assert_eq!(find_ark_in(OsStr::new("")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_here_never_passes_a_dash_name_as_an_option() {
        let args = extract_here_args(Path::new("-rf.zip"));
        assert_eq!(args.last().unwrap(), &OsString::from("./-rf.zip"));
        let args = extract_here_args(Path::new("plain.zip"));
        assert_eq!(args.last().unwrap(), &OsString::from("plain.zip"));
    }

    #[test]
    fn extract_and_compress_arguments_are_structured() {
        let archive = Path::new("/home/u/Docs/bundle.zip");
        let args = extract_here_args(archive);
        assert_eq!(args.last().unwrap(), archive.as_os_str());
        assert!(args.contains(&OsString::from("/home/u/Docs")));
        assert!(compress_args(Path::new("/x/out.zip"), &[]).is_err());
        assert!(compress_args(Path::new("/x/out.zip"), &[PathBuf::from("-rf")]).is_err());
        let args = compress_args(
            Path::new("/x/out.zip"),
            &[PathBuf::from("/x/a"), PathBuf::from("/x/b")],
        )
        .unwrap();
        assert_eq!(args.len(), 5);
        assert_eq!(args[1], OsString::from("--add-to"));
    }

    #[test]
    fn archive_names_do_not_overwrite_existing_entries() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-archive-name-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            unique_archive_name(&dir, "Archive", "zip"),
            dir.join("Archive.zip")
        );
        std::fs::write(dir.join("Archive.zip"), b"").unwrap();
        assert_eq!(
            unique_archive_name(&dir, "Archive", "zip"),
            dir.join("Archive (2).zip")
        );
        assert_eq!(default_archive_base(&[PathBuf::from("/x/photo")]), "photo");
        assert_eq!(
            default_archive_base(&[PathBuf::from("/x/a"), PathBuf::from("/x/b")]),
            "Archive"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
