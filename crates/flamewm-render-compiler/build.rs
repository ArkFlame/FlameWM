//! Fingerprints the compiler's own sources into `FLAMEWM_RENDER_COMPILER_REVISION`. The compile
//! cache keys on it, so an edit to compile logic cannot serve output from an older compiler while
//! the crate version is unchanged.

use std::fs;
use std::path::{Path, PathBuf};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Source trees that shape compiled output, relative to this crate's manifest directory. The fonts
/// tree holds the fallback face `flamewm-render-core` embeds with `include_bytes!`.
const SOURCE_ROOTS: [&str; 4] = [
    "src",
    "../flamewm-render-core/src",
    "../flamewm-image-core/src",
    "../../assets/fonts",
];

fn main() {
    let manifest = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"),
    );
    let mut hash = FNV_OFFSET;
    for root in SOURCE_ROOTS {
        let dir = manifest.join(root);
        // Cargo rescans a directory recursively for modification times.
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut files = Vec::new();
        collect_files(&dir, &mut files);
        files.sort();
        hash = fnv1a(hash, root.as_bytes());
        for file in &files {
            let relative = file.strip_prefix(&dir).expect("collected under its root");
            hash = fnv1a(hash, relative.to_string_lossy().as_bytes());
            hash = fnv1a(hash, &[0]);
            hash = fnv1a(hash, &fs::read(file).expect("readable compiler source"));
        }
    }
    println!("cargo:rustc-env=FLAMEWM_RENDER_COMPILER_REVISION={hash:016x}");
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) {
    // A missing tree (this crate packaged on its own) contributes nothing.
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(hash, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME))
}
