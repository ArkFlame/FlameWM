use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{self, AtFlags, FlockOperation, Mode, OFlags};

use crate::resource_lease::{self, MAX_LEASE_LINE_BYTES, MAX_LEASES};

const HEADER: &str = "flamewm-resource-leases v1";
const MAX_BYTES: usize = HEADER.len() + 1 + MAX_LEASES * (MAX_LEASE_LINE_BYTES + 1);
const SNAPSHOT: &str = "leases.v1";
const TEMP: &str = "leases.v1.tmp";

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
            match fs::mkdirat(&runtime, name, Mode::from_raw_mode(0o700)) {
                Ok(()) => fs::fsync(&runtime)?,
                Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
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
        let stat = fs::fstat(&file)?;
        if stat.st_uid != rustix::process::getuid().as_raw()
            || stat.st_mode & 0o170000 != 0o100000
            || stat.st_mode & 0o7777 != 0o600
            || stat.st_nlink != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "insecure journal lock",
            ));
        }
        fs::flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        Ok(LockGuard {
            _file: file,
            journal: self,
        })
    }
}

impl LockGuard<'_> {
    /// Atomically replaces the snapshot with bounded newline-delimited records.
    ///
    /// # Errors
    /// Returns an error for invalid records or a failed filesystem operation.
    pub fn write(&self, lines: &[String]) -> io::Result<()> {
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
                || stat.st_mode & 0o170000 != 0o100000
                || stat.st_mode & 0o7777 != 0o600
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "insecure temporary file",
                ));
            }
            file.write_all(HEADER.as_bytes())?;
            file.write_all(b"\n")?;
            for line in lines {
                file.write_all(line.as_bytes())?;
                file.write_all(b"\n")?;
            }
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

    /// Reads and validates the bounded snapshot, or returns no records if absent.
    ///
    /// # Errors
    /// Returns an error for an insecure or invalid snapshot or a failed read.
    pub fn read(&self) -> io::Result<Vec<String>> {
        let fd = match fs::openat(
            &self.journal.dir,
            SNAPSHOT,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let stat = fs::fstat(&fd)?;
        if stat.st_uid != rustix::process::getuid().as_raw()
            || stat.st_mode & 0o170000 != 0o100000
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
        let mut records = data.split_terminator('\n');
        if records.next() != Some(HEADER) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown journal schema version",
            ));
        }
        let lines: Vec<String> = records.map(str::to_owned).collect();
        validate_records(&lines, io::ErrorKind::InvalidData)?;
        Ok(lines)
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
