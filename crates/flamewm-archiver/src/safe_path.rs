//! Path-safety rules applied to every archive entry name and every write target.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, mkdirat, openat, statat};
use rustix::io::Errno;

use crate::error::{ArchiveError, Result};

/// Normalises an entry name to a relative path.
///
/// Rejects `..`, root and drive prefixes. `Ok(None)` means the name names the destination itself
/// (for example `./`) and nothing should be written for it.
pub fn sanitize(entry: &Path) -> Result<Option<PathBuf>> {
    // Length of the normalised name: every part plus one separator between parts.
    let mut normalized = 0usize;
    for component in entry.components() {
        match component {
            Component::Normal(part) => {
                // A NUL or an over-long component can never be created: refuse it while planning,
                // not after earlier entries were already written.
                let bytes = part.as_encoded_bytes();
                if bytes.contains(&0) || bytes.len() > 255 {
                    return Err(ArchiveError::UnsafePath(entry.to_path_buf()));
                }
                normalized += bytes.len() + usize::from(normalized != 0);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ArchiveError::UnsafePath(entry.to_path_buf()));
            }
        }
    }
    if normalized == 0 {
        return Ok(None);
    }
    // Normalising only ever drops bytes, so equal length means the name is already clean.
    if normalized == entry.as_os_str().len() {
        return Ok(Some(entry.to_path_buf()));
    }
    let mut out = PathBuf::with_capacity(normalized);
    out.extend(
        entry
            .components()
            .filter(|component| matches!(component, Component::Normal(_))),
    );
    Ok(Some(out))
}

/// Rejects symlinks in existing components. This is a path check; the writes that follow go through
/// the directory handles below, which do not re-resolve the path.
pub fn reject_symlinks(dest: &Path, rel: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in dest.components().chain(rel.components()) {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(ArchiveError::UnsafePath(rel.to_path_buf()));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

/// Splits a relative path into its parent directory and final name. A path without a final name
/// (empty, or ending in `..`) is unsafe.
pub fn split_leaf(rel: &Path) -> Result<(&Path, &OsStr)> {
    match (rel.parent(), rel.file_name()) {
        (Some(parent), Some(name)) => Ok((parent, name)),
        _ => Err(ArchiveError::UnsafePath(rel.to_path_buf())),
    }
}

/// Opens the destination root as a directory handle. Entry writes resolve against this handle, so
/// a later swap of the path cannot redirect them. The caller runs `reject_symlinks` over the path
/// first; this call refuses a symlink at the final component.
pub fn open_dir(dest: &Path) -> Result<OwnedFd> {
    openat(CWD, dest, dir_flags(), Mode::empty()).map_err(errno)
}

/// Opens the directory `rel` beneath `base`, one component at a time, never following a symlink.
/// Missing components are created when `create` is set. An empty `rel` gives a new handle to `base`.
pub fn open_dir_beneath(base: BorrowedFd<'_>, rel: &Path, create: bool) -> Result<OwnedFd> {
    walk_dirs(base, rel, create, None)
}

/// Like `open_dir_beneath` with creation on, and records every directory it creates in `made`
/// (relative to `base`, shallowest first) once the creation succeeds.
pub fn create_dir_beneath(
    base: BorrowedFd<'_>,
    rel: &Path,
    made: &mut Vec<PathBuf>,
) -> Result<OwnedFd> {
    walk_dirs(base, rel, true, Some(made))
}

fn walk_dirs(
    base: BorrowedFd<'_>,
    rel: &Path,
    create: bool,
    mut made: Option<&mut Vec<PathBuf>>,
) -> Result<OwnedFd> {
    let mut current = base.try_clone_to_owned()?;
    let mut walked = PathBuf::new();
    for part in rel.components() {
        let Component::Normal(name) = part else {
            return Err(ArchiveError::UnsafePath(rel.to_path_buf()));
        };
        walked.push(name);
        current = open_child_dir(
            current.as_fd(),
            name,
            rel,
            &walked,
            create,
            made.as_deref_mut(),
        )?;
    }
    Ok(current)
}

/// Opens (and, when `create` is set, makes) one directory `name` under `parent`. `walked` is the
/// path of that directory relative to the walk's base, used for the creation record.
fn open_child_dir(
    parent: BorrowedFd<'_>,
    name: &OsStr,
    rel: &Path,
    walked: &Path,
    create: bool,
    made: Option<&mut Vec<PathBuf>>,
) -> Result<OwnedFd> {
    match openat(parent, name, dir_flags(), Mode::empty()) {
        Ok(fd) => Ok(fd),
        Err(Errno::NOENT) if create => {
            match mkdirat(parent, name, Mode::from_raw_mode(0o777)) {
                Ok(()) => {
                    if let Some(list) = made {
                        list.push(walked.to_path_buf());
                    }
                }
                Err(Errno::EXIST) => {}
                Err(err) => return Err(refused(parent, name, rel, err)),
            }
            openat(parent, name, dir_flags(), Mode::empty())
                .map_err(|err| refused(parent, name, rel, err))
        }
        Err(err) => Err(refused(parent, name, rel, err)),
    }
}

/// Flags for a directory handle: it must be a directory, and a symlink in the final position is
/// opened as the link itself rather than followed.
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// Maps a failed open of `name` under `parent`. A symlink in that position is refused as an unsafe
/// path whatever errno the open returned (`ENOTDIR` or `ELOOP`, depending on the kernel); any other
/// failure stays an I/O error.
fn refused(parent: BorrowedFd<'_>, name: &OsStr, rel: &Path, err: Errno) -> ArchiveError {
    if is_symlink(parent, name) {
        ArchiveError::UnsafePath(rel.to_path_buf())
    } else {
        errno(err)
    }
}

fn is_symlink(parent: BorrowedFd<'_>, name: &OsStr) -> bool {
    statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink)
}

pub(crate) fn errno(err: Errno) -> ArchiveError {
    ArchiveError::Io(io::Error::from(err))
}
