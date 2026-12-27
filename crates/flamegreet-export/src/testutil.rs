//! Test-only helpers: scratch directories, file setup, and a stand-in re-encoder. The stand-in
//! ignores its input and returns a clean 16x16 PNG; the real decoder is never run by unit tests.

use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::pixels;
use crate::{ExportError, Reencoder};

/// A fresh directory under the system temp dir, removed on drop.
pub(crate) struct Scratch(pub PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "flamegreet-export-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn uid_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().uid()
}

pub(crate) fn write_mode(path: &Path, bytes: &[u8], mode: u32) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

pub(crate) struct FakeReencoder;

impl Reencoder for FakeReencoder {
    fn to_png(&self, _source: &[u8], _max_w: u32, _max_h: u32) -> Result<Vec<u8>, ExportError> {
        Ok(pixels::minimal_png(16, 16, &[]))
    }
}
