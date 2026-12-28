//! 7z: listing parse, traversal rejection before the tool runs, symlink removal, selection,
//! cancel of a running child, and a real round trip when a 7z binary is installed.
//!
//! The traversal, symlink, selection and cancel tests use a fake tool script, so their behaviour
//! is pinned without depending on the installed 7z version.

use std::fs::{self, File};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{Scratch, make_tree};
use crate::sevenz::{self, parse_listing};
use crate::{ArchiveError, CancelToken, Kind, Progress, Summary, create, extract, list};

const LISTING: &str = "\
7-Zip 26.00 (x64)

Listing archive: x.7z

--
Path = x.7z
Type = 7z

----------
Path = ok
Size = 0
Attributes = D drwxr-xr-x

Path = ok/a.txt
Size = 5
Attributes = A -rw-r--r--

Path = link
Size = 9
Attributes = A lrwxrwxrwx

Path = other/b.txt
Size = 3
Attributes = A -rw-r--r--
";

#[test]
fn drain_keeps_only_the_cap_and_reads_the_rest() {
    // 100 KiB of output into a 10-byte cap: the child is fully read (no stall), memory holds 10 bytes.
    let big = vec![b'x'; 100 * 1024];
    let kept = sevenz::drain(std::io::Cursor::new(big), 10).join().unwrap();
    assert_eq!(kept.bytes, vec![b'x'; 10]);
    assert!(kept.truncated);

    let small = sevenz::drain(std::io::Cursor::new(b"abc".to_vec()), 10)
        .join()
        .unwrap();
    assert_eq!(small.bytes, b"abc");
    assert!(!small.truncated);

    // Exactly at the cap is complete output, not truncated.
    let exact = sevenz::drain(std::io::Cursor::new(b"0123456789".to_vec()), 10)
        .join()
        .unwrap();
    assert_eq!(exact.bytes, b"0123456789");
    assert!(!exact.truncated);
}

#[test]
fn listing_parses_dirs_files_and_symlinks() {
    let entries = parse_listing(LISTING);
    let summary: Vec<(String, Kind, u64)> = entries
        .iter()
        .map(|e| (e.path.display().to_string(), e.kind, e.size))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("ok".to_owned(), Kind::Dir, 0),
            ("ok/a.txt".to_owned(), Kind::File, 5),
            ("link".to_owned(), Kind::Symlink, 9),
            ("other/b.txt".to_owned(), Kind::File, 3),
        ]
    );
    assert_eq!(entries[1].mode, Some(0o644));
    assert!(!entries[0].encrypted);
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Stages `stage/item` (a file and a subfolder holding one file), records and moves it to
/// `dest/item`, the way `stage_and_move` does. Returns the destination handle the rollback works
/// from, the moved target's full path, and the recorded nodes, whose paths are relative to the
/// destination.
fn moved_item(root: &Path) -> (OwnedFd, PathBuf, Vec<sevenz::MovedNode>) {
    let stage = root.join("stage");
    fs::create_dir_all(stage.join("item/sub")).expect("stage");
    fs::write(stage.join("item/a.txt"), b"ours").expect("a");
    fs::write(stage.join("item/sub/b.txt"), b"ours too").expect("b");
    let dest = root.join("dest");
    fs::create_dir_all(&dest).expect("dest");
    let target = dest.join("item");
    let mut nodes = Vec::new();
    let mut summary = Summary::default();
    sevenz::record_tree(
        &stage.join("item"),
        Path::new("item"),
        &mut nodes,
        &mut summary,
    )
    .expect("record");
    assert_eq!((summary.files, summary.dirs), (2, 2));
    assert_eq!(summary.bytes, 4 + 8);
    fs::rename(stage.join("item"), &target).expect("move");
    let root_fd = crate::safe_path::open_dir(&dest).expect("open dest");
    (root_fd, target, nodes)
}

#[test]
fn rollback_removes_everything_a_clean_move_created() {
    let dir = scratch("rollback-clean");
    let (root, target, mut nodes) = moved_item(dir.path());
    let mut made = Vec::new();
    sevenz::rollback_moved(&root, &mut nodes, &mut made);
    assert!(!target.exists(), "the moved tree is gone");
    assert!(
        target.parent().expect("dest").is_dir(),
        "dest itself is not ours to remove"
    );
}

#[test]
fn rollback_keeps_files_another_writer_added_under_a_moved_directory() {
    let dir = scratch("rollback-foreign");
    let (root, target, mut nodes) = moved_item(dir.path());
    // A concurrent writer fills the moved folder after the move.
    fs::write(target.join("foreign.txt"), b"theirs").expect("foreign");
    fs::create_dir(target.join("foreign_dir")).expect("foreign dir");
    fs::write(target.join("foreign_dir/c.txt"), b"theirs").expect("c");
    // It also replaces one of this run's files at the same path. Ours is moved aside rather than
    // unlinked, so its inode stays allocated and the new file cannot reuse its number.
    fs::rename(target.join("sub/b.txt"), dir.path().join("set-aside")).expect("move ours aside");
    fs::write(target.join("sub/b.txt"), b"replaced").expect("replace");

    let mut made = Vec::new();
    sevenz::rollback_moved(&root, &mut nodes, &mut made);

    assert!(
        !target.join("a.txt").exists(),
        "our untouched file is removed"
    );
    assert_eq!(
        fs::read(target.join("foreign.txt")).expect("kept"),
        b"theirs"
    );
    assert_eq!(
        fs::read(target.join("foreign_dir/c.txt")).expect("kept"),
        b"theirs"
    );
    assert_eq!(
        fs::read(target.join("sub/b.txt")).expect("kept"),
        b"replaced"
    );
    assert!(target.is_dir(), "a directory with foreign contents stays");
}

#[test]
fn rollback_leaves_a_recorded_path_alone_when_its_identity_changed() {
    let dir = scratch("rollback-swap");
    let (root, target, mut nodes) = moved_item(dir.path());
    // Another writer puts its own file at a recorded path. Ours is moved aside, not unlinked, so
    // the new file cannot take over its inode number.
    fs::rename(target.join("a.txt"), dir.path().join("set-aside")).expect("move ours aside");
    fs::write(target.join("a.txt"), b"theirs").expect("their a.txt");

    let mut made = Vec::new();
    sevenz::rollback_moved(&root, &mut nodes, &mut made);

    assert_eq!(fs::read(target.join("a.txt")).expect("kept"), b"theirs");
}

/// PID alone is not unique when test processes share TMPDIR or reuse PIDs. A fresh tag per
/// fixture keeps each executable script's inode private, so no foreign writer can make `execve`
/// fail with ETXTBSY ("Text file busy").
fn unique_tag() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn scratch(name: &str) -> Scratch {
    Scratch::new(&format!("7z-{name}-{}", unique_tag()))
}

/// Writes an executable `sh` script that stands in for `7z`.
fn fake_tool(dir: &Path, script: &str) -> PathBuf {
    let path = dir.join(format!("fake7z-{}", unique_tag()));
    // Close and flush the writer before any spawn: a script still open for writing is ETXTBSY.
    {
        let mut file = File::create(&path).expect("tool");
        file.write_all(format!("#!/bin/sh\n{script}\n").as_bytes())
            .expect("tool write");
        file.flush().expect("tool flush");
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// Shell `case` body: `l` prints `listing`, `x` runs `on_extract` with `$out` set to the `-o` dir.
fn script(listing_file: &Path, on_extract: &str) -> String {
    format!(
        "case \"$1\" in\n  l) cat '{}' ;;\n  x)\n    for a in \"$@\"; do case \"$a\" in -o*) out=\"${{a#-o}}\" ;; esac; done\n    {on_extract}\n    ;;\nesac",
        listing_file.display()
    )
}

#[test]
fn traversal_name_in_listing_stops_before_the_tool_extracts() {
    let dir = scratch("traversal");
    let marker = dir.path().join("ran");
    let listing = dir.path().join("listing.txt");
    fs::write(
        &listing,
        "----------\nPath = ../escape.txt\nSize = 1\nAttributes = A -rw-r--r--\n",
    )
    .expect("listing");
    let tool = fake_tool(
        dir.path(),
        &script(&listing, &format!("touch '{}'", marker.display())),
    );
    let out = dir.path().join("out");
    let err = sevenz::extract_with(
        &tool,
        &dir.path().join("x.7z"),
        &out,
        &[],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, ArchiveError::UnsafePath(_)), "got {err}");
    assert!(!marker.exists(), "tool extracted despite a hostile name");
    assert!(!out.exists(), "destination created before the check");
    assert!(!dir.path().join("escape.txt").exists());
}

#[test]
fn symlink_produced_by_the_tool_is_removed_not_moved() {
    let dir = scratch("symlink");
    let listing = dir.path().join("listing.txt");
    fs::write(&listing, LISTING).expect("listing");
    let tool = fake_tool(
        dir.path(),
        &script(
            &listing,
            "mkdir -p \"$out/ok\" \"$out/other\"; echo hi > \"$out/ok/a.txt\"; echo b > \"$out/other/b.txt\"; ln -s /etc/hostname \"$out/link\"",
        ),
    );
    let out = dir.path().join("out");
    let summary = sevenz::extract_with(
        &tool,
        &dir.path().join("x.7z"),
        &out,
        &[],
        &CancelToken::new(),
        &mut |_| {},
    )
    .expect("extract");
    assert!(out.join("ok/a.txt").is_file());
    assert!(
        fs::symlink_metadata(out.join("link")).is_err(),
        "symlink created"
    );
    assert!(summary.skipped >= 1);
    let leftover = fs::read_dir(&out).expect("out").any(|e| {
        e.expect("entry")
            .file_name()
            .to_string_lossy()
            .starts_with(".flamewm-7z-stage")
    });
    assert!(!leftover, "staging directory left behind");
}

#[test]
fn symlink_entries_and_descendants_are_excluded() {
    let listed = [
        (PathBuf::from("ok"), Kind::Dir),
        (PathBuf::from("ok/a.txt"), Kind::File),
        (PathBuf::from("link"), Kind::Symlink),
        (PathBuf::from("link/tmp/x"), Kind::File),
        (PathBuf::from("linkx"), Kind::File),
        (PathBuf::from("other/link"), Kind::File),
        (PathBuf::from("-dash"), Kind::File),
    ];
    assert_eq!(
        sevenz::symlink_exclusions(&listed),
        vec![PathBuf::from("link"), PathBuf::from("link/tmp/x")]
    );
}

#[test]
fn selection_moves_only_the_selected_top_level_item() {
    let dir = scratch("select");
    let listing = dir.path().join("listing.txt");
    fs::write(&listing, LISTING).expect("listing");
    let tool = fake_tool(
        dir.path(),
        &script(
            &listing,
            "mkdir -p \"$out/ok\" \"$out/other\"; echo hi > \"$out/ok/a.txt\"; echo b > \"$out/other/b.txt\"",
        ),
    );
    let out = dir.path().join("out");
    sevenz::extract_with(
        &tool,
        &dir.path().join("x.7z"),
        &out,
        &[PathBuf::from("ok")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .expect("extract");
    assert!(out.join("ok/a.txt").is_file());
    assert!(!out.join("other").exists());
}

#[test]
fn selection_of_a_folder_and_its_child_extracts_both_orders() {
    for selection in [["ok", "ok/a.txt"], ["ok/a.txt", "ok"]] {
        let dir = scratch("nested-select");
        let listing = dir.path().join("listing.txt");
        fs::write(&listing, LISTING).expect("listing");
        let tool = fake_tool(
            dir.path(),
            &script(
                &listing,
                "mkdir -p \"$out/ok\"; echo hi > \"$out/ok/a.txt\"; echo b > \"$out/ok/b.txt\"",
            ),
        );
        let out = dir.path().join("out");
        let roots: Vec<PathBuf> = selection.iter().map(|name| PathBuf::from(*name)).collect();
        sevenz::extract_with(
            &tool,
            &dir.path().join("x.7z"),
            &out,
            &roots,
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap_or_else(|err| panic!("{selection:?} must extract: {err}"));
        assert_eq!(fs::read(out.join("ok/a.txt")).expect("a.txt"), b"hi\n");
        assert_eq!(fs::read(out.join("ok/b.txt")).expect("b.txt"), b"b\n");
    }
}

#[test]
fn existing_target_is_refused_before_any_move() {
    let dir = scratch("clash");
    let listing = dir.path().join("listing.txt");
    fs::write(&listing, LISTING).expect("listing");
    let tool = fake_tool(
        dir.path(),
        &script(
            &listing,
            "mkdir -p \"$out/ok\" \"$out/other\"; echo hi > \"$out/ok/a.txt\"; echo b > \"$out/other/b.txt\"",
        ),
    );
    let out = dir.path().join("out");
    fs::create_dir_all(out.join("other")).expect("existing");
    let err = sevenz::extract_with(
        &tool,
        &dir.path().join("x.7z"),
        &out,
        &[],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, ArchiveError::Io(_)), "got {err}");
    assert!(!out.join("ok").exists(), "partial move happened");
}

#[test]
fn cancel_kills_a_running_tool_promptly() {
    let dir = scratch("cancel");
    let listing = dir.path().join("listing.txt");
    fs::write(&listing, LISTING).expect("listing");
    let tool = fake_tool(dir.path(), &script(&listing, "sleep 30"));
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let timer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        trigger.cancel();
    });
    let started = Instant::now();
    let out = dir.path().join("out");
    let err = sevenz::extract_with(
        &tool,
        &dir.path().join("x.7z"),
        &out,
        &[],
        &cancel,
        &mut |_: Progress| {},
    )
    .unwrap_err();
    timer.join().expect("timer");
    assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "cancel too slow"
    );
    assert!(!out.exists(), "cancelled run left a destination");
}

#[test]
fn real_7z_round_trip_when_installed() {
    if Command::new("7z").arg("-h").output().is_err()
        && Command::new("7zz").arg("-h").output().is_err()
    {
        eprintln!("SKIP: no 7z or 7zz on PATH");
        return;
    }
    let dir = scratch("real");
    make_tree(dir.path());
    let archive = dir.path().join("real.7z");
    create(
        &archive,
        &[dir.path().join("tree")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .expect("create");
    let entries = list(&archive).expect("list");
    assert!(
        entries
            .iter()
            .any(|e| e.path == Path::new("tree/sub/b.txt"))
    );
    let out = dir.path().join("out");
    extract(&archive, &out, &[], &CancelToken::new(), &mut |_| {}).expect("extract");
    assert_eq!(fs::read(out.join("tree/a.txt")).unwrap(), b"alpha");
    assert_eq!(fs::read(out.join("tree/sub/b.txt")).unwrap(), b"bravo");
}
