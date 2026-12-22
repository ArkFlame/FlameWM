//! Streamed local listings must match the bulk listing exactly, and a superseded stream must stop early.
use std::fs;
use std::path::{Path, PathBuf};

use crate::view::{self, Column, ColumnSort};
use crate::{
    Entry, FIRST_BATCH, ListOutcome, SortBy, Tab, fill_entry_facts_cancellable, list_directory,
    list_directory_streamed, list_with_cap, sort_listing,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "flamewm-listing-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Mixed folders, hidden files, case variants and sizes so every sort key is exercised.
fn populate(dir: &Path, files: usize) {
    fs::create_dir_all(dir.join("Folder-B")).unwrap();
    fs::create_dir_all(dir.join("folder-a")).unwrap();
    fs::write(dir.join(".hidden"), b"h").unwrap();
    for index in 0..files {
        let name = if index % 3 == 0 {
            format!("File-{index:05}.TXT")
        } else {
            format!("file-{index:05}.log")
        };
        fs::write(dir.join(name), vec![b'x'; (index * 37) % 911]).unwrap();
    }
}

fn paths(entries: &[Entry]) -> Vec<PathBuf> {
    entries.iter().map(|e| e.path.clone()).collect()
}

#[test]
fn streamed_batches_sort_to_the_bulk_listing_order() {
    let scratch = Scratch::new("equiv");
    populate(scratch.path(), 3_000);
    for sort in [SortBy::Name, SortBy::Size, SortBy::Modified] {
        for show_hidden in [false, true] {
            let bulk = list_directory(scratch.path(), show_hidden, sort).unwrap();
            let mut streamed = Vec::new();
            let mut sizes = Vec::new();
            let finished = list_directory_streamed(scratch.path(), show_hidden, |batch| {
                sizes.push(batch.len());
                streamed.extend(batch);
                true
            })
            .unwrap();
            assert!(finished);
            assert_eq!(sizes.iter().sum::<usize>(), bulk.len());
            assert_eq!(
                sizes[0], FIRST_BATCH,
                "first rows must come from a small first batch"
            );
            // The streamed rows carry only readdir facts; the fill completes them before the equality check.
            fill_entry_facts_cancellable(&mut streamed, || 0..0, |_| true, || false);
            sort_listing(&mut streamed, sort);
            assert_eq!(
                paths(&streamed),
                paths(&bulk),
                "sort={sort:?} hidden={show_hidden}"
            );
            assert_eq!(streamed, bulk, "sort={sort:?} hidden={show_hidden}");
        }
    }
}

#[test]
fn small_directory_is_one_batch_and_empty_directory_emits_nothing() {
    let scratch = Scratch::new("small");
    populate(scratch.path(), 5);
    let mut calls = 0;
    list_directory_streamed(scratch.path(), false, |batch| {
        calls += 1;
        assert_eq!(batch.len(), 7);
        true
    })
    .unwrap();
    assert_eq!(calls, 1);

    let empty = Scratch::new("empty");
    let mut emitted = 0;
    assert!(
        list_directory_streamed(empty.path(), false, |_| {
            emitted += 1;
            true
        })
        .unwrap()
    );
    assert_eq!(emitted, 0);
}

#[test]
fn capped_listing_reports_truncation_only_past_the_cap() {
    let scratch = Scratch::new("capped");
    for index in 0..5 {
        fs::write(scratch.path().join(format!("f{index}")), b"x").unwrap();
    }
    let mut rows = 0;
    let outcome = list_with_cap(
        scratch.path(),
        true,
        3,
        |batch| {
            rows += batch.len();
            true
        },
        || false,
    )
    .unwrap();
    assert_eq!(
        outcome,
        ListOutcome {
            completed: true,
            truncated: true
        }
    );
    assert_eq!(rows, 3, "only the cap's rows are emitted");

    // A folder of exactly `cap` rows is complete, not truncated.
    let exact = Scratch::new("capped-exact");
    for index in 0..3 {
        fs::write(exact.path().join(format!("f{index}")), b"x").unwrap();
    }
    let outcome = list_with_cap(exact.path(), true, 3, |_| true, || false).unwrap();
    assert!(outcome.completed && !outcome.truncated);
}

#[test]
fn superseded_stream_stops_at_the_next_batch() {
    let scratch = Scratch::new("cancel");
    populate(scratch.path(), 3_000);
    let mut calls = 0;
    let finished = list_directory_streamed(scratch.path(), true, |_| {
        calls += 1;
        false
    })
    .unwrap();
    assert!(!finished, "a stopped stream reports it did not finish");
    assert_eq!(calls, 1, "no batch is read after the stop request");
}

/// Counts the stats a fill performs: the streamed listing itself must stat nothing, so only the
/// rows the fill visits pay one `symlink_metadata` each.
#[test]
fn streamed_rows_are_typed_from_readdir_and_completed_by_the_fill() {
    let scratch = Scratch::new("typed");
    populate(scratch.path(), 40);
    let mut rows = Vec::new();
    list_directory_streamed(scratch.path(), true, |batch| {
        rows.extend(batch);
        true
    })
    .unwrap();
    assert_eq!(
        rows.len(),
        2 + 1 + 40,
        "two folders, one hidden file, forty files"
    );
    assert!(
        rows.iter()
            .all(|e| e.facts_pending && e.size == 0 && e.modified.is_none())
    );
    let folders: Vec<&str> = rows
        .iter()
        .filter(|e| e.directory)
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(folders.len(), 2, "folders come from d_type: {folders:?}");

    let mut filled = 0usize;
    let finished = fill_entry_facts_cancellable(
        &mut rows,
        || 0..0,
        |batch| {
            filled += batch.len();
            true
        },
        || false,
    );
    assert!(finished);
    assert_eq!(
        filled,
        rows.len(),
        "every pending row is filled exactly once"
    );
    assert!(rows.iter().all(|e| !e.facts_pending));
    let probe = rows.iter().find(|e| e.name == "file-00001.log").unwrap();
    assert_eq!(probe.size, 37, "size comes from the fill's stat");
    assert!(probe.modified.is_some());

    let mut again = 0usize;
    assert!(fill_entry_facts_cancellable(
        &mut rows,
        || 0..0,
        |batch| {
            again += batch.len();
            true
        },
        || false
    ));
    assert_eq!(again, 0, "a completed listing does no further stats");
}

#[test]
fn visible_rows_are_filled_before_the_rest_of_the_folder() {
    let scratch = Scratch::new("visible");
    populate(scratch.path(), 1_000);
    let mut rows = Vec::new();
    list_directory_streamed(scratch.path(), true, |batch| {
        rows.extend(batch);
        true
    })
    .unwrap();
    let total = rows.len();
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let finished = fill_entry_facts_cancellable(
        &mut rows,
        || 900..910,
        |batch| {
            batches.push(batch.iter().map(|(index, _)| *index).collect());
            true
        },
        || false,
    );
    assert!(finished);
    assert_eq!(
        batches[0][..10],
        (900..910).collect::<Vec<usize>>()[..],
        "window leads the first batch"
    );
    assert_eq!(batches[0][10], 0, "then the rest in listing order");
    let filled: usize = batches.iter().map(Vec::len).sum();
    assert_eq!(filled, total, "each row is statted exactly once");
    assert!(batches.iter().all(|b| b.len() <= crate::FACTS_BATCH));
}

#[test]
fn a_superseded_fill_stops_before_its_first_stat() {
    let scratch = Scratch::new("fillcancel");
    populate(scratch.path(), 200);
    let mut rows = Vec::new();
    list_directory_streamed(scratch.path(), true, |batch| {
        rows.extend(batch);
        true
    })
    .unwrap();
    let mut emitted = 0usize;
    let finished = fill_entry_facts_cancellable(
        &mut rows,
        || 0..0,
        |_| {
            emitted += 1;
            true
        },
        || true,
    );
    assert!(!finished, "a cancelled fill reports it did not finish");
    assert_eq!(emitted, 0, "no batch is filled after the stop request");
    assert!(rows.iter().all(|e| e.facts_pending));
}

#[test]
fn applied_facts_land_by_index_or_by_path() {
    let scratch = Scratch::new("apply");
    populate(scratch.path(), 6);
    let mut rows = Vec::new();
    list_directory_streamed(scratch.path(), true, |batch| {
        rows.extend(batch);
        true
    })
    .unwrap();
    let mut tab = Tab::new(scratch.path().to_path_buf());
    tab.set_entries(rows.clone());
    let mut filled = rows.clone();
    fill_entry_facts_cancellable(&mut filled, || 0..0, |_| true, || false);
    // Row 0's fact arrives under index 2 (the row moved): it must still land on its own path.
    let moved = filled[0].clone();
    tab.apply_facts(vec![(2, moved.clone()), (1, filled[1].clone())]);
    assert_eq!(tab.entries[0].path, moved.path);
    assert!(!tab.entries[0].facts_pending);
    assert!(!tab.entries[1].facts_pending);
    assert!(tab.entries[2].facts_pending, "row 2 was not in the batch");
}

#[test]
fn ui_sort_check_agrees_with_sort_entries() {
    let scratch = Scratch::new("check");
    populate(scratch.path(), 400);
    let mut entries = list_directory(scratch.path(), true, SortBy::Name).unwrap();
    let by_name = ColumnSort {
        column: Column::Name,
        descending: false,
    };
    let by_size = ColumnSort {
        column: Column::Size,
        descending: false,
    };
    assert!(
        view::is_sorted_by(&entries, by_name),
        "worker order is the default column order"
    );
    view::sort_entries(&mut entries, by_size);
    assert!(view::is_sorted_by(&entries, by_size));
}

#[test]
fn sort_listing_uses_the_window_order_for_every_column() {
    use std::time::{Duration, SystemTime};
    let row = |name: &str, size: u64, secs: u64, directory: bool| {
        Entry::new(
            PathBuf::from(name),
            name.to_string(),
            directory,
            false,
            size,
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
        )
    };
    let rows = vec![
        row("b", 5, 30, false),
        row("a", 9, 10, false),
        row("dir", 0, 20, true),
        row("c", 1, 20, false),
    ];
    for (sort, column) in [
        (SortBy::Name, Column::Name),
        (SortBy::Size, Column::Size),
        (SortBy::Modified, Column::Modified),
    ] {
        let mut helper = rows.clone();
        sort_listing(&mut helper, sort);
        let mut window = rows.clone();
        view::sort_entries(
            &mut window,
            ColumnSort {
                column,
                descending: false,
            },
        );
        assert_eq!(helper, window, "{sort:?} must match the window order");
    }
    let mut modified = rows;
    sort_listing(&mut modified, SortBy::Modified);
    let names: Vec<&str> = modified.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(
        names,
        ["dir", "a", "c", "b"],
        "folders first, then oldest first"
    );
}

#[test]
fn a_symlink_row_shows_the_size_of_its_target() {
    let scratch = Scratch::new("link-facts");
    let target = scratch.path().join("payload.bin");
    fs::write(&target, vec![0_u8; 1234]).unwrap();
    std::os::unix::fs::symlink(&target, scratch.path().join("payload-link")).unwrap();
    let rows = list_directory(scratch.path(), false, SortBy::Name).unwrap();
    let link = rows
        .iter()
        .find(|entry| entry.name == "payload-link")
        .expect("the link is listed");
    assert!(link.symlink);
    assert!(!link.directory);
    // A link's own length is the length of its target path, not the 1234 bytes it opens.
    assert_eq!(link.size, 1234);
}
