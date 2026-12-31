use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use super::{Scratch, make_tree};
use crate::create::spool_read_source;
use crate::{ArchiveError, CancelToken, Format, Progress, add, create, extract, list, remove};

/// One spool record in the layout `spool_write_source` writes: two `u32` lengths, `is_dir`, `size`,
/// `mode`, then the body bytes as given (the caller states how many the lengths claim).
fn spool_record(disk_len: u32, name_len: u32, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&disk_len.to_le_bytes());
    bytes.extend_from_slice(&name_len.to_le_bytes());
    bytes.push(0);
    bytes.extend_from_slice(&5u64.to_le_bytes());
    bytes.extend_from_slice(&0o644u32.to_le_bytes());
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn spool_record_reads_back_and_consumes_exactly_its_bytes() {
    let dir = Scratch::new("spool-record");
    let spool = dir.path().join("spool");
    fs::write(&spool, spool_record(3, 1, b"a/bb")).unwrap();
    let mut reader = BufReader::new(File::open(&spool).unwrap());
    let mut remaining = fs::metadata(&spool).unwrap().len();
    let source = spool_read_source(&mut reader, &mut remaining)
        .unwrap()
        .expect("one record");
    assert_eq!(source.disk, PathBuf::from("a/b"));
    assert_eq!(source.name, PathBuf::from("b"));
    assert_eq!(source.size, 5);
    assert_eq!(source.mode, 0o644);
    assert_eq!(remaining, 0);
    assert!(
        spool_read_source(&mut reader, &mut remaining)
            .unwrap()
            .is_none()
    );
}

#[test]
fn spool_length_beyond_the_rest_of_the_file_is_invalid_data() {
    let dir = Scratch::new("spool-oversized");
    let spool = dir.path().join("spool");
    // (disk, name) lengths that each claim far more than the ten body bytes on disk.
    let claims: [(u32, u32); 3] = [(1u32 << 30, 0u32), (0u32, 1u32 << 30), (u32::MAX, u32::MAX)];
    for (disk_len, name_len) in claims {
        fs::write(&spool, spool_record(disk_len, name_len, &[b'x'; 10])).unwrap();
        let mut reader = BufReader::new(File::open(&spool).unwrap());
        let mut remaining = fs::metadata(&spool).unwrap().len();
        match spool_read_source(&mut reader, &mut remaining) {
            Err(ArchiveError::Io(err)) => assert_eq!(err.kind(), io::ErrorKind::InvalidData),
            other => panic!("expected InvalidData, got {other:?}"),
        }
    }
}

/// Every format `create` can write; used by the round-trip and mode tests so a new format cannot
/// be added to `Format` without being exercised here.
const CREATE_FORMATS: [&str; 6] = [
    "rt.zip",
    "rt.tar",
    "rt.tar.gz",
    "rt.tar.xz",
    "rt.tar.bz2",
    "rt.tar.zst",
];

#[test]
fn create_then_list_and_extract_round_trip_for_each_format() {
    for name in CREATE_FORMATS {
        let dir = Scratch::new(&format!("create-{name}"));
        make_tree(dir.path());
        let archive = dir.path().join(name);
        let inputs = vec![dir.path().join("tree")];
        let summary = create(&archive, &inputs, &CancelToken::new(), &mut |_| {}).expect("create");
        assert_eq!(summary.files, 2, "{name}");
        assert!(!dir.path().join(format!(".{name}.partial")).exists());

        let names: Vec<_> = list(&archive)
            .expect("list")
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert!(
            names.contains(&PathBuf::from("tree/sub/b.txt")),
            "{name}: {names:?}"
        );

        let out = dir.path().join("out");
        extract(&archive, &out, &[], &CancelToken::new(), &mut |_| {}).expect("extract");
        assert_eq!(
            std::fs::read(out.join("tree/sub/b.txt")).unwrap(),
            b"bravo",
            "{name}"
        );
        assert_eq!(
            std::fs::read(out.join("tree/a.txt")).unwrap(),
            b"alpha",
            "{name}"
        );
    }
}

/// The short spellings must resolve to the same format as the long ones, or an archive the user
/// named `x.txz` would be rejected while `x.tar.xz` works.
#[test]
fn every_accepted_extension_detects() {
    for (name, expected) in [
        ("a.zip", Format::Zip),
        ("a.tar", Format::Tar),
        ("a.tar.gz", Format::TarGz),
        ("a.tgz", Format::TarGz),
        ("a.tar.xz", Format::TarXz),
        ("a.txz", Format::TarXz),
        ("a.tar.bz2", Format::TarBz2),
        ("a.tbz2", Format::TarBz2),
        ("a.tbz", Format::TarBz2),
        ("a.tar.zst", Format::TarZst),
        ("a.tzst", Format::TarZst),
        ("A.TZST", Format::TarZst),
        ("A.TAR.XZ", Format::TarXz),
        ("A.TBZ2", Format::TarBz2),
        ("a.7z", Format::SevenZ),
    ] {
        assert_eq!(
            Format::detect(&PathBuf::from(name)).ok(),
            Some(expected),
            "{name} must detect"
        );
    }
    for name in ["a.rar", "a.xz", "a.bz2", "a"] {
        assert!(
            matches!(
                Format::detect(&PathBuf::from(name)),
                Err(ArchiveError::Unsupported(_))
            ),
            "{name} must stay unsupported"
        );
    }
}

/// A compressed tar must not be read as a plain tar: the suffix list is ordered longest-first.
#[test]
fn suffix_stripping_prefers_the_longest_extension() {
    assert_eq!(Format::strip_suffix("a.tar.gz"), Some("a"));
    assert_eq!(Format::strip_suffix("a.tar.xz"), Some("a"));
    assert_eq!(Format::strip_suffix("a.tar.bz2"), Some("a"));
    assert_eq!(Format::strip_suffix("a.tar.zst"), Some("a"));
    assert_eq!(Format::strip_suffix("a.tbz2"), Some("a"));
    assert_eq!(Format::strip_suffix("a.tar"), Some("a"));
    assert_eq!(Format::strip_suffix("a.zip"), Some("a"));
    assert_eq!(Format::strip_suffix("a.txt"), None);
}

/// Suffixes match ASCII case-insensitively, like `Format::detect`, so the folder name drops them.
#[test]
fn suffix_stripping_ignores_ascii_case() {
    assert_eq!(Format::strip_suffix("Photos.ZIP"), Some("Photos"));
    assert_eq!(Format::strip_suffix("backup.TAR.GZ"), Some("backup"));
    assert_eq!(Format::strip_suffix("a.Tgz"), Some("a"));
    assert_eq!(Format::strip_suffix(".zip"), Some(""));
    assert_eq!(Format::strip_suffix("z"), None);
}

#[test]
fn unix_mode_survives_round_trip_for_each_format() {
    use std::os::unix::fs::PermissionsExt;
    for name in CREATE_FORMATS {
        let dir = Scratch::new(&format!("mode-{name}"));
        make_tree(dir.path());
        let script = dir.path().join("tree/run.sh");
        std::fs::write(&script, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let archive = dir.path().join(name);
        create(
            &archive,
            &[dir.path().join("tree")],
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap();
        let out = dir.path().join("out");
        extract(&archive, &out, &[], &CancelToken::new(), &mut |_| {}).unwrap();
        let mode = std::fs::metadata(out.join("tree/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755, "{name}");
    }
}

/// Selection and progress must behave the same for the newly supported tars as for tar.gz.
#[test]
fn select_and_progress_work_for_xz_and_bz2() {
    for name in ["sel.tar.xz", "sel.tar.bz2", "sel.tar.zst"] {
        let dir = Scratch::new(&format!("select-{name}"));
        make_tree(dir.path());
        let archive = dir.path().join(name);
        create(
            &archive,
            &[dir.path().join("tree")],
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap();
        let out = dir.path().join("out");
        let mut last = Progress::default();
        let mut sink = |p: Progress| last = p;
        extract(
            &archive,
            &out,
            &[PathBuf::from("./tree/sub")],
            &CancelToken::new(),
            &mut sink,
        )
        .expect("extract");
        assert_eq!(std::fs::read(out.join("tree/sub/b.txt")).unwrap(), b"bravo");
        assert!(!out.join("tree/a.txt").exists(), "{name}");
        assert_eq!(last.bytes_done, last.bytes_total, "{name}");
        assert_eq!(last.bytes_total, 5, "{name}: only b.txt is in the job");
        assert_eq!(last.entries_total, 2, "{name}: dir entry plus one file");
    }
}

/// `create` must refuse an existing output (regular file, other format, or dangling symlink) before
/// writing anything, and leave it byte-for-byte as it was.
#[test]
fn create_refuses_existing_output_and_keeps_it() {
    let dir = Scratch::new("create-refuse-existing");
    let src = dir.path().join("input.txt");
    std::fs::write(&src, b"payload").unwrap();
    let names = ["exists.zip", "exists.tar.gz", "exists.7z"];
    for name in names {
        std::fs::write(dir.path().join(name), b"precious").unwrap();
    }
    std::os::unix::fs::symlink(dir.path().join("missing"), dir.path().join("dangling.zip"))
        .unwrap();

    for name in names.iter().copied().chain(["dangling.zip"]) {
        let out = dir.path().join(name);
        let err = create(
            &out,
            std::slice::from_ref(&src),
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(
            matches!(err, ArchiveError::Io(ref e) if e.kind() == std::io::ErrorKind::AlreadyExists),
            "{name}: got {err}"
        );
    }
    for name in names {
        assert_eq!(
            std::fs::read(dir.path().join(name)).unwrap(),
            b"precious",
            "{name}"
        );
    }
    assert!(
        std::fs::symlink_metadata(dir.path().join("dangling.zip"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // Only the input, the kept outputs and the dangling link: no `.partial` or spool was left.
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1 + names.len() + 1
    );
}

/// `sync_and_rename` replaces only when asked: create's no-replace publish keeps an existing target,
/// while edit's rewrite (`replace = true`) overwrites it.
#[test]
fn publish_replaces_only_when_asked() {
    let dir = Scratch::new("publish-replace-flag");
    let target = dir.path().join("target.bin");
    let partial = dir.path().join(".target.bin.partial");
    std::fs::write(&target, b"old").unwrap();
    std::fs::write(&partial, b"new").unwrap();

    let cancel = CancelToken::new();
    let err = crate::writer::sync_and_rename(&partial, &target, false, &cancel)
        .expect_err("no-replace publish must refuse an existing target");
    assert!(matches!(
        &err,
        ArchiveError::Io(error) if error.kind() == std::io::ErrorKind::AlreadyExists
    ));
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    assert_eq!(std::fs::read(&partial).unwrap(), b"new");

    crate::writer::sync_and_rename(&partial, &target, true, &cancel).expect("replacing publish");
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert!(!partial.exists());
}

/// A cancel seen at the publish gate (the sync runs before it, so a cancel during the sync lands
/// here) renames nothing: the target keeps its old bytes and the partial is left for the caller.
#[test]
fn publish_refuses_after_cancel_and_keeps_target() {
    let dir = Scratch::new("publish-cancelled");
    let target = dir.path().join("target.bin");
    let partial = dir.path().join(".target.bin.partial");
    std::fs::write(&target, b"old").unwrap();
    std::fs::write(&partial, b"new").unwrap();

    let cancel = CancelToken::new();
    cancel.cancel();
    let err = crate::writer::sync_and_rename(&partial, &target, true, &cancel)
        .expect_err("a cancelled publish must not rename");
    assert!(matches!(err, ArchiveError::Cancelled));
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    assert_eq!(std::fs::read(&partial).unwrap(), b"new");
}

#[test]
fn cancel_mid_create_removes_partial_output() {
    for name in ["c.tar.xz", "c.tar.bz2", "c.tar.zst"] {
        let dir = Scratch::new(&format!("cancel-create-{name}"));
        make_tree(dir.path());
        std::fs::write(dir.path().join("tree/big.bin"), vec![1u8; 4 * 1024 * 1024]).unwrap();
        let archive = dir.path().join(name);
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        // Progress is coalesced, so a short job may deliver only the first step snapshot. The
        // copy loop re-checks the flag before every chunk, so cancelling on the first real
        // progress still stops the job mid-file.
        let mut sink = |p: Progress| {
            if p.bytes_done > 0 {
                trigger.cancel();
            }
        };
        let err = create(&archive, &[dir.path().join("tree")], &cancel, &mut sink).unwrap_err();
        assert!(matches!(err, ArchiveError::Cancelled), "{name}: got {err}");
        assert!(!archive.exists(), "{name}");
        assert!(
            !dir.path().join(format!(".{name}.partial")).exists(),
            "{name}: partial removed"
        );
    }
}

#[test]
fn cancel_before_the_counting_walk_stops_without_reporting_or_leaving_files() {
    let dir = Scratch::new("cancel-before-walk");
    make_tree(dir.path());
    let archive = dir.path().join("pre.zip");
    let cancel = CancelToken::new();
    cancel.cancel();
    // The constructor's starting snapshot is only sent once the counting walk has finished, so a
    // cancel that lands before the walk must produce no progress at all.
    let mut snapshots = 0usize;
    let mut sink = |_: Progress| snapshots += 1;
    let err = create(&archive, &[dir.path().join("tree")], &cancel, &mut sink).unwrap_err();
    assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    assert_eq!(snapshots, 0, "no progress is reported for a cancelled walk");
    assert!(!archive.exists());
    assert!(!dir.path().join(".pre.zip.partial").exists());
    assert!(!dir.path().join(".pre.zip.partial.sources").exists());
}

#[test]
fn remove_and_add_rewrite_archive() {
    let dir = Scratch::new("edit");
    make_tree(dir.path());
    let archive = dir.path().join("e.zip");
    create(
        &archive,
        &[dir.path().join("tree")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();

    remove(
        &archive,
        &[PathBuf::from("tree/a.txt")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    let names: Vec<_> = list(&archive)
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert!(!names.contains(&PathBuf::from("tree/a.txt")));
    assert!(names.contains(&PathBuf::from("tree/sub/b.txt")));

    let extra = dir.path().join("extra.txt");
    std::fs::write(&extra, b"new").unwrap();
    add(&archive, &[extra], false, &CancelToken::new(), &mut |_| {}).unwrap();
    let out = dir.path().join("out");
    extract(&archive, &out, &[], &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(std::fs::read(out.join("extra.txt")).unwrap(), b"new");
    assert_eq!(std::fs::read(out.join("tree/sub/b.txt")).unwrap(), b"bravo");
    assert!(!out.join("tree/a.txt").exists());
}

/// Adding a folder that holds the archive must not copy the archive or its partial into the new
/// archive, and the partial is renamed onto the archive so no leftover file remains beside it.
#[test]
fn add_folder_containing_the_archive_skips_it_and_its_partial() {
    let dir = Scratch::new("edit-self");
    let folder = dir.path().join("d");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("x.txt"), b"x").unwrap();
    let archive = folder.join("a.zip");
    create(
        &archive,
        &[folder.join("x.txt")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();

    add(
        &archive,
        std::slice::from_ref(&folder),
        false,
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();

    let names: Vec<PathBuf> = list(&archive)
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert!(names.contains(&PathBuf::from("d/x.txt")));
    assert!(
        !names.iter().any(|p| {
            let text = p.to_string_lossy();
            text.contains("a.zip") || text.contains("partial")
        }),
        "archive or partial leaked into the archive: {names:?}"
    );
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
}

/// `add` onto a name the archive already holds is refused without `replace`, leaving the archive
/// untouched; with `replace` the clashing entry is dropped and counted in `Summary::replaced`.
#[test]
fn add_refuses_a_clash_unless_replace_is_set() {
    let dir = Scratch::new("edit-clash");
    let archive = dir.path().join("c.zip");
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, b"first").unwrap();
    create(
        &archive,
        std::slice::from_ref(&notes),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    let before = std::fs::read(&archive).unwrap();

    let refused = add(
        &archive,
        std::slice::from_ref(&notes),
        false,
        &CancelToken::new(),
        &mut |_| {},
    );
    assert!(matches!(refused, Err(ArchiveError::AlreadyExists(_))));
    assert_eq!(std::fs::read(&archive).unwrap(), before);

    let summary = add(
        &archive,
        std::slice::from_ref(&notes),
        true,
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(summary.replaced, 1);
    let names: Vec<_> = list(&archive)
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(
        names
            .iter()
            .filter(|p| p.as_path() == Path::new("notes.txt"))
            .count(),
        1
    );
}

/// Editing through a symlink rewrites the archive it points at and leaves the link a link. A dangling
/// link fails before any write.
#[cfg(unix)]
#[test]
fn edit_through_symlink_rewrites_target_and_keeps_link() {
    let dir = Scratch::new("edit-symlink");
    make_tree(dir.path());
    let target = dir.path().join("real.zip");
    create(
        &target,
        &[dir.path().join("tree")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    let link = dir.path().join("link.zip");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    remove(
        &link,
        &[PathBuf::from("tree/a.txt")],
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();

    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link must survive the edit"
    );
    let names: Vec<_> = list(&target).unwrap().into_iter().map(|e| e.path).collect();
    assert!(!names.contains(&PathBuf::from("tree/a.txt")));
    assert!(names.contains(&PathBuf::from("tree/sub/b.txt")));
    let leftover = std::fs::read_dir(dir.path()).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".partial")
    });
    assert!(!leftover, "no partial may be left beside the target");

    let dangling = dir.path().join("dangling.zip");
    std::os::unix::fs::symlink(dir.path().join("missing.zip"), &dangling).unwrap();
    assert!(
        remove(
            &dangling,
            &[PathBuf::from("tree/a.txt")],
            &CancelToken::new(),
            &mut |_| {},
        )
        .is_err()
    );
    assert!(
        std::fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// Add/remove rewrite streams every kept entry through a fresh encoder, so the new compressed tars
/// must be readable after a rewrite, not only straight after create.
#[test]
fn remove_and_add_rewrite_compressed_tars() {
    for name in ["e.tar.xz", "e.tar.bz2", "e.tar.zst"] {
        let dir = Scratch::new(&format!("edit-{name}"));
        make_tree(dir.path());
        let archive = dir.path().join(name);
        create(
            &archive,
            &[dir.path().join("tree")],
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap();

        remove(
            &archive,
            &[PathBuf::from("tree/a.txt")],
            &CancelToken::new(),
            &mut |_| {},
        )
        .unwrap();
        let names: Vec<_> = list(&archive)
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert!(!names.contains(&PathBuf::from("tree/a.txt")), "{name}");
        assert!(names.contains(&PathBuf::from("tree/sub/b.txt")), "{name}");

        let extra = dir.path().join("extra.txt");
        std::fs::write(&extra, b"new").unwrap();
        add(&archive, &[extra], false, &CancelToken::new(), &mut |_| {}).unwrap();
        let out = dir.path().join("out");
        extract(&archive, &out, &[], &CancelToken::new(), &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(out.join("extra.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(out.join("tree/sub/b.txt")).unwrap(), b"bravo");
        assert!(!out.join("tree/a.txt").exists());
    }
}

#[test]
fn create_skips_preplanted_partial_symlink_without_truncating_victim() {
    let dir = Scratch::new("create-partial-symlink");
    let src = dir.path().join("input.txt");
    std::fs::write(&src, b"payload").unwrap();
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, b"original").unwrap();
    let out = dir.path().join("out.zip");
    let collided = crate::writer::unique_partial_path(&out);
    let next = crate::writer::unique_partial_path(&out);
    std::os::unix::fs::symlink(&victim, &collided).unwrap();
    let summary = crate::create::create_with_partial_candidates(
        &out,
        &[src],
        vec![collided.clone(), next.clone()].into_iter(),
        &CancelToken::new(),
        &mut |_| {},
    )
    .expect("creation retries with a different suffix");
    assert_eq!(summary.files, 1);
    assert_eq!(std::fs::read(&victim).unwrap(), b"original");
    assert!(
        std::fs::symlink_metadata(&collided)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(out.exists());
    assert!(!next.exists(), "retried partial was renamed");
}

#[test]
fn create_does_not_truncate_existing_spool_file() {
    let dir = Scratch::new("create-spool-exists");
    let src = dir.path().join("input.txt");
    std::fs::write(&src, b"payload").unwrap();
    let out = dir.path().join("out.zip");
    let partial = crate::writer::unique_partial_path(&out);
    let mut spool = partial.as_os_str().to_owned();
    spool.push(".sources");
    let spool = PathBuf::from(spool);
    std::fs::write(&spool, b"keep me").unwrap();
    let err = crate::create::create_with_partial_candidates(
        &out,
        &[src],
        vec![partial.clone()].into_iter(),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(err, ArchiveError::Io(ref e) if e.kind() == std::io::ErrorKind::AlreadyExists),
        "got {err}"
    );
    assert_eq!(std::fs::read(&spool).unwrap(), b"keep me");
    assert!(
        !partial.exists(),
        "fresh partial removed after spool failure"
    );
    assert!(!out.exists());
}

/// Names the archive stores must reach the extractor as a real xz/bzip2 stream: a plain tar with a
/// `.tar.xz` name must fail to decode rather than silently succeed.
#[test]
fn compressed_suffix_with_uncompressed_bytes_is_an_error() {
    for name in ["fake.tar.xz", "fake.tar.bz2", "fake.tar.zst"] {
        let dir = Scratch::new(&format!("fake-{name}"));
        let archive = dir.path().join(name);
        let file = std::fs::File::create(&archive).unwrap();
        let mut tar = tar::Builder::new(file);
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "a.txt", &b"x"[..]).unwrap();
        tar.finish().unwrap();
        assert!(
            list(&archive).is_err(),
            "{name}: plain tar bytes must not decode"
        );
    }
}
