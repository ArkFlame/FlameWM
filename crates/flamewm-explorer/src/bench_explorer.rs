//! Hot paths of a large folder: sort, filter, selection, scroll projection, type detection,
//! listing, stat strategy and size scanning. All file IO stays inside a private temp directory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::hash::{BuildHasherDefault, Hasher};
use std::hint::black_box;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, CWD, Mode, OFlags, openat, statat};

use crate::view::{self, Column, ColumnSort};
use crate::{Entry, Tab};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [1_000, 100_000];
const FS_SCALES: [usize; 2] = [1_000, 20_000];
const EXTENSIONS: [&str; 8] = ["png", "jpg", "txt", "pdf", "rs", "mp4", "tar.gz", "desktop"];

/// Deterministic listing in readdir-like (shuffled) order, one row in sixteen a folder.
fn listing(n: usize) -> Vec<Entry> {
    (0..n)
        .map(|i| {
            let mixed = (i.wrapping_mul(2_654_435_761)) % n.max(1);
            let directory = mixed % 16 == 0;
            let name = if directory {
                format!("Folder {mixed}")
            } else {
                format!(
                    "IMG_{mixed:05}-holiday photo {}.{}",
                    mixed % 7,
                    EXTENSIONS[mixed % EXTENSIONS.len()]
                )
            };
            Entry::new(
                PathBuf::from("/home/user/Pictures/camera").join(&name),
                name,
                directory,
                false,
                (mixed as u64).wrapping_mul(7_919) % 1_000_003,
                Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + mixed as u64 * 61)),
            )
        })
        .collect()
}

fn by_name() -> ColumnSort {
    ColumnSort::default()
}

/// Natural-order key: digit runs become `0`, their length, then the digits.
fn natural_key(name: &str) -> Vec<u8> {
    let bytes = name.as_bytes();
    let mut key = Vec::with_capacity(bytes.len() + 8);
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_digit() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            let digits = &bytes[start..at];
            let zeros = digits.iter().take_while(|&&b| b == b'0').count();
            key.push(b'0');
            key.extend_from_slice(&((digits.len() - zeros) as u32).to_be_bytes());
            key.extend_from_slice(&digits[zeros..]);
        } else {
            key.push(bytes[at].to_ascii_lowercase());
            at += 1;
        }
    }
    key
}

/// Sorts row indexes, then moves each row once.
fn index_sort(entries: Vec<Entry>, sort: ColumnSort) -> Vec<Entry> {
    let mut order: Vec<u32> = (0..entries.len() as u32).collect();
    order.sort_by(|&a, &b| view::column_order(&entries[a as usize], &entries[b as usize], sort));
    let mut slots: Vec<Option<Entry>> = entries.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|at| slots[at as usize].take())
        .collect()
}

/// Sorts eight chunks on threads; the final stable sort only merges the runs.
fn threaded_sort(entries: &mut [Entry], sort: ColumnSort) {
    let chunk = entries.len().div_ceil(8).max(1);
    thread::scope(|scope| {
        for part in entries.chunks_mut(chunk) {
            scope.spawn(move || view::sort_entries(part, sort));
        }
    });
    view::sort_entries(entries, sort);
}

#[test]
#[ignore = "benchmark"]
fn bench_sort_name() {
    for n in SCALES {
        let base = listing(n);
        let run = |variant: &str, sorter: &dyn Fn(Vec<Entry>) -> Vec<Entry>| {
            harness::bench("sort_name", variant, n, || {
                black_box(sorter(black_box(base.clone())));
            });
        };
        run("clone_only", &|v| v);
        run("current", &|mut v| {
            view::sort_entries(&mut v, by_name());
            v
        });
        run("unstable", &|mut v| {
            v.sort_unstable_by(|a, b| view::column_order(a, b, by_name()));
            v
        });
        run("cached_natural_key", &|mut v| {
            v.sort_by_cached_key(|e| (!e.directory, natural_key(&e.name), e.name.clone()));
            v
        });
        run("index_sort", &|v| index_sort(v, by_name()));
        run("threads8", &|mut v| {
            threaded_sort(&mut v, by_name());
            v
        });
        let mut sorted = base.clone();
        view::sort_entries(&mut sorted, by_name());
        harness::bench("sort_name_already_sorted", "is_sorted_check", n, || {
            black_box(view::is_sorted_by(black_box(&sorted), by_name()));
        });
        harness::bench("sort_name_already_sorted", "clone_and_resort", n, || {
            let mut v = black_box(sorted.clone());
            view::sort_entries(&mut v, by_name());
            black_box(v);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_sort_columns() {
    for n in SCALES {
        let base = listing(n);
        for (area, column) in [("sort_size", Column::Size), ("sort_type", Column::Type)] {
            let sort = ColumnSort {
                column,
                descending: false,
            };
            harness::bench(area, "current", n, || {
                let mut v = black_box(base.clone());
                view::sort_entries(&mut v, sort);
                black_box(v);
            });
            harness::bench(area, "unstable", n, || {
                let mut v = black_box(base.clone());
                v.sort_unstable_by(|a, b| view::column_order(a, b, sort));
                black_box(v);
            });
            harness::bench(area, "index_sort", n, || {
                black_box(index_sort(black_box(base.clone()), sort));
            });
            harness::bench(area, "threads8", n, || {
                let mut v = black_box(base.clone());
                threaded_sort(&mut v, sort);
                black_box(v);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_filter() {
    for n in SCALES {
        let entries = listing(n);
        let folded: Vec<String> = entries.iter().map(|e| e.name.to_lowercase()).collect();
        for (area, query) in [("filter_hit", "holiday photo 3"), ("filter_miss", "zzz")] {
            harness::bench(area, "current", n, || {
                let hits = entries
                    .iter()
                    .filter(|e| crate::contains_lower(&e.name, black_box(query)))
                    .count();
                black_box(hits);
            });
            harness::bench(area, "lowercase_each_name", n, || {
                let hits = entries
                    .iter()
                    .filter(|e| e.name.to_lowercase().contains(black_box(query)))
                    .count();
                black_box(hits);
            });
            harness::bench(area, "search_first_byte_scan", n, || {
                let hits = entries
                    .iter()
                    .filter(|e| crate::search::name_matches(&e.name, black_box(query)))
                    .count();
                black_box(hits);
            });
            harness::bench(area, "prefolded_names", n, || {
                let hits = folded
                    .iter()
                    .filter(|name| name.contains(black_box(query)))
                    .count();
                black_box(hits);
            });
            harness::bench(area, "threads8", n, || {
                let chunk = entries.len().div_ceil(8).max(1);
                let hits: usize = thread::scope(|scope| {
                    let workers: Vec<_> = entries
                        .chunks(chunk)
                        .map(|part| {
                            scope.spawn(move || {
                                part.iter()
                                    .filter(|e| crate::contains_lower(&e.name, query))
                                    .count()
                            })
                        })
                        .collect();
                    workers.into_iter().filter_map(|w| w.join().ok()).sum()
                });
                black_box(hits);
            });
        }
    }
}

/// The matcher before the ASCII path: one `Vec<char>` per name.
fn wildcard_alloc(pattern: &[char], name: &str) -> bool {
    let name: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let (mut p, mut n) = (0usize, 0usize);
    let (mut star, mut mark): (Option<usize>, usize) = (None, 0);
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = n;
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[test]
#[ignore = "benchmark"]
fn bench_wildcard_and_typeahead() {
    for n in SCALES {
        let entries = listing(n);
        let pattern = view::fold_wildcard("img_*photo ?.PNG");
        harness::bench("select_wildcard", "current", n, || {
            let hits = entries
                .iter()
                .filter(|e| view::wildcard_matches(black_box(&pattern), &e.name))
                .count();
            black_box(hits);
        });
        harness::bench("select_wildcard", "old_vec_per_name", n, || {
            let hits = entries
                .iter()
                .filter(|e| wildcard_alloc(black_box(&pattern), &e.name))
                .count();
            black_box(hits);
        });
        // Worst keystroke: nothing matches, so every name is visited.
        harness::bench("typeahead_miss", "current", n, || {
            black_box(view::typeahead_match_entries(
                &entries,
                black_box("zz"),
                n / 2,
            ));
        });
        harness::bench("typeahead_miss", "lowercase_each_name", n, || {
            black_box(
                entries
                    .iter()
                    .position(|e| e.name.to_lowercase().starts_with(black_box("zz"))),
            );
        });
        let mut firsts: Vec<(String, usize)> = entries
            .iter()
            .enumerate()
            .map(|(row, e)| (e.name.to_lowercase(), row))
            .collect();
        firsts.sort_unstable();
        harness::bench(
            "typeahead_miss",
            "sorted_prefolded_binary_search",
            n,
            || {
                let at = firsts.partition_point(|(name, _)| name.as_str() < black_box("zz"));
                black_box(firsts.get(at).filter(|(name, _)| name.starts_with("zz")));
            },
        );
    }
}

#[derive(Default)]
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_path_index() {
    for n in SCALES {
        let entries = listing(n);
        let wanted = entries[n / 2].path.clone();
        harness::bench("path_index_build", "current_pathbuf_keys", n, || {
            let mut rows = HashMap::with_capacity(entries.len());
            for (row, entry) in entries.iter().enumerate() {
                rows.entry(entry.path.clone()).or_insert(row);
            }
            black_box(rows.get(&wanted));
        });
        harness::bench("path_index_build", "borrowed_path_keys", n, || {
            let rows: HashMap<&Path, usize> = entries
                .iter()
                .enumerate()
                .map(|(row, e)| (e.path.as_path(), row))
                .collect();
            black_box(rows.get(wanted.as_path()));
        });
        harness::bench("path_index_build", "os_bytes_keys", n, || {
            let rows: HashMap<&[u8], usize> = entries
                .iter()
                .enumerate()
                .map(|(row, e)| (e.path.as_os_str().as_bytes(), row))
                .collect();
            black_box(rows.get(wanted.as_os_str().as_bytes()));
        });
        harness::bench("path_index_build", "os_bytes_fnv", n, || {
            let rows: HashMap<&[u8], usize, BuildHasherDefault<Fnv>> = entries
                .iter()
                .enumerate()
                .map(|(row, e)| (e.path.as_os_str().as_bytes(), row))
                .collect();
            black_box(rows.get(wanted.as_os_str().as_bytes()));
        });
        harness::bench("path_index_build", "file_name_keys", n, || {
            let rows: HashMap<&str, usize> = entries
                .iter()
                .enumerate()
                .map(|(row, e)| (e.name.as_str(), row))
                .collect();
            black_box(rows.get(entries[n / 2].name.as_str()));
        });
        harness::bench("path_index_build", "btree_os_bytes", n, || {
            let rows: BTreeMap<&[u8], usize> = entries
                .iter()
                .enumerate()
                .map(|(row, e)| (e.path.as_os_str().as_bytes(), row))
                .collect();
            black_box(rows.get(wanted.as_os_str().as_bytes()));
        });
        harness::bench("path_lookup_once", "linear_scan", n, || {
            black_box(
                entries
                    .iter()
                    .position(|e| e.path == black_box(&wanted).as_path()),
            );
        });
        harness::bench("path_lookup_once", "linear_scan_bytes", n, || {
            let bytes = black_box(&wanted).as_os_str().as_bytes();
            black_box(
                entries
                    .iter()
                    .position(|e| e.path.as_os_str().as_bytes() == bytes),
            );
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_selection() {
    for n in SCALES {
        let entries = listing(n);
        let all: HashSet<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        let mut tab = Tab::new(PathBuf::from("/home/user/Pictures/camera"));
        tab.set_entries(entries.clone());
        harness::bench("select_all", "current", n, || {
            tab.select_all_filtered();
            black_box(tab.selected_paths.len());
        });
        harness::bench("select_all", "direct_hashset", n, || {
            let set: HashSet<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
            black_box(set.len());
        });
        // Each call flips between everything and nothing selected, so a pair averages both.
        tab.clear_selection();
        harness::bench("invert_selection", "current_x2", n, || {
            tab.invert_selection_filtered();
            tab.invert_selection_filtered();
            black_box(tab.selected_paths.len());
        });
        let mut set = HashSet::new();
        harness::bench("invert_selection", "old_clone_insert_x2", n, || {
            for _ in 0..2 {
                for entry in &entries {
                    if !set.insert(entry.path.clone()) {
                        set.remove(&entry.path);
                    }
                }
            }
            black_box(set.len());
        });
        harness::bench("ordered_selection", "current", n, || {
            tab.selected_paths.clone_from(&all);
            black_box(tab.ordered_selection());
        });
        harness::bench("ordered_selection", "old_stable_sort", n, || {
            let mut paths: Vec<PathBuf> = all.iter().cloned().collect();
            paths.sort();
            black_box(paths);
        });
        harness::bench("ordered_selection", "os_bytes_sort", n, || {
            let mut paths: Vec<PathBuf> = all.iter().cloned().collect();
            paths.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
            black_box(paths);
        });
        harness::bench("ordered_selection", "listing_order_walk", n, || {
            let paths: Vec<PathBuf> = entries
                .iter()
                .filter(|e| all.contains(&e.path))
                .map(|e| e.path.clone())
                .collect();
            black_box(paths);
        });
        harness::bench("rubber_band_update", "current", n, || {
            tab.band_begin(false);
            tab.band_update(Some((0, 20)), 40);
            tab.band_update(Some((0, 21)), 40);
            tab.band_release(Some((0, 21)), 40);
            black_box(tab.selected_paths.len());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_scroll_projection() {
    for n in SCALES {
        let entries = listing(n);
        let mut tab = Tab::new(PathBuf::from("/home/user/Pictures/camera"));
        tab.set_entries(entries.clone());
        tab.scroll = n / 2;
        harness::bench("scroll_window", "current", n, || {
            black_box(tab.visible_window(black_box(40)));
        });
        tab.search = "photo 3".to_owned();
        tab.scroll = n / 14;
        harness::bench("scroll_window_filtered", "current_cached_index", n, || {
            black_box(tab.visible_window(black_box(40)));
        });
        harness::bench("scroll_window_filtered", "refilter_each_frame", n, || {
            let rows: Vec<&Entry> = entries
                .iter()
                .filter(|e| crate::contains_lower(&e.name, "photo 3"))
                .skip(n / 14)
                .take(40)
                .collect();
            black_box(rows);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_type_detection() {
    for n in SCALES {
        let entries = listing(n);
        harness::bench("row_icon_family", "current", n, || {
            for entry in &entries {
                black_box(view::file_icon(entry));
            }
        });
        harness::bench("thumb_format", "current", n, || {
            for entry in &entries {
                black_box(crate::thumbs::thumb_format(&entry.path));
            }
        });
        harness::bench("thumb_format", "lowercase_match", n, || {
            for entry in &entries {
                let ext = entry
                    .path
                    .extension()
                    .and_then(OsStr::to_str)
                    .map(str::to_ascii_lowercase);
                black_box(matches!(
                    ext.as_deref(),
                    Some(
                        "svg" | "ico" | "cur" | "desktop" | "png" | "jpg" | "jpeg" | "gif" | "webp"
                    )
                ));
            }
        });
        harness::bench("thumb_format", "name_rsplit", n, || {
            for entry in &entries {
                let ext = entry.name.rsplit_once('.').map(|(_, ext)| ext);
                black_box(ext.is_some_and(|ext| {
                    [
                        "svg", "ico", "cur", "desktop", "png", "jpg", "jpeg", "gif", "webp",
                    ]
                    .iter()
                    .any(|known| ext.eq_ignore_ascii_case(known))
                }));
            }
        });
        harness::bench("kind_column", "current_visible_40", n, || {
            for entry in entries.iter().take(40) {
                black_box(view::kind_name(entry));
            }
        });
        harness::bench("modified_column", "current_visible_40", n, || {
            for entry in entries.iter().take(40) {
                black_box(entry.modified_label());
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_search_ranking() {
    for n in SCALES {
        let entries = listing(n);
        harness::bench("search_rank_sort", "current_cached_key", n, || {
            let mut rows: Vec<&Entry> = entries.iter().collect();
            rows.sort_by_cached_key(|e| crate::search::result_order("photo", &e.name));
            black_box(rows);
        });
        harness::bench("search_rank_sort", "uncached_key", n, || {
            let mut rows: Vec<&Entry> = entries.iter().collect();
            rows.sort_by_key(|e| crate::search::result_order("photo", &e.name));
            black_box(rows);
        });
        harness::bench("search_rank_sort", "compare_without_fold_copy", n, || {
            let mut rows: Vec<(u8, usize, &str)> = entries
                .iter()
                .map(|e| {
                    (
                        crate::search::rank_match("photo", &e.name).unwrap_or(u8::MAX),
                        e.name.len(),
                        e.name.as_str(),
                    )
                })
                .collect();
            rows.sort_unstable_by(|a, b| {
                (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| {
                    a.2.bytes()
                        .map(|c| c.to_ascii_lowercase())
                        .cmp(b.2.bytes().map(|c| c.to_ascii_lowercase()))
                })
            });
            black_box(rows);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_live_refresh() {
    for n in SCALES {
        let mut sorted = listing(n);
        view::sort_entries(&mut sorted, by_name());
        let mut tab = Tab::new(PathBuf::from("/home/user/Pictures/camera"));
        tab.set_entries(sorted.clone());
        tab.sort_entries(by_name());
        harness::bench("refresh_unchanged", "current_merge_with_clone", n, || {
            black_box(tab.apply_refresh(sorted.clone(), by_name()));
        });
        harness::bench("refresh_unchanged", "replace_listing", n, || {
            tab.set_entries(sorted.clone());
            black_box(tab.entries.len());
        });
        harness::bench("refresh_unchanged", "equality_check_with_clone", n, || {
            black_box(sorted.clone() == tab.entries);
        });
    }
}

/// A private directory of `n` small files, removed on drop.
struct Fixture(PathBuf);

impl Fixture {
    fn new(tag: &str, n: usize) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flamewm-bench-explorer-{tag}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("fixture root");
        for i in 0..n {
            if i % 100 == 0 {
                fs::create_dir(root.join(format!("dir{i}"))).expect("fixture dir");
            } else {
                fs::write(root.join(format!("file{i}.txt")), b"x").expect("fixture file");
            }
        }
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_listing_and_stat() {
    for n in FS_SCALES {
        let fixture = Fixture::new("list", n);
        let dir = fixture.0.as_path();
        harness::bench("open_folder", "current_streamed_names", n, || {
            let mut rows = 0;
            let _ = crate::list_directory_streamed(dir, false, |batch| {
                rows += batch.len();
                true
            });
            black_box(rows);
        });
        harness::bench("open_folder", "current_full_with_facts", n, || {
            black_box(crate::list_directory(dir, false, crate::SortBy::Name).ok());
        });
        harness::bench("open_folder", "readdir_only", n, || {
            black_box(fs::read_dir(dir).map(Iterator::count).ok());
        });
        harness::bench("open_folder", "readdir_with_metadata", n, || {
            let total: u64 = fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum();
            black_box(total);
        });

        let mut rows = Vec::new();
        let _ = crate::list_directory_streamed(dir, false, |batch| {
            rows.extend(batch);
            true
        });
        harness::bench("stat_fill", "current_lstat_full_path", n, || {
            let mut entries = rows.clone();
            crate::fill_entry_facts_in_place(&mut entries, || 0..0, || false);
            black_box(entries);
        });
        harness::bench("stat_fill", "clone_only", n, || {
            black_box(rows.clone());
        });
        harness::bench("stat_fill", "statat_dirfd", n, || {
            let fd = openat(
                CWD,
                dir,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .expect("open fixture");
            let total: i64 = rows
                .iter()
                .filter_map(|e| e.path.file_name())
                .filter_map(|name| statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW).ok())
                .map(|stat| stat.st_size)
                .sum();
            black_box(total);
        });
        for threads in [2, 4, 8] {
            harness::bench("stat_fill", &format!("lstat_threads{threads}"), n, || {
                let mut entries = rows.clone();
                let chunk = entries.len().div_ceil(threads).max(1);
                thread::scope(|scope| {
                    for part in entries.chunks_mut(chunk) {
                        scope.spawn(move || {
                            crate::fill_entry_facts_in_place(part, || 0..0, || false);
                        });
                    }
                });
                black_box(entries);
            });
        }
    }
}

fn size_recursive(dir: &Path) -> u64 {
    let mut total = 0;
    for child in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = child.metadata() else {
            continue;
        };
        total += meta.len();
        if meta.is_dir() {
            total += size_recursive(&child.path());
        }
    }
    total
}

fn size_path_stack(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for child in fs::read_dir(next).into_iter().flatten().flatten() {
            let path = child.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            total += meta.len();
            if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    total
}

#[test]
#[ignore = "benchmark"]
fn bench_size_scan() {
    for n in FS_SCALES {
        let fixture = Fixture::new("size", n);
        // Spread a second level so the walk has folders to descend into.
        for i in (0..n).step_by(100) {
            for j in 0..10 {
                let path = fixture.0.join(format!("dir{i}/nested{j}"));
                fs::write(path, b"x").expect("nested file");
            }
        }
        let dir = fixture.0.as_path();
        let gate = crate::scan_gate::ScanGate::new(false);
        harness::bench("folder_size", "current", n, || {
            black_box(crate::properties::recursive_size(dir, &gate).ok());
        });
        harness::bench("folder_size", "recursive_fn", n, || {
            black_box(size_recursive(dir));
        });
        harness::bench("folder_size", "path_stack_lstat", n, || {
            black_box(size_path_stack(dir));
        });
        harness::bench("folder_size", "threads_per_top_folder", n, || {
            let children: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
            let chunk = children.len().div_ceil(8).max(1);
            let total: u64 = thread::scope(|scope| {
                let workers: Vec<_> = children
                    .chunks(chunk)
                    .map(|part| {
                        scope.spawn(move || {
                            part.iter()
                                .map(|child| {
                                    child.metadata().map_or(0, |meta| {
                                        if meta.is_dir() {
                                            meta.len() + size_recursive(&child.path())
                                        } else {
                                            meta.len()
                                        }
                                    })
                                })
                                .sum::<u64>()
                        })
                    })
                    .collect();
                workers.into_iter().filter_map(|w| w.join().ok()).sum()
            });
            black_box(total);
        });
    }
}
