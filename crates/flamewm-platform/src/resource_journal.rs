use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{self, AtFlags, FlockOperation, Mode, OFlags};

use crate::resource_lease::{self, MAX_LEASE_LINE_BYTES, MAX_LEASES};

const HEADER: &str = "flamewm-resource-leases v2";
const LEGACY_HEADER: &str = "flamewm-resource-leases v1";
const BOOT_PREFIX: &str = "boot ";
/// Longest accepted boot identity; a kernel boot UUID is 36 bytes.
const MAX_BOOT_ID_BYTES: usize = 64;
const MAX_BYTES: usize = HEADER.len()
    + 1
    + BOOT_PREFIX.len()
    + MAX_BOOT_ID_BYTES
    + 1
    + MAX_LEASES * (MAX_LEASE_LINE_BYTES + 1);
/// Per-session liveness markers share the journal directory: `session-<token>.live`.
const SESSION_PREFIX: &str = "session-";
const SESSION_SUFFIX: &str = ".live";
const SNAPSHOT: &str = "leases.v1";
const TEMP: &str = "leases.v1.tmp";

fn valid_boot_id(boot_id: &str) -> bool {
    !boot_id.is_empty()
        && boot_id.len() <= MAX_BOOT_ID_BYTES
        && boot_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// A validated journal snapshot and the boot identity it was written under.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Writer boot identity. `None` for legacy or unstamped snapshots, which are never restored.
    pub boot_id: Option<String>,
    /// Validated, bounded lease records in journal order.
    pub records: Vec<String>,
    /// One-based physical line numbers of unparsable records.
    pub skipped_record_lines: Vec<usize>,
}

fn validate_records(lines: &[String], kind: io::ErrorKind) -> io::Result<()> {
    if lines.len() > MAX_LEASES {
        return Err(io::Error::new(kind, "too many journal records"));
    }
    let mut leases = Vec::with_capacity(lines.len());
    for line in lines {
        let lease = resource_lease::decode_lease(line)
            .ok_or_else(|| io::Error::new(kind, "invalid journal record"))?;
        if leases.iter().any(|entry: &resource_lease::AppliedLease| {
            entry.unit == lease.unit && entry.property == lease.property
        }) {
            return Err(io::Error::new(kind, "duplicate journal record"));
        }
        leases.push(lease);
    }
    Ok(())
}

/// A private, directory-relative resource lease journal.
pub struct Journal {
    dir: OwnedFd,
}

/// Holds the exclusive writer lock until dropped.
pub struct LockGuard<'a> {
    _file: OwnedFd,
    journal: &'a Journal,
}

impl Journal {
    /// Opens or creates the private journal directory.
    ///
    /// # Errors
    /// Returns an error if the path is unsafe or filesystem operations fail.
    pub fn open(runtime_dir: &Path) -> io::Result<Self> {
        Self::open_inner(runtime_dir, true)
    }

    /// Opens an existing private journal without creating its directories.
    ///
    /// # Errors
    /// Returns an error if the path is unsafe, absent, insecure, or filesystem operations fail.
    pub fn open_existing(runtime_dir: &Path) -> io::Result<Self> {
        Self::open_inner(runtime_dir, false)
    }

    fn open_inner(runtime_dir: &Path, create: bool) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut runtime = fs::open(
            if runtime_dir.is_absolute() { "/" } else { "." },
            flags,
            Mode::empty(),
        )?;
        for component in runtime_dir.components() {
            match component {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(name) => {
                    runtime = fs::openat(&runtime, name, flags, Mode::empty())?;
                }
                Component::ParentDir | Component::Prefix(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid runtime directory",
                    ));
                }
            }
        }
        let stat = fs::fstat(&runtime)?;
        if stat.st_uid != rustix::process::getuid().as_raw() || stat.st_mode & 0o7777 != 0o700 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "insecure runtime directory",
            ));
        }
        for name in ["flamewm", "resource-leases"] {
            if create {
                match fs::mkdirat(&runtime, name, Mode::from_raw_mode(0o700)) {
                    Ok(()) => fs::fsync(&runtime)?,
                    Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let dir = fs::openat(&runtime, name, flags, Mode::empty())?;
            let stat = fs::fstat(&dir)?;
            if stat.st_uid != rustix::process::getuid().as_raw() || stat.st_mode & 0o7777 != 0o700 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "insecure journal directory",
                ));
            }
            runtime = dir;
        }
        Ok(Self { dir: runtime })
    }

    /// Attempts to acquire the nonblocking exclusive writer lock.
    ///
    /// # Errors
    /// Returns an error if the lock is insecure, unavailable, or cannot be opened.
    pub fn try_lock(&self) -> io::Result<LockGuard<'_>> {
        let file = fs::openat(
            &self.dir,
            "leases.lock",
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::from_raw_mode(0o600),
        )?;
        check_private_file(&file)?;
        fs::flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        Ok(LockGuard {
            _file: file,
            journal: self,
        })
    }

    /// Creates the session's liveness marker and takes its exclusive lock without waiting.
    ///
    /// The lock is held until the returned guard is dropped, so the marker reads as live to
    /// every other sweep for as long as this session runs.
    ///
    /// # Errors
    /// Returns an error if the marker is insecure, already held, or cannot be created.
    pub fn hold_session(&self, token: u64) -> io::Result<SessionMarker> {
        let name = session_marker_name(token);
        let file = fs::openat(
            &self.dir,
            name.as_str(),
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::from_raw_mode(0o600),
        )?;
        check_private_file(&file)?;
        fs::flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        Ok(SessionMarker { _file: file })
    }

    /// Lists the session tokens whose marker is held or cannot be proven free.
    ///
    /// A token is reported unless its marker lock is acquired and released here. An insecure,
    /// unopenable or unlockable marker counts as live, so the caller retains that session's leases.
    ///
    /// # Errors
    /// Returns an error if the journal directory cannot be enumerated.
    pub fn live_session_tokens(&self) -> io::Result<Vec<u64>> {
        let mut live = Vec::new();
        for entry in fs::Dir::read_from(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(token) = name.to_str().ok().and_then(parse_session_marker) else {
                continue;
            };
            if !marker_free(&self.dir, name) {
                live.push(token);
            }
        }
        Ok(live)
    }
}

/// Holds a session's liveness lock until dropped.
pub struct SessionMarker {
    _file: OwnedFd,
}

/// The marker file name for a session token: `session-<16 hex digits>.live`.
fn session_marker_name(token: u64) -> String {
    format!("{SESSION_PREFIX}{token:016x}{SESSION_SUFFIX}")
}

fn parse_session_marker(name: &str) -> Option<u64> {
    let hex = name
        .strip_prefix(SESSION_PREFIX)?
        .strip_suffix(SESSION_SUFFIX)?;
    if hex.len() != 16 {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

/// Reports whether a marker is free, meaning its lock can be taken and released without waiting.
fn marker_free(dir: &OwnedFd, name: &CStr) -> bool {
    let Ok(file) = fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) else {
        return false;
    };
    check_private_file(&file).is_ok()
        && fs::flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok()
}

/// Accepts only a single-link, 0600, regular file owned by this user.
fn check_private_file(file: &OwnedFd) -> io::Result<()> {
    let stat = fs::fstat(file)?;
    if stat.st_uid != rustix::process::getuid().as_raw()
        || stat.st_mode & 0o170_000 != 0o100_000
        || stat.st_mode & 0o7777 != 0o600
        || stat.st_nlink != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "insecure journal file",
        ));
    }
    Ok(())
}

impl LockGuard<'_> {
    /// Atomically replaces the snapshot with bounded newline-delimited records stamped with `boot_id`.
    ///
    /// # Errors
    /// Returns an error for an invalid boot identity, invalid records or a failed filesystem operation.
    pub fn write(&self, boot_id: &str, lines: &[String]) -> io::Result<()> {
        if !valid_boot_id(boot_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid boot identity",
            ));
        }
        validate_records(lines, io::ErrorKind::InvalidInput)?;
        match fs::unlinkat(&self.journal.dir, TEMP, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        let fd = fs::openat(
            &self.journal.dir,
            TEMP,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let result = (|| {
            let mut file = File::from(fd);
            let stat = fs::fstat(&file)?;
            if stat.st_uid != rustix::process::getuid().as_raw()
                || stat.st_mode & 0o170_000 != 0o100_000
                || stat.st_mode & 0o7777 != 0o600
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "insecure temporary file",
                ));
            }
            // Assemble the whole snapshot and write it once: per-line writes cost one syscall each.
            let mut body = String::with_capacity(
                HEADER.len()
                    + BOOT_PREFIX.len()
                    + boot_id.len()
                    + 3
                    + lines.iter().map(|line| line.len() + 1).sum::<usize>(),
            );
            body.push_str(HEADER);
            body.push('\n');
            body.push_str(BOOT_PREFIX);
            body.push_str(boot_id);
            body.push('\n');
            for line in lines {
                body.push_str(line);
                body.push('\n');
            }
            file.write_all(body.as_bytes())?;
            fs::fsync(&file)?;
            fs::renameat(&self.journal.dir, TEMP, &self.journal.dir, SNAPSHOT)?;
            fs::fsync(&self.journal.dir)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::unlinkat(&self.journal.dir, TEMP, AtFlags::empty());
        }
        result
    }

    /// Reads and validates the bounded snapshot, or returns an empty snapshot if absent.
    ///
    /// A `v1` snapshot or a `v2` snapshot without a boot line yields `boot_id: None`.
    ///
    /// # Errors
    /// Returns an error for an insecure or invalid snapshot or a failed read.
    pub fn read(&self) -> io::Result<Snapshot> {
        let fd = match fs::openat(
            &self.journal.dir,
            SNAPSHOT,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(Snapshot::default()),
            Err(error) => return Err(error.into()),
        };
        let stat = fs::fstat(&fd)?;
        if stat.st_uid != rustix::process::getuid().as_raw()
            || stat.st_mode & 0o170_000 != 0o100_000
            || stat.st_mode & 0o7777 != 0o600
            || stat.st_size < 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid journal file",
            ));
        }
        let mut data = String::new();
        File::from(fd)
            .take((MAX_BYTES + 1) as u64)
            .read_to_string(&mut data)?;
        if data.len() > MAX_BYTES || !data.ends_with('\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid journal contents",
            ));
        }
        let mut lines = data.split_terminator('\n');
        let mut line_index = 1;
        let boot_id = match lines.next() {
            Some(LEGACY_HEADER) => None,
            Some(HEADER) => {
                match lines
                    .clone()
                    .next()
                    .and_then(|line| line.strip_prefix(BOOT_PREFIX))
                {
                    Some(boot_id) => {
                        if !valid_boot_id(boot_id) {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "invalid journal boot identity",
                            ));
                        }
                        lines.next();
                        line_index += 1;
                        Some(boot_id.to_owned())
                    }
                    None => None,
                }
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown journal schema version",
                ));
            }
        };
        let mut records = Vec::new();
        let mut skipped_record_lines = Vec::new();
        for line in lines {
            line_index += 1;
            if records.len() + skipped_record_lines.len() >= MAX_LEASES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many journal records",
                ));
            }
            if resource_lease::decode_lease(line).is_some() {
                records.push(line.to_owned());
            } else {
                skipped_record_lines.push(line_index);
            }
        }
        validate_records(&records, io::ErrorKind::InvalidData)?;
        Ok(Snapshot {
            boot_id,
            records,
            skipped_record_lines,
        })
    }

    /// Removes the snapshot and persists the directory update.
    ///
    /// # Errors
    /// Returns an error if removal or directory synchronization fails.
    pub fn clear(&self) -> io::Result<()> {
        match fs::unlinkat(&self.journal.dir, SNAPSHOT, AtFlags::empty()) {
            Ok(()) => fs::fsync(&self.journal.dir).map_err(Into::into),
            Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}
