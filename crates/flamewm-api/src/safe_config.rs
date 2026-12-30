//! Bounded reads and quarantine for small `FlameWM` config files.
//!
//! An oversized, non-UTF-8 or unparsable file is renamed aside to
//! `<stem>.corrupt-<epoch>[.<n>].<ext>` and the caller runs on defaults with one stderr notice.
//! An I/O error (EMFILE, EIO, EACCES) proves nothing about the bytes: the file stays in place, the
//! caller runs on defaults, and a save is refused rather than overwriting it. EACCES is not treated
//! as temporary; the refusal holds for as long as the file cannot be read.
//! Bad bytes are never overwritten: a save quarantines an invalid file before it writes.
//! Only the newest [`KEEP_QUARANTINED`] copies per file are kept.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::user_dirs::current_uid;

/// Upper bound for a config snapshot. A larger file is a fault, never read into memory whole.
pub const MAX_CONFIG_BYTES: u64 = 256 * 1024;

/// Quarantine copies kept per config file; older copies are removed after a new quarantine.
pub const KEEP_QUARANTINED: usize = 4;

/// Linux `O_NOFOLLOW` for this target. The value is ABI-specific (libc `linux_like/linux`):
/// arm, aarch64 and powerpc64 use `0o100_000` (0x8000); x86, x86_64, riscv64, s390x, mips64,
/// sparc64 and loongarch64 use `0o400_000` (0x20000). Other targets get `0` and rely on the
/// caller's symlink pre-check.
pub const O_NOFOLLOW: i32 = if !cfg!(target_os = "linux") {
    0
} else if cfg!(any(
    target_arch = "arm",
    target_arch = "aarch64",
    target_arch = "powerpc",
    target_arch = "powerpc64",
)) {
    0o100_000
} else if cfg!(any(
    target_arch = "x86",
    target_arch = "x86_64",
    target_arch = "riscv64",
    target_arch = "s390x",
    target_arch = "mips64",
    target_arch = "sparc64",
    target_arch = "loongarch64",
)) {
    0o400_000
} else {
    0
};

/// Minimum age of an orphaned `<file>.<pid>.<seq>.tmp` before the startup sweep may remove it.
pub const ORPHAN_TEMP_MIN_AGE: Duration = Duration::from_secs(10 * 60);

/// Why a config file could not be used as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    NotFound,
    /// The entry is not a regular file, so the file itself is at fault.
    Unreadable,
    NotUtf8,
    TooLarge,
    /// An I/O error that says nothing about the bytes (EMFILE, EIO, EACCES, ...). The file is left
    /// in place: callers run on defaults, never quarantine it, and refuse to overwrite it.
    Io,
}

/// Human reason text for a read failure, used in the notice line.
#[must_use]
pub fn failure_reason(failure: ReadFailure) -> &'static str {
    match failure {
        ReadFailure::NotFound => "missing",
        ReadFailure::Unreadable => "unreadable",
        ReadFailure::NotUtf8 => "not UTF-8",
        ReadFailure::TooLarge => "too large",
        ReadFailure::Io => "could not be read (I/O error)",
    }
}

/// Opens `path` for reading and accepts only a regular file. `O_NONBLOCK` makes opening a FIFO with
/// no writer (a planted `*.desktop` or config name) return at once instead of blocking this thread
/// forever; a regular file ignores the flag. The type check runs on the opened handle, so a name
/// swapped for a FIFO after a `stat` cannot slip through.
pub fn open_regular_file(path: &Path) -> io::Result<fs::File> {
    const O_NONBLOCK: i32 = 0o4000;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// Read at most one byte past the limit so an oversized file is detected without loading it whole.
pub fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = open_regular_file(path)?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Decode bytes that were already read. No IO side effects, so the mapping is unit-testable.
pub fn decode_read(bytes: io::Result<Vec<u8>>) -> Result<String, ReadFailure> {
    match bytes {
        Ok(bytes) if bytes.len() as u64 > MAX_CONFIG_BYTES => Err(ReadFailure::TooLarge),
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| ReadFailure::NotUtf8),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(ReadFailure::NotFound),
        // `open_regular_file` reports a non-regular entry as InvalidData: the file itself is wrong.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Err(ReadFailure::Unreadable),
        // Any other I/O error (EMFILE, EIO, EACCES, EINTR, ...) is no evidence of bad bytes.
        Err(_) => Err(ReadFailure::Io),
    }
}

/// Read a config file as bounded UTF-8 text.
pub fn read_text(path: &Path) -> Result<String, ReadFailure> {
    decode_read(read_bounded(path))
}

/// Current Unix time in whole seconds; `0` if the clock is before the epoch.
#[must_use]
pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Candidate quarantine path for a corrupt file, in the same directory as the original.
///
/// `attempt` disambiguates same-second collisions without overwriting an earlier quarantine.
/// Pure: no filesystem access.
#[must_use]
pub fn corrupt_name(path: &Path, epoch_secs: u64, attempt: u16) -> Option<PathBuf> {
    let stem = path.file_stem()?;
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let mut name = stem.to_os_string();
    name.push(format!(".corrupt-{epoch_secs}"));
    if attempt > 0 {
        name.push(format!(".{attempt}"));
    }
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    Some(parent.join(name))
}

/// Move the unusable file aside without ever overwriting an earlier quarantine.
pub fn quarantine(path: &Path, epoch_secs: u64) -> io::Result<PathBuf> {
    // Never rename a directory, device, FIFO or symlink into a quarantine name.
    // In particular, the rename fallback can otherwise move an entire directory.
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to quarantine a non-regular config file",
        ));
    }
    for attempt in 0..=u16::MAX {
        let candidate = corrupt_name(path, epoch_secs, attempt).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "config quarantine path must name a file",
            )
        })?;
        match move_no_replace(path, &candidate) {
            Ok(()) => {
                prune_quarantine(path);
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free config quarantine name",
    ))
}

/// Move `from` to `to`, failing with `AlreadyExists` instead of replacing `to`. `rename(2)` would
/// silently replace a copy another process made in the meantime, so a hard link (atomic and
/// no-replace) is used first. Filesystems without hard links fall back to a check then a rename.
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => match fs::remove_file(from) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(to);
                Err(error)
            }
        },
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => {
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "config quarantine name is taken",
                ));
            }
            fs::rename(from, to)
        }
    }
}

/// Keep the newest [`KEEP_QUARANTINED`] `<stem>.corrupt-*` siblings by (epoch, attempt). Deletion
/// failures are ignored: retention must never fail a load or a save.
fn prune_quarantine(path: &Path) {
    let Some(stem) = path.file_stem() else {
        return;
    };
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Match on raw name bytes: a lossy name could equal a different file's quarantine copy and
    // get it pruned.
    let prefix = [stem.as_bytes(), &b".corrupt-"[..]].concat();
    let suffix = path
        .extension()
        .map(|extension| [&b"."[..], extension.as_bytes()].concat());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut copies: Vec<(u64, u16, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_name = entry.file_name();
            let rest = file_name.as_bytes().strip_prefix(prefix.as_slice())?;
            let rest = match &suffix {
                Some(suffix) => rest.strip_suffix(suffix.as_slice())?,
                None => rest,
            };
            let rest = std::str::from_utf8(rest).ok()?;
            let mut parts = rest.splitn(2, '.');
            let epoch = parts.next()?.parse::<u64>().ok()?;
            let attempt = match parts.next() {
                Some(attempt) => attempt.parse::<u16>().ok()?,
                None => 0,
            };
            Some((epoch, attempt, entry.path()))
        })
        .collect();
    copies.sort_unstable_by_key(|a| std::cmp::Reverse((a.0, a.1)));
    for (_, _, old) in copies.into_iter().skip(KEEP_QUARANTINED) {
        let _ = fs::remove_file(old);
    }
}

/// Quarantine an unusable file and build its single stderr notice; the caller logs it.
#[must_use]
pub fn quarantine_and_warn(path: &Path, cause: &str, blast_radius: &str) -> String {
    let preserved = match quarantine(path, now_epoch_secs()) {
        Ok(backup) => format!("preserved at {}", backup.display()),
        Err(_) => "preservation failed".to_owned(),
    };
    format!(
        "flamewm: {} {cause}; {preserved}; using defaults; blast radius: {blast_radius}",
        path.display()
    )
}

/// Notice for a file that failed with an I/O error. Nothing is moved or rewritten.
#[must_use]
pub fn io_failure_warn(path: &Path, blast_radius: &str) -> String {
    format!(
        "flamewm: {} could not be read (I/O error); not quarantined, using defaults; saving is refused while it cannot be read; blast radius: {blast_radius}",
        path.display()
    )
}

/// Load a config file, degrading to `T::default()` on every failure.
///
/// A missing file is silent. An I/O failure prints one notice and leaves the file in place. Any
/// other read failure, or a `parse` error, quarantines the file and prints one notice naming
/// `blast_radius`.
pub fn load_or_default<T: Default, E>(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<T, E>,
    blast_radius: &str,
) -> T {
    match read_text(path) {
        Ok(text) => {
            if let Ok(value) = parse(&text) {
                value
            } else {
                crate::diag_eprintln!("{}", quarantine_and_warn(path, "unparsable", blast_radius));
                T::default()
            }
        }
        Err(ReadFailure::NotFound) => T::default(),
        Err(ReadFailure::Io) => {
            crate::diag_eprintln!("{}", io_failure_warn(path, blast_radius));
            T::default()
        }
        Err(failure) => {
            crate::diag_eprintln!(
                "{}",
                quarantine_and_warn(path, failure_reason(failure), blast_radius)
            );
            T::default()
        }
    }
}

/// Call before writing a config file. A missing or valid file passes. An invalid file is
/// quarantined first, so the save never overwrites the bad bytes. A file that cannot be read because
/// of an I/O error is neither quarantined nor overwritten: its bytes are unknown, so the save is
/// refused. If quarantine fails the error is returned and the caller must not write.
pub fn quarantine_before_save(path: &Path, is_valid: impl FnOnce(&str) -> bool) -> io::Result<()> {
    match read_text(path) {
        Err(ReadFailure::NotFound) => Ok(()),
        Ok(text) if is_valid(&text) => Ok(()),
        Err(ReadFailure::Io) => Err(io::Error::other(
            "config could not be read (I/O error); refusing to overwrite it",
        )),
        _ => quarantine(path, now_epoch_secs()).map(|_| ()),
    }
}

/// Collision counter for unique sibling temps owned by this process.
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Write `text` to `path` atomically: a unique sibling temp is created with mode `0600`, fully
/// written and `sync_all`ed, then renamed over `path`; the parent directory is `sync_all`ed on a
/// best-effort basis so the rename entry is durable.
///
/// An existing file whose bounded text already equals `text` is left untouched, so repeated saves
/// of an unchanged value do not rewrite (and do not churn the inode or mtime) once the file is private. A file that is
/// missing, oversized or not UTF-8 falls through to the crash-safe path.
///
/// `create_new` means a competing writer's temp is never reused and readers only ever observe a
/// whole file. Directory fsync is deliberately best effort: some filesystems reject it, and a
/// rejection must not fail an otherwise committed write. The rename has already happened by then,
/// so callers that treat `Err` as "nothing written" (e.g. `prefs::save`) must not see an error for a
/// committed write; one caller even ignores the result on purpose
/// (`flamewm-terminal/src/suggest.rs`). The write-temp-rename and fsync policy is ported from
/// `.vendor/kensaku-master/src-tauri/src/config.rs:500-526`.
///
/// An existing file keeps its permission bits, and a symlink is written through: the link stays
/// and the file it names is replaced (see [`write_destination`]).
pub fn atomic_write_text(path: &Path, text: &str) -> io::Result<()> {
    write_atomic(path, text, false)
}

/// Like [`atomic_write_text`], but the file always ends up `0600`, even when an existing file was
/// loosened to group or world access. Use it for secrets and private state (tokens, chat logs,
/// usage history) that must never stay readable by other users.
pub fn atomic_write_private(path: &Path, text: &str) -> io::Result<()> {
    write_atomic(path, text, true)
}

fn write_atomic(path: &Path, text: &str, private: bool) -> io::Result<()> {
    let (target, existing_mode) = write_destination(path)?;
    let mode = if private { Some(0o600) } else { existing_mode };
    if target.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "atomic write path must name a file",
        ));
    }
    // One bounded read serves both checks below. Bytes that cannot be read because of an I/O error
    // are unknown, so they are never replaced.
    let existing = read_text(&target);
    if matches!(existing, Err(ReadFailure::Io)) {
        return Err(io::Error::other(
            "refusing to overwrite a config file that could not be read (I/O error)",
        ));
    }
    // A group- or world-accessible file is rewritten even when the text is unchanged: every file
    // this writes is created 0600, and config files can hold secrets (API keys).
    let owner_only = fs::metadata(&target).is_ok_and(|meta| {
        // No group or world bits: the low six mode bits are all clear.
        meta.mode().trailing_zeros() >= 6
    });
    if owner_only && matches!(&existing, Ok(current) if current == text) {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mode = mode.map_or(FileMode::Create(0o600), FileMode::Exact);
    replace_file_bytes(&target, text.as_bytes(), mode, Durability::FileAndDir)
}

/// Permission bits of a file written by [`replace_file`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileMode {
    /// Passed to `open(2)`, so the umask applies. `Create(0o666)` behaves like `File::create`.
    Create(u32),
    /// Set on the temp after writing, whatever the umask says. The temp starts as `0600`.
    Exact(u32),
}

/// How much [`replace_file`] flushes to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// No fsync, for caches and state that may be lost on a power cut. Readers still never see a
    /// half-written file.
    None,
    /// The file is synced before the rename.
    File,
    /// [`Durability::File`], then a best-effort sync of the parent directory.
    FileAndDir,
    /// [`Durability::File`], then a sync of the parent directory whose failure is returned, although
    /// the new file is already in place.
    FileAndDirStrict,
}

/// Atomically replaces `path` with what `fill` writes: a unique `<file>.<pid>.<seq>.tmp` sibling is
/// created exclusively, filled, then renamed over `path`. A failure removes the temp.
///
/// Symlinks are never followed: a link at `path` is replaced by the new file and its target is left
/// alone. The parent directory must exist. No existing content or mode is consulted; use
/// [`atomic_write_text`] for config files that need that.
pub fn replace_file(
    path: &Path,
    mode: FileMode,
    durability: Durability,
    fill: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let Some(file_name) = path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "atomic write path must name a file",
        ));
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let open_mode = match mode {
        FileMode::Create(mode) => mode,
        FileMode::Exact(_) => 0o600,
    };
    for _ in 0..16 {
        let mut temp_name = file_name.to_os_string();
        temp_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = parent.join(temp_name);
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(open_mode)
            .open(&temp)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = (|| {
            fill(&mut file)?;
            if let FileMode::Exact(mode) = mode {
                file.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            if durability != Durability::None {
                file.sync_all()?;
            }
            drop(file);
            fs::rename(&temp, path)
        })();
        if let Err(error) = result {
            if let Err(cleanup) = fs::remove_file(&temp)
                && cleanup.kind() != io::ErrorKind::NotFound
            {
                crate::diag_eprintln!(
                    "flamewm: {} temporary file not removed: {cleanup}",
                    temp.display()
                );
            }
            return Err(error);
        }
        match durability {
            Durability::FileAndDir => {
                if let Ok(directory) = fs::File::open(parent) {
                    let _ = directory.sync_all();
                }
            }
            Durability::FileAndDirStrict => fs::File::open(parent)?.sync_all()?,
            Durability::None | Durability::File => {}
        }
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve a unique atomic-write temporary file",
    ))
}

/// [`replace_file`] for content already in memory.
pub fn replace_file_bytes(
    path: &Path,
    bytes: &[u8],
    mode: FileMode,
    durability: Durability,
) -> io::Result<()> {
    replace_file(path, mode, durability, |file| file.write_all(bytes))
}

/// Where an atomic write lands, and the permission bits an existing file keeps (`None` for a new
/// file, which gets the private 0600 default).
///
/// A symlink resolves to the regular file it names when the current user owns that file, so the
/// link survives the rename (dotfile managers link configs into a repository). A dangling link,
/// or a link to a non-regular or foreign-owned file, is refused. A plain existing file is kept
/// as is.
fn write_destination(path: &Path) -> io::Result<(PathBuf, Option<u32>)> {
    let link = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((path.to_path_buf(), None));
        }
        Err(error) => return Err(error),
    };
    let (target, meta) = if link.file_type().is_symlink() {
        let resolved = fs::canonicalize(path).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to write through a dangling symlink",
            )
        })?;
        let meta = fs::metadata(&resolved)?;
        if !meta.is_file() || current_uid() != Some(meta.uid()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to write through a symlink to a file this user does not own",
            ));
        }
        (resolved, meta)
    } else if !link.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to write to a non-regular config file",
        ));
    } else {
        (path.to_path_buf(), link)
    };
    Ok((target, Some(meta.mode() & 0o777)))
}

/// Owner pid of a `<target>.<pid>.<seq>.tmp` temp, or `None` for any other name. Pure.
fn temp_owner(name: &std::ffi::OsStr, target: &std::ffi::OsStr) -> Option<u32> {
    let rest = name
        .as_bytes()
        .strip_prefix(target.as_bytes())?
        .strip_prefix(b".")?
        .strip_suffix(b".tmp")?;
    let rest = std::str::from_utf8(rest).ok()?;
    let (pid, sequence) = rest.split_once('.')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(pid) || !digits(sequence) {
        return None;
    }
    pid.parse().ok()
}

/// True while `pid` names a live process. Linux `/proc` is the liveness probe; without `/proc`
/// nothing can be proven dead, so the answer is `true`.
fn pid_alive(pid: u32) -> bool {
    if !Path::new("/proc/self").exists() {
        return true;
    }
    Path::new("/proc").join(pid.to_string()).exists()
}

/// Remove orphaned `<file>.<pid>.<seq>.tmp` siblings of `path` left by an interrupted write.
///
/// A temp is removed only when its pid is dead (not `self_pid`, not `0`, no `/proc` entry), it is a
/// regular file, and it is at least [`ORPHAN_TEMP_MIN_AGE`] old as of `now`. Other names are never
/// touched. Returns how many files were removed. Best effort: every error is skipped.
#[must_use]
pub fn sweep_orphaned_temps(path: &Path, self_pid: u32, now: SystemTime) -> usize {
    let Some(file_name) = path.file_name() else {
        return 0;
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = temp_owner(&name, file_name) else {
            continue;
        };
        if pid == self_pid || pid == 0 || pid_alive(pid) {
            continue;
        }
        // `DirEntry::metadata` does not follow symlinks, so a planted link is never removed here.
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let old_enough = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= ORPHAN_TEMP_MIN_AGE);
        if meta.is_file() && old_enough && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod replace_file_tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-replace-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn replaces_bytes_with_exact_mode_and_no_leftover() {
        let dir = dir("bytes");
        let path = dir.join("state");
        fs::write(&path, b"old").unwrap();
        for durability in [
            Durability::None,
            Durability::File,
            Durability::FileAndDir,
            Durability::FileAndDirStrict,
        ] {
            replace_file_bytes(&path, b"\xffnew", FileMode::Exact(0o640), durability).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"\xffnew");
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
            assert_eq!(entries(&dir), 1);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_destination_symlink_is_replaced_not_followed() {
        let dir = dir("symlink");
        let victim = dir.join("victim");
        let link = dir.join("link");
        fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        replace_file_bytes(&link, b"new", FileMode::Create(0o600), Durability::None).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(fs::symlink_metadata(&link).unwrap().is_file());
        assert_eq!(fs::read(&link).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_fill_keeps_the_old_file_and_removes_the_temp() {
        let dir = dir("fail");
        let path = dir.join("state");
        fs::write(&path, b"old").unwrap();
        let result = replace_file(&path, FileMode::Create(0o600), Durability::File, |file| {
            file.write_all(b"half")?;
            Err(io::Error::other("disk full"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(entries(&dir), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_owner_accepts_only_the_exact_temp_shape() {
        let target = std::ffi::OsStr::new("settings.toml");
        let owner = |name: &str| temp_owner(std::ffi::OsStr::new(name), target);
        assert_eq!(owner("settings.toml.42.7.tmp"), Some(42));
        assert_eq!(owner("settings.toml.x.7.tmp"), None);
        assert_eq!(owner("settings.toml.+42.7.tmp"), None);
        assert_eq!(owner("settings.toml.42.tmp"), None);
        assert_eq!(owner("settings.toml.42.7.bak"), None);
        assert_eq!(owner("settings.toml.corrupt-1.tmp"), None);
        assert_eq!(owner("other.42.7.tmp"), None);
    }

    #[test]
    fn sweep_removes_only_old_temps_of_dead_pids() {
        let dir = temp_dir("sweep");
        let path = dir.join("settings.toml");
        let dead = u32::MAX - 1;
        let dead_temp = dir.join(format!("settings.toml.{dead}.3.tmp"));
        let live_temp = dir.join(format!("settings.toml.{}.4.tmp", std::process::id()));
        let other = dir.join(format!("other.toml.{dead}.5.tmp"));
        for file in [&dead_temp, &live_temp, &other] {
            fs::write(file, b"partial").expect("write fixture");
        }

        // Too young: nothing is removed yet.
        assert_eq!(
            sweep_orphaned_temps(&path, std::process::id(), SystemTime::now()),
            0
        );
        assert!(dead_temp.exists());

        // Old enough: only this file's temp of a dead pid goes.
        let later = SystemTime::now() + ORPHAN_TEMP_MIN_AGE + Duration::from_secs(1);
        assert_eq!(sweep_orphaned_temps(&path, std::process::id(), later), 1);
        assert!(!dead_temp.exists());
        assert!(live_temp.exists(), "a live pid's temp is never removed");
        assert!(other.exists(), "another file's temp is never removed");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn quarantine_and_writes_leave_directories_and_symlinks_untouched() {
        let dir = temp_dir("non-regular");
        let target = dir.join("settings.conf");
        fs::create_dir(&target).expect("create directory");
        fs::write(target.join("keep"), "data").expect("write marker");
        let link = dir.join("linked.conf");
        std::os::unix::fs::symlink(&target, &link).expect("create link");
        for path in [&target, &link] {
            assert!(quarantine_before_save(path, |_| false).is_err());
            assert!(atomic_write_text(path, "replacement").is_err());
        }
        assert_eq!(
            fs::read_to_string(target.join("keep")).expect("marker"),
            "data"
        );
        assert!(fs::symlink_metadata(&link).expect("link").is_symlink());
        fs::remove_dir_all(dir).expect("remove fixture");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "flamewm-safe-config-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn quarantine_keeps_only_newest_copies() {
        let dir = temp_dir("retention");
        let path = dir.join("widget.conf");
        for step in 0..6u64 {
            fs::write(&path, b"\xff\xfe junk").expect("write bad file");
            quarantine(&path, 100 + step).expect("quarantine");
        }
        let mut kept: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("widget.corrupt-"))
            .collect();
        kept.sort();
        assert_eq!(KEEP_QUARANTINED, 4);
        assert_eq!(kept.len(), KEEP_QUARANTINED);
        assert!(kept.contains(&"widget.corrupt-105.conf".to_owned()));
        assert!(kept.contains(&"widget.corrupt-102.conf".to_owned()));
        assert!(!kept.contains(&"widget.corrupt-101.conf".to_owned()));
        assert!(!kept.contains(&"widget.corrupt-100.conf".to_owned()));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn move_no_replace_never_overwrites_an_existing_name() {
        let dir = temp_dir("no-replace");
        let from = dir.join("widget.conf");
        let to = dir.join("widget.corrupt-100.conf");
        fs::write(&from, b"bad bytes").expect("write source");
        fs::write(&to, b"earlier copy").expect("write target");

        let error = move_no_replace(&from, &to).expect_err("an existing name must be refused");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).expect("read target"), b"earlier copy");
        assert_eq!(fs::read(&from).expect("read source"), b"bad bytes");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn quarantine_and_warn_reports_one_notice_and_preserves_bad_bytes() {
        let dir = temp_dir("quarantine-notice");
        let path = dir.join("widget.conf");
        fs::write(&path, b"\xff\xfe junk").expect("write bad file");

        let notice = quarantine_and_warn(&path, "unparsable", "custom settings");

        assert!(
            notice.starts_with(&format!("flamewm: {}", path.display())),
            "the notice must name the file: {notice}"
        );
        assert!(notice.contains("unparsable"), "{notice}");
        assert!(notice.contains("using defaults"), "{notice}");
        assert!(notice.contains("custom settings"), "{notice}");
        assert!(!path.exists(), "the unusable file must be moved away");
        let kept = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("widget.corrupt-")
            });
        assert!(kept, "a quarantined copy must remain");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn quarantine_before_save_preserves_bad_bytes_and_passes_valid_file() {
        let dir = temp_dir("before-save");
        let path = dir.join("widget.conf");
        fs::write(&path, b"not-a-number\n").expect("write bad file");

        quarantine_before_save(&path, |text| text.trim().parse::<usize>().is_ok())
            .expect("quarantine bad bytes");
        assert!(
            !path.exists(),
            "a bad file must not survive at the live path"
        );
        let kept = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("widget.corrupt-")
            });
        assert!(kept, "a quarantined copy must remain");

        // A valid file is left untouched so the caller may overwrite it normally.
        fs::write(&path, b"7\n").expect("write valid file");
        quarantine_before_save(&path, |text| text.trim().parse::<usize>().is_ok())
            .expect("valid file passes");
        assert_eq!(
            fs::read(&path).expect("read valid file"),
            b"7\n",
            "a valid file must not be quarantined"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_write_replaces_whole_file_keeping_mode_and_no_temp_left() {
        let dir = temp_dir("atomic-write");
        let path = dir.join("settings.conf");
        fs::write(&path, b"old contents that must disappear").expect("old file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("old mode");

        atomic_write_text(&path, "new contents").expect("atomic write");

        assert_eq!(
            fs::read_to_string(&path).expect("read back"),
            "new contents"
        );
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "an existing file keeps its mode");
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temp may survive: {leftovers:?}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_write_creates_new_file_0600() {
        let dir = temp_dir("atomic-write-new");
        let path = dir.join("fresh.conf");

        atomic_write_text(&path, "fresh").expect("atomic write");

        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "a new file is private by default");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_write_private_tightens_loosened_file_to_0600() {
        let dir = temp_dir("atomic-write-private");
        let path = dir.join("token.conf");
        fs::write(&path, b"old secret").expect("old file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosened mode");

        atomic_write_private(&path, "new secret").expect("private atomic write");

        assert_eq!(fs::read_to_string(&path).expect("read back"), "new secret");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "a private write forces 0600");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_write_through_symlink_keeps_link_and_updates_destination() {
        let dir = temp_dir("atomic-write-link");
        let real = dir.join("dotfiles-mimeapps.list");
        let link = dir.join("mimeapps.list");
        fs::write(&real, b"old").expect("real file");
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).expect("real mode");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        atomic_write_text(&link, "new").expect("write through link");

        assert!(
            fs::symlink_metadata(&link)
                .expect("link metadata")
                .file_type()
                .is_symlink(),
            "the symlink must survive the write"
        );
        assert_eq!(fs::read_to_string(&real).expect("read real"), "new");
        let mode = fs::metadata(&real).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "the destination keeps its mode");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_write_refuses_dangling_symlink_and_leaves_it_alone() {
        let dir = temp_dir("atomic-write-dangling");
        let link = dir.join("config.conf");
        std::os::unix::fs::symlink(dir.join("missing-target"), &link).expect("symlink");

        assert!(
            atomic_write_text(&link, "data").is_err(),
            "dangling link refused"
        );
        assert!(
            fs::symlink_metadata(&link)
                .expect("link metadata")
                .file_type()
                .is_symlink(),
            "the dangling link must not be replaced"
        );
        assert!(
            !dir.join("missing-target").exists(),
            "nothing created at the target"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn atomic_write_rejects_path_without_a_file_name() {
        let error = atomic_write_text(Path::new("/"), "x").expect_err("no file name");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn open_regular_file_refuses_a_fifo_without_blocking() {
        let dir = temp_dir("fifo");
        let fifo = dir.join("planted.desktop");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success());
        let (sent, received) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let outcome = open_regular_file(&path).map(drop).map_err(|e| e.kind());
            let _ = sent.send(outcome);
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("open_regular_file returned without blocking");
        assert_eq!(outcome, Err(io::ErrorKind::InvalidData));
        let read = read_bounded(&fifo).map_err(|e| e.kind());
        assert_eq!(read, Err(io::ErrorKind::InvalidData));
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
