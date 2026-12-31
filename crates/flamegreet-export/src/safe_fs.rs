//! Root-side filesystem primitives. Input paths are walked one component at a time with
//! `openat(O_NOFOLLOW)`, so no symlink below the anchor is ever followed. Every file and directory
//! on the way must belong to the user and must not be group- or world-writable.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use rustix::fs::{Mode, OFlags, openat};

use crate::{ExportError, refuse};

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// `O_NONBLOCK` keeps a FIFO from blocking the open; the fstat check then refuses it.
fn file_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

/// Opens the home root. Its own path is admin-controlled (`/home`); only what is below it is untrusted.
pub(crate) fn open_anchor(root: &Path) -> Result<OwnedFd, ExportError> {
    Ok(rustix::fs::open(root, dir_flags(), Mode::empty()).map_err(io_err)?)
}

/// Opens `<anchor>/<user>`. The owner of that directory is the user's identity: it must not be root,
/// and the caller must match the request file's owner against it.
pub(crate) fn open_home(anchor: &OwnedFd, user: &OsStr) -> Result<(OwnedFd, u32), ExportError> {
    let file = File::from(openat(anchor, user, dir_flags(), Mode::empty()).map_err(io_err)?);
    let meta = file.metadata()?;
    if meta.uid() == 0 {
        return refuse("request owner is root");
    }
    check_dir(&meta, meta.uid())?;
    Ok((OwnedFd::from(file), meta.uid()))
}

/// Opens the regular file at `rel` below `home`, walking every directory with `O_NOFOLLOW`.
/// Symlinks, hard links (nlink > 1), devices, FIFOs and sockets are refused.
pub(crate) fn open_file(home: &OwnedFd, rel: &[&OsStr], owner: u32) -> Result<File, ExportError> {
    let Some((leaf, dirs)) = rel.split_last() else {
        return refuse("empty path");
    };
    let mut current: Option<OwnedFd> = None;
    for name in dirs {
        let parent: &OwnedFd = current.as_ref().unwrap_or(home);
        let dir = File::from(openat(parent, *name, dir_flags(), Mode::empty()).map_err(io_err)?);
        check_dir(&dir.metadata()?, owner)?;
        current = Some(OwnedFd::from(dir));
    }
    let parent: &OwnedFd = current.as_ref().unwrap_or(home);
    let file = File::from(openat(parent, *leaf, file_flags(), Mode::empty()).map_err(io_err)?);
    check_file(&file.metadata()?, owner)?;
    Ok(file)
}

/// Reads at most `max` bytes. The size is checked before reading and again after, so a file that
/// grows between the two cannot exceed the cap.
pub(crate) fn read_capped(file: &File, max: u64) -> Result<Vec<u8>, ExportError> {
    let len = file.metadata()?.len();
    if len > max {
        return refuse(format!("file is {len} bytes, the limit is {max}"));
    }
    let mut buf = Vec::with_capacity(len as usize);
    file.take(max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return refuse("file grew past the size limit while it was read");
    }
    Ok(buf)
}

/// The export directory itself must be a real, root-owned directory, not a symlink.
pub(crate) fn check_export_dir(dir: &Path, owner: u32) -> Result<(), ExportError> {
    // symlink_metadata does not follow, so a symlink here is seen as a symlink and refused.
    check_dir(&fs::symlink_metadata(dir)?, owner)
}

/// Writes `bytes` to `dir/name` through a temp file: write, fsync, rename over the final name, fsync
/// the directory. The greeter sees the old file or the new one, never a partial one. `create_new`
/// (`O_EXCL`) never follows a planted symlink, and `rename` replaces a symlink at the final name rather
/// than writing through it.
pub(crate) fn publish(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), ExportError> {
    let tmp = dir.join(format!("{name}.tmp"));
    remove_if_exists(&tmp)?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    out.set_permissions(Permissions::from_mode(0o644))?;
    out.write_all(bytes)?;
    out.sync_all()?;
    drop(out);
    fs::rename(&tmp, dir.join(name))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(crate) fn remove_if_exists(path: &Path) -> Result<(), ExportError> {
    // remove_file unlinks the entry itself and never follows a symlink.
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Removes every entry in the export directory. Symlinks are unlinked, never followed.
pub(crate) fn clear_dir(dir: &Path) -> Result<(), ExportError> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if fs::symlink_metadata(&path)?.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn check_dir(meta: &Metadata, owner: u32) -> Result<(), ExportError> {
    if !meta.file_type().is_dir() {
        return refuse("not a directory");
    }
    check_owner_mode(meta, owner)
}

fn check_file(meta: &Metadata, owner: u32) -> Result<(), ExportError> {
    if !meta.file_type().is_file() {
        return refuse("not a regular file (symlink, device, FIFO or socket)");
    }
    if meta.nlink() != 1 {
        return refuse("hard-linked file");
    }
    check_owner_mode(meta, owner)
}

fn check_owner_mode(meta: &Metadata, owner: u32) -> Result<(), ExportError> {
    if meta.uid() != owner {
        return refuse("not owned by the user");
    }
    if meta.mode() & 0o022 != 0 {
        return refuse("group- or world-writable");
    }
    Ok(())
}

fn io_err(errno: rustix::io::Errno) -> io::Error {
    io::Error::from(errno)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::testutil::Scratch;

    #[test]
    fn read_capped_refuses_oversized_input() {
        let s = Scratch::new("cap");
        let p = s.0.join("x");
        fs::write(&p, [0u8; 16]).unwrap();
        assert!(read_capped(&File::open(&p).unwrap(), 8).is_err());
        assert_eq!(read_capped(&File::open(&p).unwrap(), 16).unwrap().len(), 16);
    }

    #[test]
    fn publish_replaces_planted_symlinks_without_following_them() {
        let s = Scratch::new("publish");
        let victim = s.0.join("victim");
        fs::write(&victim, b"keep").unwrap();
        symlink(&victim, s.0.join("lock.toml")).unwrap();
        symlink(&victim, s.0.join("lock.toml.tmp")).unwrap();
        publish(&s.0, "lock.toml", b"new").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(fs::read(s.0.join("lock.toml")).unwrap(), b"new");
        assert!(!s.0.join("lock.toml.tmp").exists());
    }

    #[test]
    fn clear_dir_unlinks_symlinks_and_removes_subdirectories() {
        let s = Scratch::new("clear");
        let victim = s.0.join("victim");
        fs::write(&victim, b"keep").unwrap();
        let export = s.0.join("export");
        fs::create_dir_all(export.join("sub")).unwrap();
        fs::write(export.join("sub/a"), b"x").unwrap();
        symlink(&victim, export.join("link")).unwrap();
        clear_dir(&export).unwrap();
        assert_eq!(fs::read_dir(&export).unwrap().count(), 0);
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
    }
}
