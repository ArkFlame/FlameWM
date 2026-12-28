//! Shared fixtures for archive tests. Scratch dirs follow `TMPDIR`; run tests with
//! `TMPDIR` on the SDD disk because `/tmp` is nearly full.

mod create_edit;
mod encrypted;
mod interop;
mod listing_extract;
mod safety;
mod sevenz;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Scratch directory removed on drop.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("flamewm-archiver-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes a zip; `None` data means a directory entry.
pub fn make_zip(path: &Path, entries: &[(&str, Option<&[u8]>)]) {
    let file = File::create(path).expect("zip file");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        match data {
            None => zip.add_directory(*name, options).expect("dir"),
            Some(bytes) => {
                zip.start_file(*name, options).expect("start");
                zip.write_all(bytes).expect("write");
            }
        }
    }
    zip.finish().expect("finish");
}

/// Signature of a central-directory file header (`PK\x01\x02`).
const CENTRAL_HEADER_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];

/// Rewrites the first central-directory entry of a zip as a unix directory: host Unix, with `S_IFDIR`
/// in the external attributes, and the name unchanged. The writer cannot store that combination,
/// since `unix_permissions` strips the type bits and `add_directory` appends a slash, so the header
/// bytes are patched after writing.
pub fn mark_first_entry_unix_dir(path: &Path) {
    let mut bytes = fs::read(path).expect("read zip");
    let at = bytes
        .windows(4)
        .position(|window| window.starts_with(&CENTRAL_HEADER_SIG))
        .expect("central directory header");
    // Offsets inside the header: version made by at 4 (host system in the high byte), external
    // attributes at 38.
    bytes[at + 5] = 3;
    bytes[at + 38..at + 42].copy_from_slice(&(0o040_755u32 << 16).to_le_bytes());
    fs::write(path, bytes).expect("write zip");
}

/// Writes a tar (raw or compressed) from raw header fields, so hostile names can be stored
/// verbatim. `kind` is `b'0'` (regular), `b'5'` (directory) or `b'2'` (symlink to `data` as UTF-8).
/// The compression follows the `archive` extension, so a `.tar.xz` fixture really is xz.
pub fn make_tar(path: &Path, entries: &[(&str, u8, &[u8])]) {
    let file = File::create(path).expect("tar file");
    let format = crate::Format::detect(path).expect("fixture format");
    let mut tar = tar::Builder::new(crate::writer::Sink::create(format, file).expect("sink"));
    for (name, kind, data) in entries {
        if *kind == b'2' {
            // `append_link` writes name, target and checksum consistently.
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            let target = std::str::from_utf8(data).expect("utf8");
            tar.append_link(&mut header, *name, target).expect("link");
            continue;
        }
        let mut header = tar::Header::new_old();
        {
            let raw = header.as_old_mut();
            raw.name[..name.len()].copy_from_slice(name.as_bytes());
        }
        header.set_mode(0o644);
        if *kind == b'5' {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
        } else {
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(data.len() as u64);
        }
        header.set_cksum();
        tar.append(&header, *data).expect("append");
    }
    tar.into_inner().expect("tar").finish().expect("sink");
}

/// Writes a tar.gz fixture. Kept for the existing safety fixtures.
pub fn make_tar_gz(path: &Path, entries: &[(&str, u8, &[u8])]) {
    debug_assert!(path.to_string_lossy().ends_with(".tar.gz"));
    make_tar(path, entries);
}

/// Builds a file tree under `root` for create tests.
pub fn make_tree(root: &Path) {
    fs::create_dir_all(root.join("tree/sub")).expect("tree");
    fs::write(root.join("tree/a.txt"), b"alpha").expect("a");
    fs::write(root.join("tree/sub/b.txt"), b"bravo").expect("b");
}
