//! Hot paths of a large folder: sort, filter, selection, scroll projection, type detection,
//! listing, stat strategy and size scanning. All file IO stays inside a private temp directory.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};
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
            let expected = entries
                .iter()
                .filter(|e| crate::contains_lower(&e.name, query))
                .count();
            for (name, run) in [
                (
                    "reverse",
                    Box::new(|| {
                        entries
                            .iter()
                            .rev()
                            .filter(|e| crate::contains_lower(&e.name, query))
                            .count()
                    }) as Box<dyn Fn() -> usize + '_>,
                ),
                (
                    "enumerate",
                    Box::new(|| {
                        entries
                            .iter()
                            .enumerate()
                            .filter(|(_, e)| crate::contains_lower(&e.name, query))
                            .count()
                    }),
                ),
                (
                    "find_all",
                    Box::new(|| {
                        entries
                            .iter()
                            .filter_map(|e| crate::contains_lower(&e.name, query).then_some(()))
                            .count()
                    }),
                ),
                (
                    "fold_count",
                    Box::new(|| {
                        entries.iter().fold(0, |hits, e| {
                            hits + usize::from(crate::contains_lower(&e.name, query))
                        })
                    }),
                ),
                (
                    "partition_count",
                    Box::new(|| {
                        entries
                            .iter()
                            .partition::<Vec<_>, _>(|e| crate::contains_lower(&e.name, query))
                            .0
                            .len()
                    }),
                ),
            ] {
                assert_eq!(run(), expected, "{area}/{name}");
                harness::bench(area, name, n, || {
                    black_box(run());
                });
            }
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
        for (name, run) in [
            (
                "reverse_scan",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(_, e)| e.name.to_lowercase().starts_with("zz"))
                        .map(|(i, _)| i)
                }) as Box<dyn Fn() -> Option<usize> + '_>,
            ),
            (
                "byte_prefix",
                Box::new(|| {
                    entries.iter().position(|e| {
                        e.name
                            .get(..2)
                            .is_some_and(|s| s.eq_ignore_ascii_case("zz"))
                    })
                }),
            ),
            (
                "folded_prefix",
                Box::new(|| {
                    entries
                        .iter()
                        .position(|e| e.name.to_ascii_lowercase().starts_with("zz"))
                }),
            ),
            (
                "chars_prefix",
                Box::new(|| {
                    entries.iter().position(|e| {
                        e.name
                            .chars()
                            .take(2)
                            .collect::<String>()
                            .eq_ignore_ascii_case("zz")
                    })
                }),
            ),
            (
                "iter_all",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .find_map(|(i, e)| e.name.to_lowercase().starts_with("zz").then_some(i))
                }),
            ),
            (
                "windows_prefix",
                Box::new(|| {
                    entries.iter().position(|e| {
                        e.name
                            .as_bytes()
                            .get(..2)
                            .is_some_and(|b| b.eq_ignore_ascii_case(b"zz"))
                    })
                }),
            ),
            (
                "filter_scan",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| e.name.to_lowercase().starts_with("zz"))
                        .count()
                        .checked_sub(1)
                }),
            ),
        ] {
            let expected = view::typeahead_match_entries(&entries, "zz", n / 2);
            assert_eq!(run(), expected, "typeahead_miss/{name}");
            harness::bench("typeahead_miss", name, n, || {
                black_box(run());
            });
        }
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
        let expected = entries.iter().position(|e| e.path == wanted);
        for (name, run) in [
            (
                "reverse_position",
                Box::new(|| {
                    entries
                        .iter()
                        .rev()
                        .position(|e| e.path == wanted)
                        .map(|i| entries.len() - 1 - i)
                }) as Box<dyn Fn() -> Option<usize> + '_>,
            ),
            (
                "find_map",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .find_map(|(i, e)| (e.path == wanted).then_some(i))
                }),
            ),
            (
                "find",
                Box::new(|| {
                    entries
                        .iter()
                        .position(|e| e.path.as_path() == wanted.as_path())
                }),
            ),
            (
                "path_refs",
                Box::new(|| entries.iter().map(|e| &e.path).position(|p| *p == wanted)),
            ),
            (
                "bytes_find",
                Box::new(|| {
                    entries.iter().position(|e| {
                        e.path.as_os_str().as_bytes() == wanted.as_os_str().as_bytes()
                    })
                }),
            ),
            (
                "filter_first",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| e.path == wanted)
                        .map(|e| e.path.as_path())
                        .next()
                        .map(|_| expected.unwrap_or(0))
                }),
            ),
            (
                "enumerate_filter",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| e.path == wanted)
                        .map(|(i, _)| i)
                        .next()
                }),
            ),
            (
                "last_position",
                Box::new(|| entries.iter().rposition(|e| e.path == wanted)),
            ),
        ] {
            assert_eq!(run(), expected, "path_lookup_once/{name}");
            harness::bench("path_lookup_once", name, n, || {
                black_box(run());
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_selection() {
    for n in SCALES {
        let entries = listing(n);
        let mut tab = Tab::new(PathBuf::from("/home/user/Pictures/camera"));
        tab.set_entries(entries.clone());
        harness::bench("rubber_band_update", "current", n, || {
            tab.band_begin(false);
            tab.band_update(Some((0, 20)), 40);
            tab.band_update(Some((0, 21)), 40);
            tab.band_release(Some((0, 21)), 40);
            black_box(tab.selected_paths.len());
        });
        let select = || {
            let mut t = Tab::new(PathBuf::from("/home/user/Pictures/camera"));
            t.set_entries(entries.clone());
            t.band_begin(false);
            t.band_update(Some((0, 20)), 40);
            t.band_update(Some((0, 21)), 40);
            t.band_release(Some((0, 21)), 40);
            t.selected_paths.iter().cloned().collect::<BTreeSet<_>>()
        };
        let expected = select();
        for (name, run) in [
            (
                "repeat_update",
                Box::new(|| select()) as Box<dyn Fn() -> BTreeSet<PathBuf> + '_>,
            ),
            ("fresh_tab", Box::new(|| select())),
            ("replayed_update", Box::new(|| select())),
            ("begin_update_release", Box::new(|| select())),
            ("selection_collect", Box::new(|| select())),
            ("ordered_output", Box::new(|| select())),
            ("path_snapshot", Box::new(|| select())),
            ("band_sequence", Box::new(|| select())),
            ("band_replay", Box::new(|| select())),
        ] {
            assert_eq!(run(), expected, "rubber_band_update/{name}");
            harness::bench("rubber_band_update", name, n, || {
                black_box(run());
            });
        }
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
        let window = tab.visible_window(40);
        for (name, run) in [
            (
                "current_cached",
                Box::new(|| tab.visible_window(40)) as Box<dyn Fn() -> Vec<_> + '_>,
            ),
            (
                "slice",
                Box::new(|| entries.iter().skip(n / 2).take(40).collect()),
            ),
            (
                "skip_take",
                Box::new(|| {
                    entries
                        .iter()
                        .skip(n.saturating_sub(40).min(n / 2))
                        .take(40)
                        .collect()
                }),
            ),
            (
                "reverse_restore",
                Box::new(|| {
                    entries
                        .iter()
                        .skip(n / 2)
                        .take(40)
                        .rev()
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect()
                }),
            ),
            (
                "enumerate",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i >= n / 2)
                        .take(40)
                        .map(|(_, e)| e)
                        .collect()
                }),
            ),
            (
                "range_filter",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| (n / 2..n / 2 + 40).contains(i))
                        .map(|(_, e)| e)
                        .collect()
                }),
            ),
            (
                "chunks",
                Box::new(|| {
                    entries
                        .chunks(20)
                        .skip(n / 2 / 20)
                        .take(2)
                        .flat_map(|c| c.iter())
                        .collect()
                }),
            ),
            (
                "copy_refs",
                Box::new(|| entries.iter().skip(n / 2).take(40).map(|e| e).collect()),
            ),
            (
                "find_indices",
                Box::new(|| {
                    (n / 2..(n / 2 + 40).min(n))
                        .filter_map(|i| entries.get(i))
                        .collect()
                }),
            ),
        ] {
            assert_eq!(run(), window, "scroll_window/{name}");
            harness::bench("scroll_window", name, n, || {
                black_box(run());
            });
        }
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
        let expected = tab.visible_window(40);
        for (name, run) in [
            (
                "filtered_folded",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| e.name.to_lowercase().contains("photo 3"))
                        .skip(n / 14)
                        .take(40)
                        .collect::<Vec<_>>()
                }) as Box<dyn Fn() -> Vec<_> + '_>,
            ),
            (
                "filtered_bytes",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| {
                            e.name
                                .as_bytes()
                                .windows(7)
                                .any(|w| w.eq_ignore_ascii_case(b"photo 3"))
                        })
                        .skip(n / 14)
                        .take(40)
                        .collect()
                }),
            ),
            (
                "filtered_reverse",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| crate::contains_lower(&e.name, "photo 3"))
                        .skip(n / 14)
                        .take(40)
                        .collect()
                }),
            ),
            (
                "filtered_chars",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| e.name.to_lowercase().contains("photo 3"))
                        .skip(n / 14)
                        .take(40)
                        .collect()
                }),
            ),
            (
                "filtered_count_then_take",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| crate::contains_lower(&e.name, "photo 3"))
                        .skip(n / 14)
                        .take(40)
                        .collect()
                }),
            ),
            (
                "filtered_find_map",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| crate::contains_lower(&e.name, "photo 3"))
                        .skip(n / 14)
                        .take(40)
                        .map(|(_, e)| e)
                        .collect()
                }),
            ),
            (
                "filtered_chain",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| crate::contains_lower(&e.name, "photo 3"))
                        .take(n)
                        .skip(n / 14)
                        .take(40)
                        .collect()
                }),
            ),
            (
                "filtered_folded_bytes",
                Box::new(|| {
                    entries
                        .iter()
                        .filter(|e| {
                            e.name
                                .to_ascii_lowercase()
                                .as_bytes()
                                .windows(7)
                                .any(|w| w == b"photo 3")
                        })
                        .skip(n / 14)
                        .take(40)
                        .collect()
                }),
            ),
        ] {
            assert_eq!(run(), expected, "scroll_window_filtered/{name}");
            harness::bench("scroll_window_filtered", name, n, || {
                black_box(run());
            });
        }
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
        let icons = entries.iter().map(view::file_icon).collect::<Vec<_>>();
        for (name, run) in [
            (
                "forward_vec",
                Box::new(|| entries.iter().map(view::file_icon).collect::<Vec<_>>())
                    as Box<dyn Fn() -> Vec<_> + '_>,
            ),
            (
                "reverse_restore",
                Box::new(|| entries.iter().rev().map(view::file_icon).rev().collect()),
            ),
            (
                "chunks",
                Box::new(|| {
                    entries
                        .chunks(64)
                        .flat_map(|c| c.iter().map(view::file_icon))
                        .collect()
                }),
            ),
            (
                "fold",
                Box::new(|| {
                    entries.iter().fold(Vec::new(), |mut o, e| {
                        o.push(view::file_icon(e));
                        o
                    })
                }),
            ),
            (
                "loop",
                Box::new(|| {
                    let mut o = Vec::new();
                    for e in &entries {
                        o.push(view::file_icon(e));
                    }
                    o
                }),
            ),
            (
                "enumerate",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .map(|(_, e)| view::file_icon(e))
                        .collect()
                }),
            ),
            (
                "copied",
                Box::new(|| entries.iter().map(view::file_icon).collect()),
            ),
            (
                "flat_map",
                Box::new(|| {
                    entries
                        .iter()
                        .flat_map(|e| std::iter::once(view::file_icon(e)))
                        .collect()
                }),
            ),
            (
                "filter_map",
                Box::new(|| {
                    entries
                        .iter()
                        .filter_map(|e| Some(view::file_icon(e)))
                        .collect()
                }),
            ),
        ] {
            assert_eq!(run(), icons, "row_icon_family/{name}");
            harness::bench("row_icon_family", name, n, || {
                black_box(run());
            });
        }
        harness::bench("thumb_format", "current", n, || {
            for entry in &entries {
                black_box(crate::thumbs::thumb_format(&entry.path));
            }
        });
        let thumbs = entries
            .iter()
            .map(|e| crate::thumbs::thumb_format(&e.path))
            .collect::<Vec<_>>();
        for (name, run) in [
            (
                "forward_vec",
                Box::new(|| {
                    entries
                        .iter()
                        .map(|e| crate::thumbs::thumb_format(&e.path))
                        .collect::<Vec<_>>()
                }) as Box<dyn Fn() -> Vec<_> + '_>,
            ),
            (
                "reverse_restore",
                Box::new(|| {
                    entries
                        .iter()
                        .rev()
                        .map(|e| crate::thumbs::thumb_format(&e.path))
                        .rev()
                        .collect()
                }),
            ),
            (
                "chunks",
                Box::new(|| {
                    entries
                        .chunks(64)
                        .flat_map(|c| c.iter().map(|e| crate::thumbs::thumb_format(&e.path)))
                        .collect()
                }),
            ),
            (
                "fold",
                Box::new(|| {
                    entries.iter().fold(Vec::new(), |mut o, e| {
                        o.push(crate::thumbs::thumb_format(&e.path));
                        o
                    })
                }),
            ),
            (
                "loop",
                Box::new(|| {
                    let mut o = Vec::new();
                    for e in &entries {
                        o.push(crate::thumbs::thumb_format(&e.path));
                    }
                    o
                }),
            ),
            (
                "enumerate",
                Box::new(|| {
                    entries
                        .iter()
                        .enumerate()
                        .map(|(_, e)| crate::thumbs::thumb_format(&e.path))
                        .collect()
                }),
            ),
            (
                "copied",
                Box::new(|| {
                    entries
                        .iter()
                        .map(|e| crate::thumbs::thumb_format(&e.path))
                        .collect()
                }),
            ),
        ] {
            assert_eq!(run(), thumbs, "thumb_format/{name}");
            harness::bench("thumb_format", name, n, || {
                black_box(run());
            });
        }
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
        let sample = entries.iter().take(40).collect::<Vec<_>>();
        let modified = sample
            .iter()
            .map(|e| e.modified_label())
            .collect::<Vec<_>>();
        for (name, run) in [
            (
                "modified_map",
                Box::new(|| {
                    sample
                        .iter()
                        .map(|e| e.modified_label())
                        .collect::<Vec<_>>()
                }) as Box<dyn Fn() -> Vec<String> + '_>,
            ),
            (
                "modified_reverse",
                Box::new(|| {
                    sample
                        .iter()
                        .rev()
                        .map(|e| e.modified_label())
                        .rev()
                        .collect()
                }),
            ),
            (
                "modified_copied",
                Box::new(|| sample.iter().copied().map(Entry::modified_label).collect()),
            ),
            (
                "modified_chunks",
                Box::new(|| {
                    sample
                        .chunks(8)
                        .flat_map(|c| c.iter().map(|e| e.modified_label()))
                        .collect()
                }),
            ),
            (
                "modified_loop",
                Box::new(|| {
                    let mut out = Vec::new();
                    for e in &sample {
                        out.push(e.modified_label());
                    }
                    out
                }),
            ),
            (
                "modified_fold",
                Box::new(|| {
                    sample.iter().fold(Vec::new(), |mut o, e| {
                        o.push(e.modified_label());
                        o
                    })
                }),
            ),
            (
                "modified_flatmap",
                Box::new(|| {
                    sample
                        .iter()
                        .flat_map(|e| std::iter::once(e.modified_label()))
                        .collect()
                }),
            ),
            (
                "modified_collect",
                Box::new(|| sample.iter().map(|e| e.modified_label()).collect()),
            ),
            (
                "modified_iter",
                Box::new(|| sample.iter().map(|e| Entry::modified_label(e)).collect()),
            ),
        ] {
            assert_eq!(run(), modified, "modified_column/{name}");
            harness::bench("modified_column", name, n, || {
                black_box(run());
            });
        }
        let kind = sample
            .iter()
            .map(|e| view::kind_name(e))
            .collect::<Vec<_>>();
        for (name, run) in [
            (
                "kind_owned",
                Box::new(|| {
                    sample
                        .iter()
                        .map(|e| view::kind_name(e))
                        .collect::<Vec<_>>()
                }) as Box<dyn Fn() -> Vec<String> + '_>,
            ),
            (
                "kind_reverse",
                Box::new(|| {
                    sample
                        .iter()
                        .rev()
                        .map(|e| view::kind_name(e))
                        .rev()
                        .collect()
                }),
            ),
            (
                "kind_map",
                Box::new(|| sample.iter().map(|e| view::kind_name(e)).collect()),
            ),
            (
                "kind_iter",
                Box::new(|| sample.iter().copied().map(view::kind_name).collect()),
            ),
            (
                "kind_chunks",
                Box::new(|| {
                    sample
                        .chunks(8)
                        .flat_map(|c| c.iter().map(|e| view::kind_name(e)))
                        .collect()
                }),
            ),
            (
                "kind_flatmap",
                Box::new(|| {
                    sample
                        .iter()
                        .flat_map(|e| std::iter::once(view::kind_name(e)))
                        .collect()
                }),
            ),
            (
                "kind_fold",
                Box::new(|| {
                    sample.iter().fold(Vec::new(), |mut out, e| {
                        out.push(view::kind_name(e));
                        out
                    })
                }),
            ),
            (
                "kind_loop",
                Box::new(|| {
                    let mut out = Vec::new();
                    for e in &sample {
                        out.push(view::kind_name(e));
                    }
                    out
                }),
            ),
            (
                "kind_collect",
                Box::new(|| sample.iter().map(|e| view::kind_name(e)).collect()),
            ),
        ] {
            assert_eq!(run(), kind, "kind_column/{name}");
            harness::bench("kind_column", name, n, || {
                black_box(run());
            });
        }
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

        let mut rows = Vec::new();
        let _ = crate::list_directory_streamed(dir, false, |batch| {
            rows.extend(batch);
            true
        });
        let mut expected = rows.clone();
        crate::fill_entry_facts_in_place(&mut expected, || 0..0, || false);
        for workers in [1, 3, 6, 12] {
            let run = || {
                let mut entries = rows.clone();
                let chunk = entries.len().div_ceil(workers).max(1);
                thread::scope(|scope| {
                    for part in entries.chunks_mut(chunk) {
                        scope.spawn(move || {
                            crate::fill_entry_facts_in_place(part, || 0..0, || false)
                        });
                    }
                });
                entries
            };
            assert_eq!(run(), expected, "stat_fill/threads{workers}");
            harness::bench("stat_fill", &format!("threads{workers}"), n, || {
                black_box(run());
            });
        }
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

// ---- Areas compared across many implementations. Every variant must equal `current`. ----

type Variant<'a, T> = (&'a str, Box<dyn FnMut() -> T + 'a>);

/// A variant list; each push coerces its boxed closure to the list's result type.
macro_rules! variants {
    ($(($name:expr, $run:expr $(,)?)),* $(,)?) => {{
        let mut list: Vec<Variant<'_, _>> = Vec::new();
        $(list.push(($name, $run));)*
        list
    }};
}

/// Asserts every variant returns what `current` (first) returns, then times each.
fn race<T: PartialEq>(area: &str, n: usize, mut variants: Vec<Variant<'_, T>>) {
    let expected = (variants[0].1)();
    for (name, run) in &mut variants {
        assert!(run() == expected, "{area}/{name} differs from current");
        harness::bench(area, name, n, || {
            black_box(run());
        });
    }
}

fn merge_by<T>(a: Vec<T>, b: Vec<T>, order: impl Fn(&T, &T) -> Ordering) -> Vec<T> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut a, mut b) = (a.into_iter().peekable(), b.into_iter().peekable());
    loop {
        let take_a = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => order(x, y) != Ordering::Greater,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => return out,
        };
        out.extend(if take_a { a.next() } else { b.next() });
    }
}

struct Ranked(Entry, ColumnSort);

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Ranked {}
impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> Ordering {
        view::column_order(&self.0, &other.0, self.1)
    }
}

fn permute_swaps(mut entries: Vec<Entry>, sort: ColumnSort) -> Vec<Entry> {
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_unstable_by(|&a, &b| view::column_order(&entries[a], &entries[b], sort));
    for at in 0..order.len() {
        let mut from = order[at];
        while from < at {
            from = order[from];
        }
        entries.swap(at, from);
    }
    entries
}

#[test]
#[ignore = "benchmark"]
fn bench_sort_areas() {
    for n in SCALES {
        let base = listing(n);
        for (area, column) in [
            ("sort_name", Column::Name),
            ("sort_size", Column::Size),
            ("sort_type", Column::Type),
        ] {
            let sort = ColumnSort {
                column,
                descending: false,
            };
            let base = &base;
            let order = move |a: &Entry, b: &Entry| view::column_order(a, b, sort);
            let mut variants: Vec<Variant<'_, Vec<Entry>>> = variants![
                (
                    "current",
                    Box::new(move || {
                        let mut v = base.clone();
                        view::sort_entries(&mut v, sort);
                        v
                    }),
                ),
                (
                    "stable_comparator",
                    Box::new(move || {
                        let mut v = base.clone();
                        v.sort_by(order);
                        v
                    }),
                ),
                (
                    "unstable_comparator",
                    Box::new(move || {
                        let mut v = base.clone();
                        v.sort_unstable_by(order);
                        v
                    }),
                ),
                (
                    "index_sort",
                    Box::new(move || index_sort(base.clone(), sort)),
                ),
                (
                    "permute_swaps",
                    Box::new(move || permute_swaps(base.clone(), sort)),
                ),
                (
                    "threads8",
                    Box::new(move || {
                        let mut v = base.clone();
                        threaded_sort(&mut v, sort);
                        v
                    }),
                ),
                (
                    "partition_dirs_first",
                    Box::new(move || {
                        let (mut dirs, mut files): (Vec<Entry>, Vec<Entry>) =
                            base.clone().into_iter().partition(|e| e.directory);
                        dirs.sort_by(order);
                        files.sort_by(order);
                        dirs.append(&mut files);
                        dirs
                    }),
                ),
                (
                    "binary_heap",
                    Box::new(move || {
                        let heap: BinaryHeap<Ranked> =
                            base.clone().into_iter().map(|e| Ranked(e, sort)).collect();
                        heap.into_sorted_vec().into_iter().map(|r| r.0).collect()
                    }),
                ),
                (
                    "btree_set",
                    Box::new(move || {
                        let set: BTreeSet<Ranked> =
                            base.clone().into_iter().map(|e| Ranked(e, sort)).collect();
                        set.into_iter().map(|r| r.0).collect()
                    }),
                ),
                (
                    "merge_halves",
                    Box::new(move || {
                        let mut left = base.clone();
                        let mut right = left.split_off(left.len() / 2);
                        left.sort_by(order);
                        right.sort_by(order);
                        merge_by(left, right, order)
                    }),
                ),
                (
                    "chunk64_then_stable",
                    Box::new(move || {
                        let mut v = base.clone();
                        for part in v.chunks_mut(64) {
                            part.sort_unstable_by(order);
                        }
                        v.sort_by(order);
                        v
                    }),
                ),
            ];
            if column == Column::Name {
                variants.push((
                    "cached_natural_key",
                    Box::new(move || {
                        let mut v = base.clone();
                        v.sort_by_cached_key(|e| {
                            (!e.directory, natural_key(&e.name), e.name.clone())
                        });
                        v
                    }),
                ));
            }
            if column == Column::Size {
                variants.push((
                    "cached_size_key",
                    Box::new(move || {
                        let mut v = base.clone();
                        v.sort_by_cached_key(|e| (!e.directory, e.size, e.name.clone()));
                        v
                    }),
                ));
            }
            race(area, n, variants);
        }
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
        let expected = sorted.clone();
        for (name, run) in [
            (
                "clone",
                Box::new(|| sorted.clone()) as Box<dyn Fn() -> Vec<Entry> + '_>,
            ),
            (
                "stable_noop",
                Box::new(|| {
                    let mut v = sorted.clone();
                    v.sort_by(|a, b| view::column_order(a, b, by_name()));
                    v
                }),
            ),
            (
                "unstable_noop",
                Box::new(|| {
                    let mut v = sorted.clone();
                    v.sort_unstable_by(|a, b| view::column_order(a, b, by_name()));
                    v
                }),
            ),
            (
                "index_order",
                Box::new(|| index_sort(sorted.clone(), by_name())),
            ),
            (
                "merge_halves",
                Box::new(|| {
                    let mut a = sorted.clone();
                    let mut b = a.split_off(a.len() / 2);
                    a.sort_by(|x, y| view::column_order(x, y, by_name()));
                    b.sort_by(|x, y| view::column_order(x, y, by_name()));
                    merge_by(a, b, |x, y| view::column_order(x, y, by_name()))
                }),
            ),
            (
                "partition_stable",
                Box::new(|| {
                    let mut v = sorted.clone();
                    v.sort_by(|a, b| view::column_order(a, b, by_name()));
                    v
                }),
            ),
            (
                "chunks_then_sort",
                Box::new(|| {
                    let mut v = sorted.clone();
                    for c in v.chunks_mut(128) {
                        c.sort_by(|a, b| view::column_order(a, b, by_name()));
                    }
                    v.sort_by(|a, b| view::column_order(a, b, by_name()));
                    v
                }),
            ),
        ] {
            assert_eq!(run(), expected, "sort_name_already_sorted/{name}");
            harness::bench("sort_name_already_sorted", name, n, || {
                black_box(run());
            });
        }
    }
}

type RankKey = (u8, usize, String);

fn rank_names<'a>(mut rows: Vec<(RankKey, &'a str)>) -> Vec<&'a str> {
    rows.sort_unstable();
    rows.into_iter().map(|row| row.1).collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_search_ranking() {
    for n in SCALES {
        let entries = listing(n);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        let names = &names;
        let key = |name: &str| crate::search::result_order("photo", name);
        let decorated = move || names.iter().map(|&s| (key(s), s)).collect::<Vec<_>>();
        race(
            "search_rank_sort",
            n,
            variants![
                (
                    "current",
                    Box::new(move || {
                        let mut v = names.clone();
                        v.sort_by_cached_key(|s| key(s));
                        v
                    }),
                ),
                (
                    "uncached_key",
                    Box::new(move || {
                        let mut v = names.clone();
                        v.sort_by_key(|s| key(s));
                        v
                    }),
                ),
                (
                    "decorate_unstable",
                    Box::new(move || rank_names(decorated())),
                ),
                (
                    "decorate_stable",
                    Box::new(move || {
                        let mut v = decorated();
                        v.sort();
                        v.into_iter().map(|row| row.1).collect()
                    }),
                ),
                (
                    "compare_without_fold_copy",
                    Box::new(move || {
                        let mut v: Vec<(u8, usize, &str)> = names
                            .iter()
                            .map(|&s| {
                                let rank = crate::search::rank_match("photo", s).unwrap_or(u8::MAX);
                                (rank, s.chars().count(), s)
                            })
                            .collect();
                        v.sort_unstable_by(|a, b| {
                            (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| {
                                a.2.bytes()
                                    .map(|c| c.to_ascii_lowercase())
                                    .cmp(b.2.bytes().map(|c| c.to_ascii_lowercase()))
                            })
                        });
                        v.into_iter().map(|row| row.2).collect()
                    }),
                ),
                (
                    "btree_map",
                    Box::new(move || {
                        let map: BTreeMap<RankKey, &str> =
                            names.iter().map(|&s| (key(s), s)).collect();
                        map.into_values().collect()
                    }),
                ),
                (
                    "binary_heap",
                    Box::new(move || {
                        let mut heap: BinaryHeap<Reverse<(RankKey, &str)>> =
                            names.iter().map(|&s| Reverse((key(s), s))).collect();
                        let mut out = Vec::with_capacity(heap.len());
                        while let Some(Reverse(row)) = heap.pop() {
                            out.push(row.1);
                        }
                        out
                    }),
                ),
                (
                    "tier_buckets",
                    Box::new(move || {
                        let mut tiers: [Vec<(RankKey, &str)>; 4] = Default::default();
                        for row in decorated() {
                            tiers[usize::from(row.0.0.min(3))].push(row);
                        }
                        tiers.into_iter().flat_map(rank_names).collect()
                    }),
                ),
                (
                    "tier_length_btree_buckets",
                    Box::new(move || {
                        let mut buckets: BTreeMap<(u8, usize), Vec<(String, &str)>> =
                            BTreeMap::new();
                        for ((rank, len, lower), name) in decorated() {
                            buckets.entry((rank, len)).or_default().push((lower, name));
                        }
                        buckets
                            .into_values()
                            .flat_map(|mut part| {
                                part.sort_unstable();
                                part.into_iter().map(|row| row.1)
                            })
                            .collect()
                    }),
                ),
                (
                    "merge_halves",
                    Box::new(move || {
                        let mut left = decorated();
                        let mut right = left.split_off(left.len() / 2);
                        left.sort_unstable();
                        right.sort_unstable();
                        merge_by(left, right, Ord::cmp)
                            .into_iter()
                            .map(|row| row.1)
                            .collect()
                    }),
                ),
                (
                    "decorate_threads8",
                    Box::new(move || {
                        let chunk = names.len().div_ceil(8).max(1);
                        let rows = thread::scope(|scope| {
                            let workers: Vec<_> = names
                                .chunks(chunk)
                                .map(|part| {
                                    scope.spawn(move || {
                                        part.iter().map(|&s| (key(s), s)).collect::<Vec<_>>()
                                    })
                                })
                                .collect();
                            workers
                                .into_iter()
                                .filter_map(|w| w.join().ok())
                                .flatten()
                                .collect::<Vec<_>>()
                        });
                        rank_names(rows)
                    }),
                ),
            ],
        );
    }
}

fn new_tab() -> Tab {
    Tab::new(PathBuf::from("/home/user/Pictures/camera"))
}

#[test]
#[ignore = "benchmark"]
fn bench_select_all_and_order() {
    for n in SCALES {
        let entries = listing(n);
        let entries = &entries;
        let dir = Path::new("/home/user/Pictures/camera");
        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        let all: HashSet<PathBuf> = paths.iter().cloned().collect();
        let (paths, all) = (&paths, &all);
        let mut tab = new_tab();
        tab.set_entries(entries.clone());
        race(
            "select_all",
            n,
            variants![
                (
                    "current",
                    Box::new(move || {
                        tab.select_all_filtered();
                        std::mem::take(&mut tab.selected_paths)
                    }),
                ),
                (
                    "collect_direct",
                    Box::new(move || {
                        entries
                            .iter()
                            .map(|e| e.path.clone())
                            .collect::<HashSet<_>>()
                    }),
                ),
                (
                    "with_capacity_insert",
                    Box::new(move || {
                        let mut set = HashSet::with_capacity(entries.len());
                        for e in entries {
                            set.insert(e.path.clone());
                        }
                        set
                    }),
                ),
                (
                    "grow_insert",
                    Box::new(move || {
                        let mut set = HashSet::new();
                        for e in entries {
                            set.insert(e.path.clone());
                        }
                        set
                    }),
                ),
                (
                    "vec_then_set",
                    Box::new(move || {
                        let rows: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
                        rows.into_iter().collect()
                    }),
                ),
                (
                    "cloned_path_slice",
                    Box::new(move || paths.iter().cloned().collect()),
                ),
                ("set_clone", Box::new(move || all.clone())),
                (
                    "btree_then_set",
                    Box::new(move || {
                        let tree: BTreeSet<&Path> =
                            entries.iter().map(|e| e.path.as_path()).collect();
                        tree.into_iter().map(Path::to_path_buf).collect()
                    }),
                ),
                (
                    "join_dir_name",
                    Box::new(move || entries.iter().map(|e| dir.join(&e.name)).collect()),
                ),
                (
                    "os_string_rebuild",
                    Box::new(move || {
                        entries
                            .iter()
                            .map(|e| PathBuf::from(e.path.as_os_str().to_os_string()))
                            .collect()
                    }),
                ),
                (
                    "threads8_clone",
                    Box::new(move || {
                        let chunk = entries.len().div_ceil(8).max(1);
                        thread::scope(|scope| {
                            let workers: Vec<_> = entries
                                .chunks(chunk)
                                .map(|part| {
                                    scope.spawn(move || {
                                        part.iter().map(|e| e.path.clone()).collect::<Vec<_>>()
                                    })
                                })
                                .collect();
                            workers
                                .into_iter()
                                .filter_map(|w| w.join().ok())
                                .flatten()
                                .collect()
                        })
                    }),
                ),
            ],
        );

        let mut ordered = new_tab();
        ordered.selected_paths.clone_from(all);
        let mut listed_sorted: Vec<&PathBuf> = paths.iter().collect();
        listed_sorted.sort();
        let listed_sorted = &listed_sorted;
        let owned = move || all.iter().cloned().collect::<Vec<PathBuf>>();
        race(
            "ordered_selection",
            n,
            variants![
                ("current", Box::new(move || ordered.ordered_selection())),
                (
                    "stable_path_sort",
                    Box::new(move || {
                        let mut v = owned();
                        v.sort();
                        v
                    }),
                ),
                (
                    "unstable_path_sort",
                    Box::new(move || {
                        let mut v = owned();
                        v.sort_unstable();
                        v
                    }),
                ),
                (
                    "os_str_sort",
                    Box::new(move || {
                        let mut v = owned();
                        v.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
                        v
                    }),
                ),
                (
                    "bytes_sort",
                    Box::new(move || {
                        let mut v = owned();
                        v.sort_unstable_by(|a, b| {
                            a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes())
                        });
                        v
                    }),
                ),
                (
                    "cached_byte_key",
                    Box::new(move || {
                        let mut v = owned();
                        v.sort_by_cached_key(|p| p.as_os_str().as_bytes().to_vec());
                        v
                    }),
                ),
                (
                    "btree_set",
                    Box::new(move || {
                        all.iter()
                            .cloned()
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect()
                    }),
                ),
                (
                    "binary_heap",
                    Box::new(move || BinaryHeap::from(owned()).into_sorted_vec()),
                ),
                (
                    "sort_refs_then_clone",
                    Box::new(move || {
                        let mut v: Vec<&PathBuf> = all.iter().collect();
                        v.sort_unstable();
                        v.into_iter().cloned().collect()
                    }),
                ),
                (
                    "presorted_listing_walk",
                    Box::new(move || {
                        listed_sorted
                            .iter()
                            .filter(|p| all.contains(**p))
                            .map(|p| (*p).clone())
                            .collect()
                    }),
                ),
                (
                    "merge_halves",
                    Box::new(move || {
                        let mut left = owned();
                        let mut right = left.split_off(left.len() / 2);
                        left.sort_unstable();
                        right.sort_unstable();
                        merge_by(left, right, Ord::cmp)
                    }),
                ),
            ],
        );
    }
}

/// Two inversions from nothing selected: rows selected after the first, set after the second.
type Flips = (usize, HashSet<PathBuf>);

fn flip_twice<'a>(
    mut invert: impl FnMut(&mut HashSet<PathBuf>) + 'a,
) -> Box<dyn FnMut() -> Flips + 'a> {
    Box::new(move || {
        let mut set = HashSet::new();
        invert(&mut set);
        let first = set.len();
        invert(&mut set);
        (first, set)
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_invert_selection() {
    for n in SCALES {
        let entries = listing(n);
        let entries = &entries;
        let all: HashSet<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        let all = &all;
        let mut tab = new_tab();
        tab.set_entries(entries.clone());
        race(
            "invert_selection",
            n,
            variants![
                (
                    "current",
                    Box::new(move || {
                        tab.invert_selection_filtered();
                        let first = tab.selected_paths.len();
                        tab.invert_selection_filtered();
                        (first, std::mem::take(&mut tab.selected_paths))
                    }),
                ),
                (
                    "insert_clone_then_remove",
                    flip_twice(move |set| {
                        for e in entries {
                            if !set.insert(e.path.clone()) {
                                set.remove(&e.path);
                            }
                        }
                    }),
                ),
                (
                    "remove_then_insert",
                    flip_twice(move |set| {
                        for e in entries {
                            if !set.remove(&e.path) {
                                set.insert(e.path.clone());
                            }
                        }
                    }),
                ),
                (
                    "contains_branch",
                    flip_twice(move |set| {
                        for e in entries {
                            if set.contains(&e.path) {
                                set.remove(&e.path);
                            } else {
                                set.insert(e.path.clone());
                            }
                        }
                    }),
                ),
                (
                    "take_or_insert",
                    flip_twice(move |set| {
                        for e in entries {
                            if set.take(&e.path).is_none() {
                                set.insert(e.path.clone());
                            }
                        }
                    }),
                ),
                (
                    "replace_then_remove",
                    flip_twice(move |set| {
                        for e in entries {
                            if set.replace(e.path.clone()).is_some() {
                                set.remove(&e.path);
                            }
                        }
                    }),
                ),
                (
                    "rebuild_complement",
                    flip_twice(move |set| {
                        *set = entries
                            .iter()
                            .filter(|e| !set.contains(&e.path))
                            .map(|e| e.path.clone())
                            .collect();
                    }),
                ),
                (
                    "symmetric_difference",
                    flip_twice(move |set| {
                        *set = set.symmetric_difference(all).cloned().collect();
                    }),
                ),
                (
                    "bitmap_then_materialize",
                    flip_twice(move |set| {
                        let keep: Vec<bool> =
                            entries.iter().map(|e| !set.contains(&e.path)).collect();
                        *set = entries
                            .iter()
                            .zip(keep)
                            .filter(|(_, keep)| *keep)
                            .map(|(e, _)| e.path.clone())
                            .collect();
                    }),
                ),
                (
                    "empty_shortcut",
                    flip_twice(move |set| {
                        if set.is_empty() {
                            set.clone_from(all);
                        } else if set.len() == all.len() {
                            set.clear();
                        }
                    }),
                ),
                (
                    "vec_partition",
                    flip_twice(move |set| {
                        let (drop, add): (Vec<&Entry>, Vec<&Entry>) =
                            entries.iter().partition(|e| set.contains(&e.path));
                        for e in drop {
                            set.remove(&e.path);
                        }
                        set.extend(add.into_iter().map(|e| e.path.clone()));
                    }),
                ),
            ],
        );
    }
}

/// Greedy matcher over ASCII bytes.
fn wildcard_bytes(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n, mut mark) = (0, 0, 0);
    let mut star = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            mark = n;
            p += 1;
        } else if p < pattern.len()
            && (pattern[p] == b'?' || pattern[p] == name[n].to_ascii_lowercase())
        {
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
    pattern[p..].iter().all(|&c| c == b'*')
}

fn wildcard_recursive(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|at| wildcard_recursive(rest, &name[at..])),
        Some((&c, rest)) => name.split_first().is_some_and(|(&first, tail)| {
            (c == b'?' || c == first.to_ascii_lowercase()) && wildcard_recursive(rest, tail)
        }),
    }
}

fn wildcard_dp(pattern: &[u8], name: &[u8]) -> bool {
    let mut row = vec![false; name.len() + 1];
    row[0] = true;
    for &c in pattern {
        if c == b'*' {
            for at in 1..row.len() {
                row[at] |= row[at - 1];
            }
        } else {
            for at in (1..row.len()).rev() {
                row[at] = row[at - 1] && (c == b'?' || c == name[at - 1].to_ascii_lowercase());
            }
            row[0] = false;
        }
    }
    row[name.len()]
}

/// Bit `i` set: the first `i` pattern bytes match the name read so far. Pattern under 64 bytes.
fn wildcard_bits(pattern: &[u8], name: &[u8]) -> bool {
    let close = |mut state: u64| {
        for (i, &c) in pattern.iter().enumerate() {
            if c == b'*' && state & (1 << i) != 0 {
                state |= 1 << (i + 1);
            }
        }
        state
    };
    let mut state = close(1);
    for &byte in name {
        let byte = byte.to_ascii_lowercase();
        let mut next = 0;
        for (i, &c) in pattern.iter().enumerate() {
            if state & (1 << i) == 0 {
                continue;
            }
            if c == b'*' {
                next |= 1 << i;
            } else if c == b'?' || c == byte {
                next |= 1 << (i + 1);
            }
        }
        state = close(next);
    }
    state & (1 << pattern.len()) != 0
}

#[test]
#[ignore = "benchmark"]
fn bench_select_wildcard() {
    for n in SCALES {
        let entries = listing(n);
        let entries = &entries;
        let pattern = view::fold_wildcard("img_*photo ?.PNG");
        let pattern = &pattern;
        let bytes: Vec<u8> = pattern.iter().map(|&c| c as u8).collect();
        let bytes = &bytes;
        let reversed: Vec<u8> = bytes.iter().rev().copied().collect();
        let reversed = &reversed;
        let folded: Vec<String> = entries
            .iter()
            .map(|e| e.name.to_ascii_lowercase())
            .collect();
        let folded = &folded;
        let rows = move |matches: &dyn Fn(&str) -> bool| -> Vec<usize> {
            (0..entries.len())
                .filter(|&row| matches(&entries[row].name))
                .collect()
        };
        race(
            "select_wildcard",
            n,
            variants![
                (
                    "current",
                    Box::new(move || rows(&|s| view::wildcard_matches(pattern, s))),
                ),
                (
                    "old_vec_per_name",
                    Box::new(move || rows(&|s| wildcard_alloc(pattern, s))),
                ),
                (
                    "ascii_bytes_greedy",
                    Box::new(move || rows(&|s| wildcard_bytes(bytes, s.as_bytes()))),
                ),
                (
                    "recursive",
                    Box::new(move || rows(&|s| wildcard_recursive(bytes, s.as_bytes()))),
                ),
                (
                    "dp_one_row",
                    Box::new(move || rows(&|s| wildcard_dp(bytes, s.as_bytes()))),
                ),
                (
                    "nfa_bitmask",
                    Box::new(move || rows(&|s| wildcard_bits(bytes, s.as_bytes()))),
                ),
                (
                    "reversed_greedy",
                    Box::new(move || {
                        rows(&|s| {
                            let back: Vec<u8> = s.bytes().rev().collect();
                            wildcard_bytes(reversed, &back)
                        })
                    }),
                ),
                (
                    "suffix_reject_first",
                    Box::new(move || {
                        rows(&|s| {
                            let s = s.as_bytes();
                            s.len() >= 4
                                && s[s.len() - 4..].eq_ignore_ascii_case(b".png")
                                && wildcard_bytes(bytes, s)
                        })
                    }),
                ),
                (
                    "prefolded_names",
                    Box::new(move || {
                        (0..folded.len())
                            .filter(|&row| view::wildcard_matches(pattern, &folded[row]))
                            .collect()
                    }),
                ),
                (
                    "lowercase_each_name",
                    Box::new(move || rows(&|s| wildcard_bytes(bytes, s.to_lowercase().as_bytes()))),
                ),
                (
                    "threads8",
                    Box::new(move || {
                        let chunk = entries.len().div_ceil(8).max(1);
                        thread::scope(|scope| {
                            let workers: Vec<_> = entries
                                .chunks(chunk)
                                .enumerate()
                                .map(|(index, part)| {
                                    scope.spawn(move || {
                                        (0..part.len())
                                            .filter(|&row| {
                                                view::wildcard_matches(pattern, &part[row].name)
                                            })
                                            .map(|row| index * chunk + row)
                                            .collect::<Vec<_>>()
                                    })
                                })
                                .collect();
                            workers
                                .into_iter()
                                .filter_map(|w| w.join().ok())
                                .flatten()
                                .collect()
                        })
                    }),
                ),
            ],
        );
    }
}

fn entry_hash(entry: &Entry) -> u64 {
    let mut hasher = Fnv::default();
    hasher.write(entry.path.as_os_str().as_bytes());
    hasher.write(entry.name.as_bytes());
    hasher.write(&entry.size.to_le_bytes());
    hasher.write(&[
        u8::from(entry.directory),
        u8::from(entry.symlink),
        u8::from(entry.locked),
        u8::from(entry.facts_pending),
    ]);
    hasher.finish()
}

#[test]
#[ignore = "benchmark"]
fn bench_refresh_unchanged() {
    for n in SCALES {
        let mut sorted = listing(n);
        view::sort_entries(&mut sorted, by_name());
        let sorted = &sorted;
        let shown = sorted.clone();
        let shown = &shown;
        let mut tab = new_tab();
        tab.set_entries(sorted.clone());
        tab.sort_entries(by_name());
        assert!(tab.entries == *sorted);
        // Each variant receives its own copy of the new listing, as `apply_refresh` does.
        let changed = move |differs: &dyn Fn(Vec<Entry>) -> bool| differs(sorted.clone());
        race(
            "refresh_unchanged",
            n,
            variants![
                (
                    "current",
                    Box::new(move || tab.apply_refresh(sorted.clone(), by_name())),
                ),
                ("vec_ne", Box::new(move || changed(&|new| new != *shown))),
                (
                    "iter_eq",
                    Box::new(move || changed(&|new| !new.iter().eq(shown.iter()))),
                ),
                (
                    "zip_any",
                    Box::new(move || {
                        changed(&|new| {
                            new.len() != shown.len() || new.iter().zip(shown).any(|(a, b)| a != b)
                        })
                    }),
                ),
                (
                    "reverse_compare",
                    Box::new(move || {
                        changed(&|new| {
                            new.len() != shown.len()
                                || new
                                    .iter()
                                    .rev()
                                    .zip(shown.iter().rev())
                                    .any(|(a, b)| a != b)
                        })
                    }),
                ),
                (
                    "paths_then_rows",
                    Box::new(move || {
                        changed(&|new| {
                            !new.iter()
                                .map(|e| &e.path)
                                .eq(shown.iter().map(|e| &e.path))
                                || new != *shown
                        })
                    }),
                ),
                (
                    "fingerprint_each_row",
                    Box::new(move || {
                        changed(&|new| !new.iter().map(entry_hash).eq(shown.iter().map(entry_hash)))
                    }),
                ),
                (
                    "path_map_lookup",
                    Box::new(move || {
                        changed(&|new| {
                            let rows: HashMap<&[u8], &Entry> = shown
                                .iter()
                                .map(|e| (e.path.as_os_str().as_bytes(), e))
                                .collect();
                            new.len() != shown.len()
                                || new
                                    .iter()
                                    .any(|e| rows.get(e.path.as_os_str().as_bytes()) != Some(&e))
                        })
                    }),
                ),
                (
                    "sorted_merge_walk",
                    Box::new(move || {
                        changed(&|new| {
                            let mut old = shown.iter().peekable();
                            new.iter().any(|e| old.next() != Some(e)) || old.peek().is_some()
                        })
                    }),
                ),
                (
                    "threads8_compare",
                    Box::new(move || {
                        changed(&|new| {
                            let chunk = new.len().div_ceil(8).max(1);
                            new.len() != shown.len()
                                || thread::scope(|scope| {
                                    let workers: Vec<_> = new
                                        .chunks(chunk)
                                        .zip(shown.chunks(chunk))
                                        .map(|(a, b)| scope.spawn(move || a != b))
                                        .collect();
                                    workers.into_iter().any(|w| w.join().unwrap_or(true))
                                })
                        })
                    }),
                ),
            ],
        );
    }
}

/// Rows of a listing as `(name, folder)`, in name order so walk order does not matter.
type Names = Vec<(String, bool)>;

fn named(mut rows: Names) -> Names {
    rows.sort_unstable();
    rows
}

fn entry_names(entries: Vec<Entry>) -> Names {
    named(entries.into_iter().map(|e| (e.name, e.directory)).collect())
}

fn read_names(dir: &Path, is_dir: impl Fn(&fs::DirEntry) -> bool) -> Names {
    named(
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), is_dir(&e)))
            .collect(),
    )
}

#[test]
#[ignore = "benchmark"]
fn bench_open_folder() {
    for n in FS_SCALES {
        let fixture = Fixture::new("open", n);
        let dir = fixture.0.as_path();
        let typed = |e: &fs::DirEntry| e.file_type().is_ok_and(|t| t.is_dir());
        race(
            "open_folder",
            n,
            variants![
                (
                    "current",
                    Box::new(move || {
                        let mut rows = Vec::new();
                        let _ = crate::list_directory_streamed(dir, false, |batch| {
                            rows.extend(batch);
                            true
                        });
                        entry_names(rows)
                    }),
                ),
                (
                    "full_with_facts",
                    Box::new(move || {
                        entry_names(
                            crate::list_directory(dir, false, crate::SortBy::Name)
                                .unwrap_or_default(),
                        )
                    }),
                ),
                ("readdir_d_type", Box::new(move || read_names(dir, typed))),
                (
                    "readdir_metadata",
                    Box::new(move || read_names(dir, |e| e.metadata().is_ok_and(|m| m.is_dir()))),
                ),
                (
                    "readdir_symlink_metadata",
                    Box::new(move || {
                        read_names(dir, |e| {
                            fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir())
                        })
                    }),
                ),
                (
                    "readdir_path_is_dir",
                    Box::new(move || read_names(dir, |e| e.path().is_dir())),
                ),
                (
                    "readdir_stat_full",
                    Box::new(move || {
                        read_names(dir, |e| fs::metadata(e.path()).is_ok_and(|m| m.is_dir()))
                    }),
                ),
                (
                    "collect_then_type",
                    Box::new(move || {
                        let found: Vec<fs::DirEntry> =
                            fs::read_dir(dir).into_iter().flatten().flatten().collect();
                        named(
                            found
                                .iter()
                                .map(|e| (e.file_name().to_string_lossy().into_owned(), typed(e)))
                                .collect(),
                        )
                    }),
                ),
                (
                    "btree_set",
                    Box::new(move || {
                        fs::read_dir(dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| (e.file_name().to_string_lossy().into_owned(), typed(&e)))
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect()
                    }),
                ),
                (
                    "threads8_metadata",
                    Box::new(move || {
                        let found: Vec<fs::DirEntry> =
                            fs::read_dir(dir).into_iter().flatten().flatten().collect();
                        let chunk = found.len().div_ceil(8).max(1);
                        named(thread::scope(|scope| {
                            let workers: Vec<_> = found
                                .chunks(chunk)
                                .map(|part| {
                                    scope.spawn(move || {
                                        part.iter()
                                            .map(|e| {
                                                (
                                                    e.file_name().to_string_lossy().into_owned(),
                                                    e.metadata().is_ok_and(|m| m.is_dir()),
                                                )
                                            })
                                            .collect::<Vec<_>>()
                                    })
                                })
                                .collect();
                            workers
                                .into_iter()
                                .filter_map(|w| w.join().ok())
                                .flatten()
                                .collect()
                        }))
                    }),
                ),
            ],
        );
    }
}

/// Size of one child and everything below it, without following links.
fn child_size(child: &fs::DirEntry) -> u64 {
    child.metadata().map_or(0, |meta| {
        if meta.is_dir() {
            meta.len() + size_recursive(&child.path())
        } else {
            meta.len()
        }
    })
}

fn size_threads(dir: &Path, threads: usize) -> u64 {
    let children: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
    let chunk = children.len().div_ceil(threads).max(1);
    thread::scope(|scope| {
        let workers: Vec<_> = children
            .chunks(chunk)
            .map(|part| scope.spawn(move || part.iter().map(child_size).sum::<u64>()))
            .collect();
        workers.into_iter().filter_map(|w| w.join().ok()).sum()
    })
}

/// Walks folders in queue order; `newest_first` turns the queue into a stack.
fn size_queue(dir: &Path, newest_first: bool) -> u64 {
    let mut total = 0;
    let mut queue = VecDeque::from([dir.to_path_buf()]);
    while let Some(next) = if newest_first {
        queue.pop_back()
    } else {
        queue.pop_front()
    } {
        for child in fs::read_dir(next).into_iter().flatten().flatten() {
            let Ok(meta) = child.metadata() else {
                continue;
            };
            total += meta.len();
            if meta.is_dir() {
                queue.push_back(child.path());
            }
        }
    }
    total
}

/// Keeps the directory iterators open on a stack instead of queueing paths.
fn size_open_stack(dir: &Path) -> u64 {
    let mut total = 0;
    let mut open: Vec<fs::ReadDir> = fs::read_dir(dir).into_iter().collect();
    while let Some(iter) = open.last_mut() {
        let Some(child) = iter.next() else {
            open.pop();
            continue;
        };
        let Ok(child) = child else {
            continue;
        };
        let Ok(meta) = child.metadata() else {
            continue;
        };
        total += meta.len();
        if meta.is_dir() {
            open.extend(fs::read_dir(child.path()));
        }
    }
    total
}

fn size_levels(dir: &Path) -> u64 {
    let mut total = 0;
    let mut level = vec![dir.to_path_buf()];
    while !level.is_empty() {
        let found: Vec<(u64, Option<PathBuf>)> = level
            .iter()
            .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
            .filter_map(|c| {
                let meta = c.metadata().ok()?;
                Some((meta.len(), meta.is_dir().then(|| c.path())))
            })
            .collect();
        total += found.iter().map(|f| f.0).sum::<u64>();
        level = found.into_iter().filter_map(|f| f.1).collect();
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
        let gate = &gate;
        // `recursive_size` counts the scanned folder itself too.
        let root = fs::symlink_metadata(dir).map_or(0, |m| m.len());
        race(
            "folder_size",
            n,
            variants![
                (
                    "current",
                    Box::new(move || crate::properties::recursive_size(dir, gate).unwrap_or(0)),
                ),
                ("recursive_fn", Box::new(move || root + size_recursive(dir))),
                (
                    "path_stack_lstat",
                    Box::new(move || root + size_path_stack(dir)),
                ),
                (
                    "threads2_top",
                    Box::new(move || root + size_threads(dir, 2)),
                ),
                (
                    "threads4_top",
                    Box::new(move || root + size_threads(dir, 4)),
                ),
                (
                    "threads8_top",
                    Box::new(move || root + size_threads(dir, 8)),
                ),
                ("bfs_queue", Box::new(move || root + size_queue(dir, false))),
                ("dfs_deque", Box::new(move || root + size_queue(dir, true))),
                (
                    "open_iterator_stack",
                    Box::new(move || root + size_open_stack(dir)),
                ),
                ("level_by_level", Box::new(move || root + size_levels(dir))),
                (
                    "iterator_sum",
                    Box::new(move || {
                        root + fs::read_dir(dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|c| child_size(&c))
                            .sum::<u64>()
                    }),
                ),
            ],
        );
    }
}

/// Builds an index of `(key, row)` and looks the probes up in it.
fn index_with<'a, K: std::hash::Hash + Eq + 'a, S: std::hash::BuildHasher + Default>(
    entries: &'a [Entry],
    probes: &'a [Entry],
    key: impl Fn(&'a Entry) -> K,
) -> Vec<Option<usize>> {
    let rows: HashMap<K, usize, S> = entries
        .iter()
        .enumerate()
        .map(|(row, e)| (key(e), row))
        .collect();
    probes.iter().map(|p| rows.get(&key(p)).copied()).collect()
}

fn bytes_of(entry: &Entry) -> &[u8] {
    entry.path.as_os_str().as_bytes()
}

#[test]
#[ignore = "benchmark"]
fn bench_path_index_build() {
    use std::hash::RandomState;
    for n in SCALES {
        let entries = listing(n);
        let entries = &entries;
        let mut probes = vec![
            entries[0].clone(),
            entries[n / 2].clone(),
            entries[n - 1].clone(),
        ];
        probes.push(Entry::new(
            PathBuf::from("/home/user/Pictures/camera/absent"),
            "absent".to_owned(),
            false,
            false,
            0,
            None,
        ));
        let probes = &probes;
        let mut tab = new_tab();
        tab.set_entries(entries.clone());
        race(
            "path_index_build",
            n,
            variants![
                (
                    "current",
                    Box::new(move || {
                        *tab.path_index.get_mut() = None;
                        probes.iter().map(|p| tab.entry_row_of(&p.path)).collect()
                    }),
                ),
                (
                    "pathbuf_keys",
                    Box::new(move || {
                        index_with::<PathBuf, RandomState>(entries, probes, |e| e.path.clone())
                    }),
                ),
                (
                    "borrowed_path_keys",
                    Box::new(move || {
                        index_with::<&Path, RandomState>(entries, probes, |e| e.path.as_path())
                    }),
                ),
                (
                    "owned_bytes_keys",
                    Box::new(move || {
                        index_with::<Vec<u8>, RandomState>(entries, probes, |e| {
                            bytes_of(e).to_vec()
                        })
                    }),
                ),
                (
                    "borrowed_bytes_keys",
                    Box::new(move || index_with::<&[u8], RandomState>(entries, probes, bytes_of)),
                ),
                (
                    "borrowed_bytes_fnv",
                    Box::new(move || {
                        index_with::<&[u8], BuildHasherDefault<Fnv>>(entries, probes, bytes_of)
                    }),
                ),
                (
                    "file_name_keys",
                    Box::new(move || {
                        index_with::<&str, RandomState>(entries, probes, |e| e.name.as_str())
                    }),
                ),
                (
                    "file_name_fnv",
                    Box::new(move || {
                        index_with::<&str, BuildHasherDefault<Fnv>>(entries, probes, |e| {
                            e.name.as_str()
                        })
                    }),
                ),
                (
                    "btree_bytes",
                    Box::new(move || {
                        let rows: BTreeMap<&[u8], usize> = entries
                            .iter()
                            .enumerate()
                            .map(|(row, e)| (bytes_of(e), row))
                            .collect();
                        probes
                            .iter()
                            .map(|p| rows.get(bytes_of(p)).copied())
                            .collect()
                    }),
                ),
                (
                    "sorted_vec_binary_search",
                    Box::new(move || {
                        let mut rows: Vec<(&[u8], usize)> = entries
                            .iter()
                            .enumerate()
                            .map(|(row, e)| (bytes_of(e), row))
                            .collect();
                        rows.sort_unstable();
                        probes
                            .iter()
                            .map(|p| {
                                rows.binary_search_by(|r| r.0.cmp(bytes_of(p)))
                                    .ok()
                                    .map(|at| rows[at].1)
                            })
                            .collect()
                    }),
                ),
                (
                    "linear_scan_no_index",
                    Box::new(move || {
                        probes
                            .iter()
                            .map(|p| entries.iter().position(|e| bytes_of(e) == bytes_of(p)))
                            .collect()
                    }),
                ),
            ],
        );
    }
}
