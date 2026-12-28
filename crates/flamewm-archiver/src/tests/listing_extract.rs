use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use super::{Scratch, make_tar, make_tar_gz, make_zip, mark_first_entry_unix_dir};
use crate::{
    ArchiveError, CancelToken, Kind, Progress, extract, extract_once, list, list_cancellable,
    visit_cancellable,
};

#[test]
fn lists_zip_entries_with_kinds_and_sizes() {
    let dir = Scratch::new("list-zip");
    let archive = dir.path().join("a.zip");
    make_zip(
        &archive,
        &[("docs/", None), ("docs/note.txt", Some(b"hello"))],
    );
    let entries = list(&archive).expect("list");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].kind, Kind::Dir);
    assert_eq!(entries[1].kind, Kind::File);
    assert_eq!(entries[1].size, 5);
    assert_eq!(entries[1].path, PathBuf::from("docs/note.txt"));
}

#[test]
fn lists_tar_gz_entries() {
    let dir = Scratch::new("list-tgz");
    let archive = dir.path().join("a.tar.gz");
    make_tar_gz(
        &archive,
        &[("d", b'5', b""), ("d/x.bin", b'0', b"12345678")],
    );
    let entries = list(&archive).expect("list");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].size, 8);
    assert_eq!(entries[1].kind, Kind::File);
}

/// Every compressed tar must list through the same tar path, so a decoder mix-up shows up here.
#[test]
fn lists_entries_of_every_tar_variant() {
    for name in [
        "l.tar",
        "l.tar.gz",
        "l.tgz",
        "l.tar.xz",
        "l.txz",
        "l.tar.bz2",
        "l.tbz2",
        "l.tbz",
        "l.tar.zst",
        "l.tzst",
    ] {
        let dir = Scratch::new(&format!("list-{name}"));
        let archive = dir.path().join(name);
        make_tar(
            &archive,
            &[("d", b'5', b""), ("d/x.bin", b'0', b"12345678")],
        );
        let entries = list(&archive).expect("list");
        assert_eq!(entries.len(), 2, "{name}");
        assert_eq!(entries[0].kind, Kind::Dir, "{name}");
        assert_eq!(entries[1].kind, Kind::File, "{name}");
        assert_eq!(entries[1].size, 8, "{name}");
        assert_eq!(entries[1].path, PathBuf::from("d/x.bin"), "{name}");
    }
}

#[test]
fn extracts_all_zip_entries_with_progress() {
    let dir = Scratch::new("extract-zip");
    let archive = dir.path().join("a.zip");
    make_zip(
        &archive,
        &[
            ("top/", None),
            ("top/one.txt", Some(b"one")),
            ("two.txt", Some(b"22")),
        ],
    );
    let out = dir.path().join("out");
    let cancel = CancelToken::new();
    let mut last = Progress::default();
    let mut sink = |p: Progress| last = p;
    let summary = extract(&archive, &out, &[], &cancel, &mut sink).expect("extract");
    assert_eq!(fs::read(out.join("top/one.txt")).unwrap(), b"one");
    assert_eq!(fs::read(out.join("two.txt")).unwrap(), b"22");
    assert_eq!(summary.files, 2);
    assert_eq!(summary.bytes, 5);
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(last.bytes_total, 5);
    assert_eq!(last.entries_done, last.entries_total);
    assert_eq!(last.entries_total, 3);
}

#[test]
fn zip_directory_mode_without_trailing_slash_extracts_its_children() {
    let dir = Scratch::new("zip-mode-dir");
    let archive = dir.path().join("a.zip");
    let members: [(&str, Option<&[u8]>); 2] =
        [("d", Some(&b""[..])), ("d/a.txt", Some(&b"hi"[..]))];
    make_zip(&archive, &members);
    mark_first_entry_unix_dir(&archive);
    let entries = list(&archive).expect("list");
    assert_eq!(entries[0].path, PathBuf::from("d"));
    assert_eq!(entries[0].kind, Kind::Dir);
    assert_eq!(entries[1].kind, Kind::File);
    let out = dir.path().join("out");
    let cancel = CancelToken::new();
    let mut sink = |_: Progress| {};
    extract(&archive, &out, &[], &cancel, &mut sink).expect("extract");
    assert!(out.join("d").is_dir());
    assert_eq!(fs::read(out.join("d/a.txt")).unwrap(), b"hi");
}

#[test]
fn extracts_only_selected_directory() {
    let dir = Scratch::new("extract-select");
    let archive = dir.path().join("a.tar.gz");
    make_tar_gz(
        &archive,
        &[
            ("keep", b'5', b""),
            ("keep/a.txt", b'0', b"A"),
            ("skip.txt", b'0', b"S"),
        ],
    );
    let out = dir.path().join("out");
    let cancel = CancelToken::new();
    extract(
        &archive,
        &out,
        &[PathBuf::from("keep")],
        &cancel,
        &mut |_| {},
    )
    .expect("extract");
    assert_eq!(fs::read(out.join("keep/a.txt")).unwrap(), b"A");
    assert!(!out.join("skip.txt").exists());
}

/// The window hands over raw entry names, which may carry a `./` prefix the archive itself does
/// not use. Selection must still match, or "Extract selected" silently extracts nothing.
#[test]
fn selected_dot_prefixed_root_matches_sanitised_entries() {
    let dir = Scratch::new("extract-select-dot");
    let archive = dir.path().join("a.zip");
    make_zip(
        &archive,
        &[("keep/a.txt", Some(b"A")), ("skip.txt", Some(b"S"))],
    );
    let out = dir.path().join("out");
    let mut seen = Progress::default();
    let mut sink = |p: Progress| seen = p;
    extract(
        &archive,
        &out,
        &[PathBuf::from("./keep/")],
        &CancelToken::new(),
        &mut sink,
    )
    .expect("extract");
    assert_eq!(fs::read(out.join("keep/a.txt")).unwrap(), b"A");
    assert!(!out.join("skip.txt").exists());
    // This archive carries no `keep/` directory entry, so the file is the only selected entry.
    assert_eq!(seen.entries_total, 1, "the selected file is in the job");
}

/// A selection that names nothing is an error before any write: a selection that sanitises away
/// must not fall back to "empty selection means everything", and must not report an empty success.
#[test]
fn selection_that_sanitises_away_or_matches_nothing_errors_and_writes_nothing() {
    let dir = Scratch::new("extract-select-empty");
    let archive = dir.path().join("a.zip");
    make_zip(&archive, &[("only.txt", Some(b"O"))]);
    for selection in [
        PathBuf::from("./"),
        PathBuf::from("."),
        PathBuf::from("nope"),
    ] {
        let out = dir.path().join("out");
        let err = extract(
            &archive,
            &out,
            std::slice::from_ref(&selection),
            &CancelToken::new(),
            &mut |_| {},
        )
        .expect_err("a selection that names nothing is an error");
        assert!(
            matches!(err, ArchiveError::Io(ref io) if io.kind() == std::io::ErrorKind::NotFound),
            "{selection:?}: {err}"
        );
        assert!(!out.exists(), "{selection:?} creates no destination");
    }
}

/// Planning hands `choose` each top-level name once, sorted, however many entries sit under it.
/// The 2000 nested entries must not add 2000 names to the list.
#[test]
fn planning_passes_each_top_level_name_once_in_order() {
    let dir = Scratch::new("plan-top-names");
    let archive = dir.path().join("many.zip");
    let nested: Vec<String> = (0..2000).map(|i| format!("top/f{i}.txt")).collect();
    let mut entries: Vec<(&str, Option<&[u8]>)> = nested
        .iter()
        .map(|name| (name.as_str(), Some(&b"x"[..])))
        .collect();
    entries.push(("zeta.txt", Some(&b"z"[..])));
    entries.push(("alpha/", None));
    entries.push(("alpha/a.txt", Some(&b"a"[..])));
    make_zip(&archive, &entries);

    let out = dir.path().join("out");
    let mut seen = Vec::new();
    extract_once(
        &archive,
        &[PathBuf::from("alpha/a.txt")],
        |top| {
            seen = top.to_vec();
            out.clone()
        },
        &CancelToken::new(),
        &mut |_| {},
    )
    .expect("extract");
    let expected: Vec<OsString> = ["alpha", "top", "zeta.txt"]
        .iter()
        .copied()
        .map(OsString::from)
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(fs::read(out.join("alpha/a.txt")).unwrap(), b"a");
}

/// A cancelled extraction must not leave the half-written tree behind, but must never delete a
/// destination the user already owned.
#[test]
fn cancel_removes_only_a_destination_it_created() {
    let dir = Scratch::new("cancel-tree");
    let archive = dir.path().join("big.zip");
    let first = vec![1u8; 4 * 1024 * 1024];
    let second = vec![2u8; 4 * 1024 * 1024];
    make_zip(
        &archive,
        &[("a.bin", Some(&first)), ("b.bin", Some(&second))],
    );

    let fresh = dir.path().join("fresh");
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    // Progress is coalesced, so a short job may deliver only the first step snapshot. The copy
    // loop re-checks the flag before every chunk, so this still stops extraction mid-file.
    let mut sink = |p: Progress| {
        if p.bytes_done > 0 {
            trigger.cancel();
        }
    };
    let err = extract(&archive, &fresh, &[], &cancel, &mut sink).unwrap_err();
    assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    assert!(!fresh.exists(), "a cancelled tree it created is removed");

    let existing = dir.path().join("existing");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("keep.txt"), b"mine").unwrap();
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    // Progress is coalesced, so a short job may deliver only the first step snapshot. The copy
    // loop re-checks the flag before every chunk, so this still stops extraction mid-file.
    let mut sink = |p: Progress| {
        if p.bytes_done > 0 {
            trigger.cancel();
        }
    };
    let err = extract(&archive, &existing, &[], &cancel, &mut sink).unwrap_err();
    assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    assert_eq!(fs::read(existing.join("keep.txt")).unwrap(), b"mine");
    assert!(!existing.join("a.bin").exists(), "partial file removed");
}

#[test]
fn cancelled_extract_keeps_the_entries_it_finished() {
    let dir = Scratch::new("cancel-kept");
    let archive = dir.path().join("kept.zip");
    let small = b"done".to_vec();
    let big = vec![3u8; 4 * 1024 * 1024];
    make_zip(&archive, &[("a.txt", Some(&small)), ("b.bin", Some(&big))]);

    let dest = dir.path().join("out");
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    // Progress snapshots are spaced by a minimum interval, and a fast job would otherwise
    // deliver only the first-bytes snapshot and the final one. Holding the first snapshot for
    // longer than that interval lets `a.txt`'s completion snapshot (`entries_done == 1`) through
    // before the next entry starts, so cancelling there stops the job after `a.txt` is in place.
    let mut sink = |p: Progress| {
        if p.entries_done == 1 {
            trigger.cancel();
        } else if p.bytes_done > 0 {
            std::thread::sleep(
                crate::progress::MIN_INTERVAL + std::time::Duration::from_millis(20),
            );
        }
    };
    let err = extract(&archive, &dest, &[], &cancel, &mut sink).unwrap_err();
    assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"done");
    assert!(
        !dest.join("b.bin").exists(),
        "the unfinished entry is absent"
    );
}

#[test]
fn cancelled_listing_returns_cancelled_for_every_streamed_format() {
    let dir = Scratch::new("cancel-list");
    let zip = dir.path().join("c.zip");
    let tgz = dir.path().join("c.tar.gz");
    make_zip(&zip, &[("a.txt", Some(b"a")), ("b.txt", Some(b"b"))]);
    make_tar_gz(&tgz, &[("a.txt", b'0', b"a"), ("b.txt", b'0', b"b")]);
    let cancel = CancelToken::new();
    cancel.cancel();
    for archive in [&zip, &tgz] {
        let err = list_cancellable(archive, &cancel).unwrap_err();
        assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    }
}

#[test]
fn listing_with_a_live_token_matches_plain_list() {
    let dir = Scratch::new("live-list");
    let archive = dir.path().join("live.tar.gz");
    make_tar_gz(
        &archive,
        &[("d", b'5', b""), ("d/x.bin", b'0', b"12345678")],
    );
    let live = CancelToken::new();
    let with_token = list_cancellable(&archive, &live).expect("list");
    assert_eq!(with_token, list(&archive).expect("plain list"));
}

/// Cancelling from inside the walk stops it before the next entry: exactly the entries visited
/// before the cancel are seen, and the walk reports `Cancelled`, not the error the stop surfaced as.
#[test]
fn visit_cancelled_mid_walk_stops_before_the_next_entry() {
    let dir = Scratch::new("cancel-visit");
    let archive = dir.path().join("walk.tar.gz");
    make_tar_gz(
        &archive,
        &[
            ("a", b'0', b"1"),
            ("b", b'0', b"2"),
            ("c", b'0', b"3"),
            ("d", b'0', b"4"),
        ],
    );
    let cancel = CancelToken::new();
    let mut seen = Vec::new();
    let err = visit_cancellable(&archive, &cancel, |entry, _| {
        seen.push(entry.path);
        if seen.len() == 2 {
            cancel.cancel();
        }
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(err, ArchiveError::Cancelled), "got {err}");
    assert_eq!(seen, vec![PathBuf::from("a"), PathBuf::from("b")]);
}
