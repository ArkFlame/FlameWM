//! Format-agnostic writer used by create, add and remove.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::BorrowedFd;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{AtFlags, CWD, RenameFlags, linkat, renameat, renameat_with, statat, unlinkat};
use rustix::io::Errno;

use bzip2::Compression as BzLevel;
use bzip2::write::BzEncoder;
use flate2::Compression;
use flate2::write::GzEncoder;
use xz2::write::XzEncoder;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod};
use zstd::stream::write::Encoder as ZstdEncoder;

use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{COPY_BUFFER, CancelToken, Reporter, Tracked, copy_tracked};

pub enum Writer {
    /// Zip with an optional AES-256 password applied to every file entry.
    Zip(zip::ZipWriter<File>, Option<String>),
    /// Every tar variant shares this one builder; only `Sink` differs by compression. The second
    /// field is the read-ahead buffer, allocated once per archive and reused by every entry.
    Tar(tar::Builder<Sink>, Vec<u8>),
}

impl Writer {
    /// Wraps an already-created archive file (newly created, never reused or followed).
    pub(crate) fn from_file(format: Format, file: File, password: Option<&str>) -> Result<Self> {
        Ok(match format {
            Format::Zip => Self::Zip(zip::ZipWriter::new(file), password.map(str::to_owned)),
            other => Self::Tar(
                tar::Builder::new(Sink::create(other, file)?),
                vec![0; COPY_BUFFER],
            ),
        })
    }

    pub fn add_dir(&mut self, name: &Path, mode: u32) -> Result<()> {
        match self {
            Self::Zip(zip, _) => {
                let options = SimpleFileOptions::default().unix_permissions(mode & 0o777);
                zip.add_directory(zip_name(name)?, options)?;
            }
            Self::Tar(tar, _) => tar_dir(tar, name, mode)?,
        }
        Ok(())
    }

    pub fn add_file(
        &mut self,
        name: &Path,
        data: &mut dyn Read,
        size: u64,
        mode: u32,
        rep: &mut Reporter<'_>,
    ) -> Result<()> {
        match self {
            Self::Zip(zip, password) => {
                let mut options = SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Deflated)
                    .unix_permissions(mode & 0o777);
                if let Some(password) = password.as_deref() {
                    options = options.with_aes_encryption(AesMode::Aes256, password);
                }
                zip.start_file(zip_name(name)?, options)?;
                zip_entry_copy(zip, data, size, rep)?;
            }
            Self::Tar(tar, scratch) => tar_file(tar, scratch, name, data, size, mode, rep)?,
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        match self {
            Self::Zip(zip, _) => {
                zip.finish()?;
            }
            Self::Tar(mut tar, _) => {
                tar.finish()?;
                tar.into_inner()?.finish()?;
            }
        }
        Ok(())
    }
}

/// zstd level 3: the library default, a good ratio at a speed close to gzip.
const ZSTD_LEVEL: i32 = 3;

/// The byte stream under a tar builder: raw or one of the supported compressors.
///
/// Compressors are finished explicitly so the stream trailer (xz index, bzip2 end marker) is
/// always written; a dropped encoder would leave a file that system `tar` cannot read.
pub enum Sink {
    Raw(File),
    Gz(GzEncoder<File>),
    Xz(XzEncoder<File>),
    Bz2(BzEncoder<File>),
    Zst(ZstdEncoder<'static, File>),
}

impl Sink {
    /// Builds the tar byte sink for `format`. Only `Zip` fails here; zip has its own writer.
    pub fn create(format: Format, file: File) -> Result<Self> {
        Ok(match format {
            Format::Tar => Self::Raw(file),
            Format::TarGz => Self::Gz(GzEncoder::new(file, Compression::default())),
            Format::TarXz => Self::Xz(XzEncoder::new(file, 6)),
            Format::TarBz2 => Self::Bz2(BzEncoder::new(file, BzLevel::default())),
            Format::TarZst => Self::Zst(ZstdEncoder::new(file, ZSTD_LEVEL)?),
            Format::Zip | Format::SevenZ => {
                return Err(ArchiveError::Unsupported(format!(
                    "{} is not a tar format",
                    format_name(format)
                )));
            }
        })
    }

    /// Flushes the compressor trailer. `Raw` just flushes.
    pub fn finish(self) -> Result<()> {
        match self {
            Self::Raw(mut file) => file.flush()?,
            Self::Gz(encoder) => {
                encoder.finish()?;
            }
            Self::Xz(encoder) => {
                encoder.finish()?;
            }
            Self::Bz2(encoder) => {
                encoder.finish()?;
            }
            Self::Zst(encoder) => {
                encoder.finish()?;
            }
        }
        Ok(())
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Raw(w) => w.write(buf),
            Self::Gz(w) => w.write(buf),
            Self::Xz(w) => w.write(buf),
            Self::Bz2(w) => w.write(buf),
            Self::Zst(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Raw(w) => w.flush(),
            Self::Gz(w) => w.flush(),
            Self::Xz(w) => w.flush(),
            Self::Bz2(w) => w.flush(),
            Self::Zst(w) => w.flush(),
        }
    }
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::Zip => "zip",
        Format::Tar => "tar",
        Format::TarGz => "tar.gz",
        Format::TarXz => "tar.xz",
        Format::TarBz2 => "tar.bz2",
        Format::TarZst => "tar.zst",
        Format::SevenZ => "7z",
    }
}

/// Sibling temp path that is renamed over the target only after a complete write.
pub fn partial_path(out: &Path) -> PathBuf {
    // Byte-exact name: a lossy name would give two distinct non-UTF-8 outputs the same partial.
    let mut name = std::ffi::OsString::from(".");
    name.push(out.file_name().unwrap_or_default());
    name.push(".partial");
    out.with_file_name(name)
}

/// Per-process sequence making each publish partial unique, so concurrent operations on the
/// same destination never share (and truncate) one partial path; each rename then publishes
/// one intact archive, last writer winning atomically.
static PARTIAL_SEQ: AtomicU64 = AtomicU64::new(0);

/// Sibling partial path unique to this operation: the shared [`partial_path`] name with a
/// `.{pid}.{seq}` component inserted before the trailing `.partial` suffix. The UI serializes
/// jobs, but these are public library entry points, so same-destination concurrency gets
/// intact archives instead of a mixed one. Crashed operations leave `.*.partial` siblings a
/// user or a future glob cleanup can still find by that suffix.
pub fn unique_partial_path(out: &Path) -> PathBuf {
    let seq = PARTIAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = partial_path(out);
    let stem = base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = stem.strip_suffix(".partial").unwrap_or(&stem).to_owned();
    base.with_file_name(format!("{stem}.{}.{}.partial", std::process::id(), seq))
}

/// Removes a `.partial` archive on drop while armed, so a panic unwinding
/// through a write pass cannot orphan it; disarmed after the successful
/// publish rename. A no-op (ignored error) when already gone.
pub(crate) struct PartialGuard {
    pub(crate) path: PathBuf,
    pub(crate) armed: bool,
}

impl Drop for PartialGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Refuses a create whose `out` already exists (dangling symlinks included), before any work.
/// Publishing is no-replace too, so a file that appears later is still never overwritten.
pub(crate) fn refuse_existing(out: &Path) -> io::Result<()> {
    match fs::symlink_metadata(out) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", out.display()),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Moves the entry `src` under `src_dir` to `dst` under `dst_dir` without replacing an existing
/// `dst`. Uses `renameat2(RENAME_NOREPLACE)`, atomic where the kernel and filesystem support it.
/// Otherwise files fall back to `linkat` (fails atomically with `AlreadyExists`) then unlink;
/// directories, and filesystems without hard links, re-check right before `renameat`, leaving a
/// window one syscall wide. Both names resolve against their directory handles, never a full path.
pub(crate) fn rename_no_replace_at(
    src_dir: BorrowedFd<'_>,
    src: &OsStr,
    dst_dir: BorrowedFd<'_>,
    dst: &OsStr,
    is_dir: bool,
) -> io::Result<()> {
    let exists = || {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", dst.to_string_lossy()),
        )
    };
    match renameat_with(src_dir, src, dst_dir, dst, RenameFlags::NOREPLACE) {
        Ok(()) => return Ok(()),
        // EEXIST is a real refusal; INVAL, NOSYS and OPNOTSUPP mean this kernel or filesystem
        // lacks the flag, so fall through to the portable path.
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {}
        Err(err) => return Err(io::Error::from(err)),
    }
    if !is_dir {
        match linkat(src_dir, src, dst_dir, dst, AtFlags::empty()) {
            Ok(()) => {
                let _ = unlinkat(src_dir, src, AtFlags::empty());
                return Ok(());
            }
            Err(Errno::EXIST) => return Err(exists()),
            Err(_) => {}
        }
    }
    if statat(dst_dir, dst, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
        return Err(exists());
    }
    renameat(src_dir, src, dst_dir, dst).map_err(io::Error::from)
}

/// Syncs the closed `.partial` file, then publishes it at `out`: a plain rename when `replace` (edit
/// rewrites its own archive), otherwise a no-replace move that fails with `AlreadyExists` if `out` exists.
/// Then best-effort syncs the parent directory so the rename itself is durable.
/// The cancel token is checked again after the sync and before the rename: the sync can take seconds
/// on a large archive, and a cancel that arrives during it must not publish (or, for edit, overwrite).
/// Cancel, sync and rename failures are returned; the caller decides how to clean up the still-armed partial.
pub(crate) fn sync_and_rename(
    partial: &Path,
    out: &Path,
    replace: bool,
    cancel: &CancelToken,
) -> Result<()> {
    File::open(partial)?.sync_all()?;
    if cancel.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }
    if replace {
        fs::rename(partial, out)?;
    } else {
        rename_no_replace_at(CWD, partial.as_os_str(), CWD, out.as_os_str(), false)?;
    }
    if let Some(parent) = out.parent() {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

fn tar_header(kind: tar::EntryType, size: u64, mode: u32) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(mode);
    header
}

fn tar_dir(tar: &mut tar::Builder<Sink>, name: &Path, mode: u32) -> Result<()> {
    let mut header = tar_header(tar::EntryType::Directory, 0, mode & 0o777);
    tar.append_data(&mut header, name, io::empty())?;
    Ok(())
}

/// Read-ahead over a buffer the archive owns. `tar` copies each entry through a small internal
/// chunk; refilling this buffer from the tracked source turns that into `COPY_BUFFER` reads, cutting
/// the read syscalls per entry. The buffer is reused across entries, so no entry allocates.
struct Prefetch<'a> {
    inner: &'a mut dyn Read,
    buf: &'a mut [u8],
    pos: usize,
    filled: usize,
}

impl Read for Prefetch<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.filled {
            self.filled = loop {
                match self.inner.read(&mut self.buf[..]) {
                    Ok(n) => break n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) => return Err(err),
                }
            };
            self.pos = 0;
            if self.filled == 0 {
                return Ok(0);
            }
        }
        let n = (self.filled - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn tar_file(
    tar: &mut tar::Builder<Sink>,
    scratch: &mut [u8],
    name: &Path,
    data: &mut dyn Read,
    size: u64,
    mode: u32,
    rep: &mut Reporter<'_>,
) -> Result<()> {
    let mut header = tar_header(tar::EntryType::Regular, size, mode & 0o777);
    let appended = {
        let mut tracked = Tracked::new(data, rep);
        let mut prefetch = Prefetch {
            inner: &mut tracked,
            buf: scratch,
            pos: 0,
            filled: 0,
        };
        // `tar` copies whatever the reader yields and never checks it against the header size, so
        // an over-long source would overrun into the next header and a short one would leave a
        // size mismatch. Cap at the declared size and require exactly that many bytes.
        let mut limited = (&mut prefetch).take(size);
        match tar.append_data(&mut header, name, &mut limited) {
            Ok(()) if limited.limit() != 0 => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "source ended before the declared entry size",
            )),
            other => other,
        }
    };
    appended.map_err(|err| rep.fail(err))?;
    Ok(())
}

/// Copies exactly `size` bytes of `data` into the open zip entry. Mirrors `tar_file`: an over-long
/// source is capped at the declared size and a short one fails, so the entry always holds the
/// bytes the summary records.
fn zip_entry_copy(
    zip: &mut zip::ZipWriter<File>,
    data: &mut dyn Read,
    size: u64,
    rep: &mut Reporter<'_>,
) -> Result<u64> {
    let mut limited = data.take(size);
    let copied = copy_tracked(&mut limited, zip, rep)?;
    if limited.limit() != 0 {
        return Err(rep.fail(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "source ended before the declared entry size",
        )));
    }
    Ok(copied)
}

/// Forward-slash name as zip requires, built from normal components only.
fn zip_name(name: &Path) -> Result<String> {
    let mut out = String::new();
    for component in name.components() {
        if let Component::Normal(part) = component {
            if !out.is_empty() {
                out.push('/');
            }
            let text = part
                .to_str()
                .ok_or_else(|| ArchiveError::Unsupported(name.display().to_string()))?;
            out.push_str(text);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tar_file_tests {
    use super::*;
    use crate::progress::{CancelToken, Progress};

    /// Writes one tar entry of `declared` bytes from `data` into a temp file and returns the
    /// result together with the archive length.
    fn tar_entry(data: &[u8], declared: u64, tag: &str) -> (Result<()>, u64) {
        let path =
            std::env::temp_dir().join(format!("flamewm-tar-file-{}-{tag}", std::process::id()));
        let file = File::create(&path).expect("create temp archive");
        let mut tar = tar::Builder::new(Sink::Raw(file));
        let cancel = CancelToken::new();
        let mut sink = |_: Progress| {};
        let mut rep = Reporter::new(0, 0, &cancel, &mut sink);
        let mut scratch = [0u8; 16];
        let mut source = data;
        let result = tar_file(
            &mut tar,
            &mut scratch,
            Path::new("entry.bin"),
            &mut source,
            declared,
            0o644,
            &mut rep,
        );
        drop(tar);
        let len = fs::metadata(&path).expect("archive exists").len();
        let _ = fs::remove_file(&path);
        (result, len)
    }

    #[test]
    fn short_source_is_an_error_not_a_corrupt_entry() {
        let (result, _) = tar_entry(b"abc", 10, "short");
        assert!(result.is_err());
    }

    #[test]
    fn long_source_is_capped_at_the_declared_size() {
        // Header (512) + one padded data block (512) + end-of-archive (1024).
        let (result, len) = tar_entry(&[7u8; 40], 4, "long");
        assert!(result.is_ok());
        assert_eq!(len, 512 + 512 + 1024);
    }
}

#[cfg(test)]
mod zip_entry_tests {
    use super::*;
    use crate::progress::{CancelToken, Progress};

    /// Copies `data` as one zip entry declared as `declared` bytes and returns the copy result.
    fn zip_entry(data: &[u8], declared: u64, tag: &str) -> Result<u64> {
        let path =
            std::env::temp_dir().join(format!("flamewm-zip-entry-{}-{tag}", std::process::id()));
        let file = File::create(&path).expect("create temp archive");
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("entry.bin", SimpleFileOptions::default())
            .expect("start entry");
        let cancel = CancelToken::new();
        let mut sink = |_: Progress| {};
        let mut rep = Reporter::new(0, 0, &cancel, &mut sink);
        let mut source = data;
        let result = zip_entry_copy(&mut zip, &mut source, declared, &mut rep);
        let _ = zip.finish();
        let _ = fs::remove_file(&path);
        result
    }

    #[test]
    fn long_source_is_capped_at_the_declared_size() {
        assert_eq!(zip_entry(&[7u8; 40], 4, "long").expect("copy"), 4);
    }

    #[test]
    fn short_source_is_an_error_not_a_corrupt_entry() {
        assert!(zip_entry(b"abc", 10, "short").is_err());
    }
}
