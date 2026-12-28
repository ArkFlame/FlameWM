//! Single streaming walk over zip and every tar variant.
//!
//! Every operation (list, extract, rewrite) goes through `visit`, so format handling lives here
//! only. The data reader passed to the callback is streamed; nothing is buffered per archive.
//! Compressed tars share one tar path: only the decoder placed under `tar::Archive` differs.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use xz2::read::XzDecoder;
use zstd::stream::read::Decoder as ZstdDecoder;

use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::CancelToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// Hard links, devices, FIFOs and other entries `FlameWM` never materialises.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Raw, unsanitised entry name. Pass through `safe_path::sanitize` before use.
    pub path: PathBuf,
    pub size: u64,
    pub kind: Kind,
    /// Unix permission bits when the archive records them.
    pub mode: Option<u32>,
    /// True for a zip entry stored with encryption. Its data needs a password to read.
    pub encrypted: bool,
}

/// Streams each entry of `archive` through `f` together with its data reader.
pub fn visit<F>(archive: &Path, f: F) -> Result<()>
where
    F: FnMut(Entry, &mut dyn Read) -> Result<()>,
{
    visit_with_password(archive, None, f)
}

/// Like `visit`, with the password used for encrypted zip entries.
///
/// Without a password, an encrypted entry is still reported, but its data reader fails with
/// `ArchiveError::Io`, so listing works and nothing reads ciphertext as plaintext.
pub fn visit_with_password<F>(archive: &Path, password: Option<&str>, f: F) -> Result<()>
where
    F: FnMut(Entry, &mut dyn Read) -> Result<()>,
{
    visit_until(archive, password, &CancelToken::new(), f)
}

/// Like `visit`, but `cancel` stops the walk: it is checked before each entry and before each read
/// from the archive, so a skipped entry inside a compressed stream stops too. A walk stopped this
/// way returns `Cancelled`.
pub fn visit_cancellable<F>(archive: &Path, cancel: &CancelToken, f: F) -> Result<()>
where
    F: FnMut(Entry, &mut dyn Read) -> Result<()>,
{
    visit_until(archive, None, cancel, f)
}

/// Reader that fails once its cancel flag is set. Wrapping the archive file, not each decoder,
/// lets one check cover every format: the decoders read through it.
struct Cancellable<'a, R> {
    inner: R,
    cancel: &'a CancelToken,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("operation cancelled"));
        }
        self.inner.read(buf)
    }
}

impl<R: BufRead> BufRead for Cancellable<'_, R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("operation cancelled"));
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
    }
}

impl<R: Seek> Seek for Cancellable<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// The one walk behind every streaming entry point. The entry check and the reader check both
/// consult `cancel`; any failure of a cancelled walk is reported as `Cancelled`, because the read
/// that stopped it may have surfaced as an I/O or decoder error.
fn visit_until<F>(
    archive: &Path,
    password: Option<&str>,
    cancel: &CancelToken,
    mut f: F,
) -> Result<()>
where
    F: FnMut(Entry, &mut dyn Read) -> Result<()>,
{
    let format = Format::detect(archive)?;
    let file = Cancellable {
        inner: BufReader::new(File::open(archive)?),
        cancel,
    };
    let mut checked = |entry: Entry, data: &mut dyn Read| {
        if cancel.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        f(entry, data)
    };
    let result = match format {
        Format::Zip => visit_zip(file, password, &mut checked),
        Format::Tar => visit_tar(file, &mut checked),
        Format::TarGz => visit_tar(GzDecoder::new(file), &mut checked),
        Format::TarXz => visit_tar(XzDecoder::new(file), &mut checked),
        Format::TarBz2 => visit_tar(BzDecoder::new(file), &mut checked),
        Format::TarZst => visit_tar(ZstdDecoder::new(file)?, &mut checked),
        Format::SevenZ => Err(ArchiveError::Unsupported(
            "7z entries are read by the 7z tool, not streamed".to_owned(),
        )),
    };
    if result.is_err() && cancel.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }
    result
}

/// Largest listing `list` collects. The archiver window holds the whole listing to page and
/// select from it, so the collection must stop at the cap instead of growing without bound;
/// extraction enforces the same limit on the archives it accepts (`extract::MAX_ENTRIES`).
/// The 7z path is bounded by its byte cap in `sevenz::list_cancellable` instead.
const MAX_LISTED_ENTRIES: usize = 1_000_000;

/// Entries of `archive` in archive order, without data.
pub fn list(archive: &Path) -> Result<Vec<Entry>> {
    list_cancellable(archive, &CancelToken::new())
}

/// Like `list`, but `cancel` stops it: a 7z listing kills its `7z l` child and reaps it, and the
/// streamed formats stop at the next entry or read. A stopped listing returns `Cancelled`.
pub fn list_cancellable(archive: &Path, cancel: &CancelToken) -> Result<Vec<Entry>> {
    if Format::detect(archive)? == Format::SevenZ {
        return crate::sevenz::list_cancellable(archive, cancel);
    }
    let mut entries = Vec::new();
    visit_until(archive, None, cancel, |entry, _| {
        if entries.len() >= MAX_LISTED_ENTRIES {
            return Err(ArchiveError::Unsupported(format!(
                "archive has more than {MAX_LISTED_ENTRIES} entries"
            )));
        }
        entries.push(entry);
        Ok(())
    })?;
    Ok(entries)
}

/// Identity of the archive file when a listing was produced. Reusing a listing is only safe while
/// the file still has this identity, so a changed archive falls back to a fresh scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl SourceStamp {
    fn of(path: &Path) -> Result<Self> {
        Ok(Self::from_meta(&fs::metadata(path)?))
    }

    fn from_meta(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }

    fn matches(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|meta| Self::from_meta(&meta) == *self)
    }
}

/// A bounded listing together with the archive identity it was read from. Extraction may reuse the
/// entries instead of visiting the archive a second time to plan, when the identity still matches.
#[derive(Clone, Debug)]
pub struct Listing {
    pub entries: Vec<Entry>,
    stamp: SourceStamp,
}

impl Listing {
    pub(crate) fn matches(&self, archive: &Path) -> bool {
        self.stamp.matches(archive)
    }
}

/// Like `list`, but also records the archive identity before and after the read. Returns an error
/// when the archive changed while it was being listed, so the entries always describe one state.
pub fn list_stamped(archive: &Path) -> Result<Listing> {
    let stamp = SourceStamp::of(archive)?;
    let entries = list(archive)?;
    if !stamp.matches(archive) {
        return Err(ArchiveError::Io(std::io::Error::other(
            "archive changed while it was being listed",
        )));
    }
    Ok(Listing { entries, stamp })
}

/// True when `path` equals or lies under one of `roots`.
pub fn under_any(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

/// Reader that stands in for the data of an encrypted entry when no password was given.
struct Locked;

impl Read for Locked {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other(
            "archive entry is encrypted; a password is required",
        ))
    }
}

fn visit_zip<R, F>(reader: R, password: Option<&str>, f: &mut F) -> Result<()>
where
    R: Read + Seek,
    F: FnMut(Entry, &mut dyn Read) -> Result<()>,
{
    let mut zip = zip::ZipArchive::new(reader)?;
    for index in 0..zip.len() {
        let probe = zip.by_index_raw(index)?;
        let encrypted = probe.encrypted();
        let entry = zip_entry(&probe, encrypted)?;
        drop(probe);
        if encrypted && password.is_none() {
            f(entry, &mut Locked)?;
            continue;
        }
        if let Some(password) = password {
            let mut file =
                zip.by_index_decrypt(index, password.as_bytes())
                    .map_err(|err| match err {
                        zip::result::ZipError::InvalidPassword => ArchiveError::WrongPassword,
                        other => other.into(),
                    })?;
            f(entry, &mut file)?;
        } else {
            let mut file = zip.by_index(index)?;
            f(entry, &mut file)?;
        }
    }
    Ok(())
}

/// Metadata of one zip entry, shared by the streaming visitor and single-open extraction.
pub(crate) fn zip_entry<R: Read>(
    file: &zip::read::ZipFile<'_, R>,
    encrypted: bool,
) -> Result<Entry> {
    // zip's `is_dir` looks only at a trailing `/` or `\`. An entry whose unix mode says directory
    // but whose name has no slash is still a directory: read as a file, its children could not be
    // written under it and the extraction would abort.
    let file_type = file.unix_mode().map(|mode| mode & 0o170_000);
    let kind = if file.is_dir() || file_type == Some(0o040_000) {
        Kind::Dir
    } else {
        match file_type {
            Some(0o120_000) => Kind::Symlink,
            // FIFO, character device, block device, socket: same as the tar path's `Other`.
            Some(0o010_000 | 0o020_000 | 0o060_000 | 0o140_000) => Kind::Other,
            _ => Kind::File,
        }
    };
    Ok(Entry {
        path: PathBuf::from(file.name()?.as_ref()),
        size: file.size(),
        kind,
        mode: file.unix_mode(),
        encrypted,
    })
}

fn visit_tar<R, F>(reader: R, f: &mut F) -> Result<()>
where
    R: Read,
    F: FnMut(Entry, &mut dyn Read) -> Result<()>,
{
    let mut archive = tar::Archive::new(reader);
    for item in archive.entries()? {
        let mut item = item?;
        let kind = match item.header().entry_type() {
            tar::EntryType::Regular | tar::EntryType::Continuous => Kind::File,
            tar::EntryType::Directory => Kind::Dir,
            tar::EntryType::Symlink => Kind::Symlink,
            _ => Kind::Other,
        };
        let entry = Entry {
            path: item.path()?.into_owned(),
            size: item.size(),
            kind,
            mode: item.header().mode().ok(),
            encrypted: false,
        };
        f(entry, &mut item)?;
    }
    Ok(())
}
