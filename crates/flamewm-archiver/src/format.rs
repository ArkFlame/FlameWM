//! Archive format selection by file name.
//!
//! This module is the only place that knows which extensions `FlameWM` accepts, so the UI never
//! keeps a second list.

use std::path::Path;

use crate::error::{ArchiveError, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Tar,
    TarGz,
    TarXz,
    TarBz2,
    TarZst,
    SevenZ,
}

/// Accepted file-name endings with the format each one selects.
///
/// A suffix that is itself the tail of a longer one is listed after it (`.tar.gz` before `.tar`,
/// `.tbz2` before `.tbz` is not needed because neither is a tail of the other), so the first match
/// is always the most specific one.
const SUFFIXES: [(&str, Format); 12] = [
    (".7z", Format::SevenZ),
    (".tar.zst", Format::TarZst),
    (".tzst", Format::TarZst),
    (".tar.gz", Format::TarGz),
    (".tgz", Format::TarGz),
    (".tar.xz", Format::TarXz),
    (".txz", Format::TarXz),
    (".tar.bz2", Format::TarBz2),
    (".tbz2", Format::TarBz2),
    (".tbz", Format::TarBz2),
    (".tar", Format::Tar),
    (".zip", Format::Zip),
];

impl Format {
    /// Picks the format from the file name. Content sniffing is not used, so the name is the contract.
    pub fn detect(path: &Path) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        Self::from_name(name).ok_or_else(|| ArchiveError::Unsupported(path.display().to_string()))
    }

    /// `name` without its archive suffix, when the name carries one.
    #[must_use]
    pub fn strip_suffix(name: &str) -> Option<&str> {
        // Same ASCII case rule as `detect`, so `Photos.ZIP` strips like `Photos.zip`. The matched
        // bytes are ASCII, so the cut always lands on a char boundary.
        SUFFIXES.iter().find_map(|(suffix, _)| {
            let cut = name.len().checked_sub(suffix.len())?;
            name.as_bytes()[cut..]
                .eq_ignore_ascii_case(suffix.as_bytes())
                .then(|| &name[..cut])
        })
    }

    fn from_name(name: &str) -> Option<Self> {
        // ASCII case-insensitive suffix test on the bytes: no lowercased copy of the name.
        let (_, format) = SUFFIXES.iter().find(|(suffix, _)| {
            name.len()
                .checked_sub(suffix.len())
                .is_some_and(|cut| name.as_bytes()[cut..].eq_ignore_ascii_case(suffix.as_bytes()))
        })?;
        Some(*format)
    }
}
