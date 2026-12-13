use std::fs;
use std::path::Path;

pub fn stage_tree(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).expect("create staged asset dir");
    for entry in fs::read_dir(source).expect("read staged asset dir") {
        let entry = entry.expect("read staged asset entry");
        let path = entry.path();
        if path.is_file() {
            fs::copy(&path, dest.join(entry.file_name())).expect("stage asset file");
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
    for entry in fs::read_dir(dir).expect("read tracked asset dir") {
        let entry = entry.expect("read tracked asset entry");
        let path = entry.path();
        if entry
            .file_type()
            .expect("read tracked asset entry type")
            .is_dir()
        {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_tracked_files(&path, files);
        } else if path.is_file() {
            files.push(path);
        }
    }
}
