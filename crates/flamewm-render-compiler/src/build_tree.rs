use std::fs;
use std::path::{Path, PathBuf};

/// Panic on a destination type collision before the failing syscall.
/// An existing regular file at a file target is not a collision:
/// `fs::copy` overwriting it is the rebuild-idempotence contract.
fn check_dest_collision(target: &Path, want_dir: bool, source: &Path) {
    let Ok(metadata) = fs::symlink_metadata(target) else {
        return;
    };
    let found_dir = target.is_dir();
    let collision = if want_dir {
        // A symlink to a directory counts as a directory (`is_dir` follows).
        !found_dir
    } else {
        found_dir || (!metadata.file_type().is_symlink() && !metadata.is_file())
    };
    if collision {
        panic!(
            "stage_tree: destination collision: expected {} for staged asset {} \
             (from {}), but {} already exists and is not a {}",
            if want_dir {
                "a directory"
            } else {
                "a regular file"
            },
            target.display(),
            source.display(),
            target.display(),
            if want_dir {
                "directory"
            } else {
                "regular file"
            },
        );
    }
}

/// Canonicalize `path`, resolving a not-yet-created tail against the
/// nearest existing ancestor (whose canonical form resolves symlinks
/// and `.`/`..`), so overlap is caught before `dest` is created.
fn canonical_any(path: &Path) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut resolved = canonical;
            for component in rest.iter().rev() {
                resolved.push(component);
            }
            return resolved;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                current = parent;
            }
            _ => break,
        }
    }
    std::env::current_dir().unwrap_or_default().join(path)
}

/// Panic if `source` and `dest` overlap in either direction. A dest
/// inside the source is picked up by `read_dir` and recursed into
/// forever (each level creates a deeper copy); a source inside the
/// dest has its files overwritten by their own staged copies.
fn check_no_overlap(source: &Path, dest: &Path) {
    let source = canonical_any(source);
    let dest = canonical_any(dest);
    if source.starts_with(&dest) || dest.starts_with(&source) {
        panic!(
            "stage_tree: source and destination overlap: source {} and \
             destination {} must not contain or equal each other",
            source.display(),
            dest.display(),
        );
    }
}

pub fn stage_tree(source: &Path, dest: &Path) {
    check_no_overlap(source, dest);
    check_dest_collision(dest, true, source);
    fs::create_dir_all(dest).unwrap_or_else(|error| {
        panic!(
            "stage_tree: create staged asset dir {} (from {}): {error}",
            dest.display(),
            source.display()
        )
    });
    stage_entries(source, dest);
}

fn stage_entries(source: &Path, dest: &Path) {
    let mut entries = Vec::new();
    let read_dir = fs::read_dir(source).unwrap_or_else(|error| {
        panic!(
            "stage_tree: read staged asset dir {} (into {}): {error}",
            source.display(),
            dest.display()
        )
    });
    for entry in read_dir {
        entries.push(entry.unwrap_or_else(|error| {
            panic!(
                "stage_tree: read staged asset entry in {} (into {}): {error}",
                source.display(),
                dest.display()
            )
        }));
    }
    entries.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for entry in entries {
        let path = entry.path();
        // `file_type` does not follow symlinks, so a symlink to a
        // directory is neither recursed into nor staged as a file.
        // A symlink to a regular file reaches the `is_file` branch
        // below (`Path::is_file` follows links) and `fs::copy`
        // stages the target's content, not the link itself.
        let is_symlink = fs::symlink_metadata(&path)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false);
        if is_symlink && !path.exists() {
            panic!(
                "stage_tree: broken symlink staged asset {} (tree {}, into {})",
                path.display(),
                source.display(),
                dest.display()
            );
        }
        let file_type = entry.file_type().unwrap_or_else(|error| {
            panic!(
                "stage_tree: read staged asset entry type {} (tree {}): {error}",
                path.display(),
                source.display()
            )
        });
        if file_type.is_dir() {
            let target = dest.join(entry.file_name());
            check_dest_collision(&target, true, &path);
            fs::create_dir_all(&target).unwrap_or_else(|error| {
                panic!(
                    "stage_tree: create staged asset subdir {} (from {}): {error}",
                    target.display(),
                    path.display()
                )
            });
            stage_entries(&path, &target);
        } else if path.is_file() {
            let target = dest.join(entry.file_name());
            check_dest_collision(&target, false, &path);
            fs::copy(&path, &target).unwrap_or_else(|error| {
                panic!(
                    "stage_tree: stage asset file {} -> {} (tree {}): {error}",
                    path.display(),
                    target.display(),
                    source.display()
                )
            });
        }
    }
}

pub fn rerun_tree(dir: &Path) {
    // Emit every nested file explicitly: content edits in subdirectories
    // (e.g. assets/web/breeze/lock/) must retrigger the build script even
    // if Cargo does not scan a directory argument recursively. Each
    // subdirectory is emitted too, so creating or deleting an entry in it
    // is detected and the next run picks up the new file listing.
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = Vec::new();
    collect_tracked_files(dir, &mut files);
    files.sort();
    for file in files {
        println!("cargo:rerun-if-changed={}", file.display());
    }
}

fn collect_tracked_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    let read_dir = fs::read_dir(dir).unwrap_or_else(|error| {
        panic!(
            "collect_tracked_files: read tracked asset dir {}: {error}",
            dir.display()
        )
    });
    for entry in read_dir {
        let entry = entry.unwrap_or_else(|error| {
            panic!(
                "collect_tracked_files: read tracked asset entry in {}: {error}",
                dir.display()
            )
        });
        let path = entry.path();
        let file_type = entry.file_type().unwrap_or_else(|error| {
            panic!(
                "collect_tracked_files: read tracked asset entry type {}: {error}",
                path.display()
            )
        });
        if file_type.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_tracked_files(&path, files);
        } else if file_type.is_symlink() || path.is_file() {
            // Emit symlinks explicitly, including broken ones: `is_file`
            // follows links, so a broken link was skipped, and creating
            // its target touches neither the link nor its parent dir, so
            // a build that panicked in `stage_tree` stayed stale. Tracking
            // the link lets Cargo notice when the target appears.
            files.push(path);
        }
    }
}
