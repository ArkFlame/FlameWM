#![allow(
    clippy::zero_sized_map_values,
    clippy::needless_pass_by_value,
    clippy::ptr_arg,
    clippy::manual_assert_eq,
    clippy::chunks_exact_to_as_chunks
)] // bench scaffolding
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::hint::black_box;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use flamewm_api::{OutputId, Rect};

use crate::layout::{Cell, DragItem, GridConfig, group_drag_transaction};
use crate::model::{
    DesktopItemKind, DesktopModel, FreeCursor, StoredPosition, first_free, first_free_from,
};
use crate::persistence::LayoutStore;
use crate::presentation::desktop_label_lines;
use crate::selection::SelectionModel;
use crate::watcher::{WatchBatch, WatchEvent, WatchEventKind, reduce};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn path_of(index: usize) -> String {
    format!("/home/user/Desktop/report-final-{index:05}.pdf")
}

#[test]
#[ignore = "benchmark"]
fn bench_placement() {
    let grid = GridConfig::compute(Rect::new(0, 0, 1920, 1080), 100);
    for count in [64_usize, 512, 4096] {
        harness::bench("placement", "current-cursor", count, || {
            let mut occupied = BTreeSet::new();
            let mut cursor = FreeCursor::default();
            for _ in 0..count {
                let cell = first_free_from(&occupied, grid, &mut cursor);
                occupied.insert(cell);
            }
            black_box(occupied);
        });
        harness::bench("placement", "rescan-from-zero", count, || {
            let mut occupied = BTreeSet::new();
            for _ in 0..count {
                let cell = first_free(&occupied, grid);
                occupied.insert(cell);
            }
            black_box(occupied);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_group_drag() {
    for count in [16_usize, 512, 4096] {
        let side = 128_i32;
        let grid = GridConfig {
            work_area: Rect::new(0, 0, 96 * side, 96 * side),
            scale_percent: 100,
            entry_scale_percent: 100,
            cell_width: 96,
            cell_height: 96,
            columns: side,
            rows: side,
        };
        let selected = (0..count)
            .map(|index| DragItem {
                id: path_of(index),
                cell: Cell::new(index as i32 % 64, index as i32 / 64),
            })
            .collect::<Vec<_>>();
        let others = (0..count)
            .map(|index| Cell::new(64 + index as i32 % 64, index as i32 / 64))
            .collect::<BTreeSet<_>>();
        let delta = Cell::new(0, 1);
        harness::bench("group-drag", "current", count, || {
            black_box(group_drag_transaction(
                black_box(&selected),
                &others,
                delta,
                grid,
            ))
            .ok();
        });
        let hashed = others.iter().copied().collect::<HashSet<_>>();
        harness::bench("group-drag", "hash-sets-borrowed-ids", count, || {
            let mut cells = HashSet::with_capacity(count);
            let mut result = HashMap::with_capacity(count);
            for item in black_box(&selected) {
                let cell = Cell::new(item.cell.column, item.cell.row + delta.row);
                if !cells.insert(cell) || hashed.contains(&cell) {
                    break;
                }
                result.insert(item.id.as_str(), cell);
            }
            black_box(result);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_selection_membership() {
    for count in [128_usize, 4096] {
        let ids = (0..count).map(path_of).collect::<Vec<_>>();
        let rects = (0..count)
            .map(|index| Rect::new((index % 64) as i32 * 96, (index / 64) as i32 * 96, 96, 96))
            .collect::<Vec<_>>();
        let mut selection = SelectionModel::default();
        for id in ids.iter().step_by(2) {
            selection.select(id.clone());
        }
        selection.set_rubber(Rect::new(0, 0, 2000, 2000));
        harness::bench("selection", "current-hit-test", count, || {
            black_box(selection.hit_test(ids.iter().map(String::as_str).zip(rects.clone())));
        });
        harness::bench("selection", "btreeset-contains", count, || {
            black_box(
                ids.iter()
                    .filter(|id| selection.selected().contains(*id))
                    .count(),
            );
        });
        let hashed = selection.selected().iter().collect::<HashSet<_>>();
        harness::bench("selection", "hashset-contains", count, || {
            black_box(ids.iter().filter(|id| hashed.contains(id)).count());
        });
        let bits = (0..count).map(|index| index % 2 == 0).collect::<Vec<_>>();
        harness::bench("selection", "index-bitmap", count, || {
            black_box(black_box(&bits).iter().filter(|bit| **bit).count());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_watch_reduce() {
    for count in [32_usize, 2000] {
        let events = (0..count)
            .map(|index| WatchEvent {
                kind: match index % 4 {
                    0 => WatchEventKind::MoveFrom,
                    1 => WatchEventKind::MoveTo,
                    2 => WatchEventKind::Create,
                    _ => WatchEventKind::Modify,
                },
                path: PathBuf::from(path_of(index)),
                cookie: if index % 4 < 2 {
                    (index / 4) as u32 + 1
                } else {
                    0
                },
            })
            .collect::<Vec<_>>();
        harness::bench("watch-reduce", "current", count, || {
            black_box(reduce(black_box(&events)));
        });
        harness::bench("watch-reduce", "rescan-flag-only", count, || {
            black_box(
                events
                    .iter()
                    .any(|event| event.kind != WatchEventKind::Modify),
            );
        });
        harness::bench("watch-reduce", "borrowed-hashmap-pairing", count, || {
            let mut from = HashMap::new();
            let mut renames = Vec::new();
            for event in black_box(&events) {
                if event.kind == WatchEventKind::MoveFrom {
                    from.insert(event.cookie, &event.path);
                } else if event.kind == WatchEventKind::MoveTo
                    && let Some(old) = from.remove(&event.cookie)
                {
                    renames.push((old, &event.path));
                }
            }
            black_box(renames);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_label_lines() {
    for count in [128_usize, 4096] {
        let names = (0..count)
            .map(|index| format!("Quarterly report final version {index}.pdf"))
            .collect::<Vec<_>>();
        harness::bench("label-lines", "current", count, || {
            for name in &names {
                black_box(desktop_label_lines(name, 76.0, 13.0));
            }
        });
        let cache = names
            .iter()
            .map(|name| (name.as_str(), desktop_label_lines(name, 76.0, 13.0)))
            .collect::<HashMap<_, _>>();
        harness::bench("label-lines", "cached-by-name", count, || {
            for name in &names {
                black_box(cache.get(name.as_str()).cloned());
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_layout_serialize() {
    for count in [100_usize, 1000, 4096] {
        let positions = (0..count)
            .map(|index| {
                (
                    PathBuf::from(path_of(index)),
                    StoredPosition {
                        output: OutputId::new("DP-1"),
                        cell: Cell::new(index as i32 % 20, index as i32 / 20),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        harness::bench("layout-serialize", "current", count, || {
            black_box(LayoutStore::serialize(black_box(&positions)));
        });
        harness::bench("layout-serialize", "single-buffer", count, || {
            let mut text = String::with_capacity(count * 100);
            for (path, position) in black_box(&positions) {
                for byte in path.as_os_str().as_bytes() {
                    let _ = write!(text, "{byte:02x}");
                }
                text.push('\t');
                for byte in position.output.as_str().bytes() {
                    let _ = write!(text, "{byte:02x}");
                }
                let _ = writeln!(text, "\t{}\t{}", position.cell.column, position.cell.row);
            }
            black_box(text);
        });
        harness::bench(
            "layout-serialize",
            "single-buffer-nibble-table",
            count,
            || {
                const DIGITS: &[u8; 16] = b"0123456789abcdef";
                let mut text = String::with_capacity(count * 100);
                for (path, position) in black_box(&positions) {
                    for field in [
                        path.as_os_str().as_bytes(),
                        position.output.as_str().as_bytes(),
                    ] {
                        for byte in field {
                            text.push(char::from(DIGITS[usize::from(byte >> 4)]));
                            text.push(char::from(DIGITS[usize::from(byte & 15)]));
                        }
                        text.push('\t');
                    }
                    let _ = writeln!(text, "{}\t{}", position.cell.column, position.cell.row);
                }
                black_box(text);
            },
        );
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_drop_reposition() {
    let output = OutputId::new("eDP-1");
    let grid = GridConfig::compute(Rect::new(0, 0, 1920, 1080), 100);
    let grids = BTreeMap::from([(output.clone(), grid)]);
    let directory = PathBuf::from("/home/user/Desktop");
    for count in [64_usize, 512, 4096] {
        let listing = (0..count)
            .map(|index| {
                let name = format!("report-final-{index:05}.pdf");
                (directory.join(&name), name)
            })
            .collect::<Vec<_>>();
        let mut model = DesktopModel::default();
        model.place_listing(&directory, &output, &grids, grid, listing, |name| {
            Some((name, DesktopItemKind::File))
        });
        // The pure part of a drop; the replaced path also reread and classified the directory.
        harness::bench("drop-reposition", "current", count, || {
            black_box(model.reposition(&directory, &output, &grids, grid));
        });
    }
}

macro_rules! variant {
    ($area:expr, $name:expr, $scale:expr, $expected:expr, $body:expr) => {{
        assert_eq!($body, $expected, "{}", $name);
        harness::bench($area, $name, $scale, || {
            black_box($body);
        });
    }};
}

fn sorted_drag_cells(selected: &[DragItem], delta: Cell) -> Vec<Cell> {
    let mut cells: Vec<Cell> = selected.iter().map(|item| moved(item, delta)).collect();
    cells.sort_unstable();
    cells
}

fn moved(item: &DragItem, delta: Cell) -> Cell {
    Cell::new(item.cell.column + delta.column, item.cell.row + delta.row)
}

fn owned_map(selected: &[DragItem], delta: Cell) -> BTreeMap<String, Cell> {
    selected
        .iter()
        .map(|item| (item.id.clone(), moved(item, delta)))
        .collect()
}

// The group moves one row down and stays inside the grid, so no variant needs the clamp.
#[test]
#[ignore = "benchmark"]
fn bench_group_drag_variants() {
    for count in [16_usize, 512, 4096] {
        let side = 128_i32;
        let grid = GridConfig {
            work_area: Rect::new(0, 0, 96 * side, 96 * side),
            scale_percent: 100,
            entry_scale_percent: 100,
            cell_width: 96,
            cell_height: 96,
            columns: side,
            rows: side,
        };
        let selected = (0..count)
            .map(|index| DragItem {
                id: path_of(index),
                cell: Cell::new(index as i32 % 64, index as i32 / 64),
            })
            .collect::<Vec<_>>();
        let others = (0..count)
            .map(|index| Cell::new(64 + index as i32 % 64, index as i32 / 64))
            .collect::<BTreeSet<_>>();
        let delta = Cell::new(0, 1);
        let expected = group_drag_transaction(&selected, &others, delta, grid).expect("fits");
        let slot = |c: Cell| (c.row * side + c.column) as usize;
        let area = "group-drag";
        variant!(area, "hashset-dedupe", count, expected, {
            let mut seen = HashSet::new();
            assert!(selected.iter().all(|item| {
                let cell = moved(item, delta);
                seen.insert(cell) && !others.contains(&cell)
            }));
            owned_map(&selected, delta)
        });
        variant!(area, "sorted-vec-windows", count, expected, {
            let cells = sorted_drag_cells(&selected, delta);
            assert!(cells.windows(2).all(|w| w[0] != w[1]));
            assert!(cells.iter().all(|c| !others.contains(c)));
            owned_map(&selected, delta)
        });
        variant!(area, "grid-bool-bitmap", count, expected, {
            let mut used = vec![false; (side * side) as usize];
            for cell in &others {
                used[slot(*cell)] = true;
            }
            for item in &selected {
                let at = slot(moved(item, delta));
                assert!(!used[at]);
                used[at] = true;
            }
            owned_map(&selected, delta)
        });
        variant!(area, "grid-u64-bitset", count, expected, {
            let mut used = vec![0_u64; (side * side) as usize / 64];
            for cell in &others {
                used[slot(*cell) / 64] |= 1 << (slot(*cell) % 64);
            }
            for item in &selected {
                let at = slot(moved(item, delta));
                assert_eq!(used[at / 64] & (1 << (at % 64)), 0);
                used[at / 64] |= 1 << (at % 64);
            }
            owned_map(&selected, delta)
        });
        variant!(area, "binary-search-others", count, expected, {
            let taken: Vec<Cell> = others.iter().copied().collect();
            let cells = sorted_drag_cells(&selected, delta);
            assert!(cells.windows(2).all(|w| w[0] != w[1]));
            assert!(cells.iter().all(|c| taken.binary_search(c).is_err()));
            owned_map(&selected, delta)
        });
        variant!(area, "merge-walk", count, expected, {
            let cells = sorted_drag_cells(&selected, delta);
            let mut taken = others.iter().peekable();
            for cell in &cells {
                while taken.next_if(|other| *other < cell).is_some() {}
                assert!(taken.peek() != Some(&cell));
            }
            owned_map(&selected, delta)
        });
        variant!(area, "set-intersection", count, expected, {
            let cells: BTreeSet<Cell> = selected.iter().map(|i| moved(i, delta)).collect();
            assert!(cells.len() == selected.len() && cells.is_disjoint(&others));
            owned_map(&selected, delta)
        });
        variant!(area, "hashmap-then-btree", count, expected, {
            let mut cells = HashSet::with_capacity(count);
            let mut result = HashMap::with_capacity(count);
            for item in &selected {
                let cell = moved(item, delta);
                assert!(cells.insert(cell) && !others.contains(&cell));
                result.insert(item.id.clone(), cell);
            }
            result.into_iter().collect::<BTreeMap<_, _>>()
        });
        variant!(area, "borrowed-keys-then-own", count, expected, {
            let mut cells = BTreeSet::new();
            let mut result = BTreeMap::new();
            for item in &selected {
                let cell = moved(item, delta);
                assert!(cells.insert(cell) && !others.contains(&cell));
                result.insert(item.id.as_str(), cell);
            }
            result
                .into_iter()
                .map(|(id, cell)| (id.to_owned(), cell))
                .collect::<BTreeMap<_, _>>()
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_label_lines_variants() {
    for count in [128_usize, 4096] {
        let names = (0..count)
            .map(|index| format!("Quarterly report final version {index}.pdf"))
            .collect::<Vec<_>>();
        let wrap = |name: &String| desktop_label_lines(name, 76.0, 13.0);
        let wrap_all = |part: &[String]| part.iter().map(&wrap).collect::<Vec<_>>();
        let expected = wrap_all(&names);
        let parallel = |threads: usize| {
            std::thread::scope(|scope| {
                let handles: Vec<_> = names
                    .chunks(count.div_ceil(threads))
                    .map(|part| {
                        scope.spawn(move || {
                            part.iter()
                                .map(|name| desktop_label_lines(name, 76.0, 13.0))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().expect("wrap"))
                    .collect::<Vec<_>>()
            })
        };
        let btree: BTreeMap<&str, [String; 2]> =
            names.iter().map(|n| (n.as_str(), wrap(n))).collect();
        let mut sorted: Vec<(&str, [String; 2])> =
            names.iter().map(|n| (n.as_str(), wrap(n))).collect();
        sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let shared: Vec<std::rc::Rc<[String; 2]>> =
            expected.iter().cloned().map(std::rc::Rc::new).collect();
        let flat: Vec<String> = expected.iter().flatten().cloned().collect();
        let mut packed = String::new();
        let mut ends = vec![0_usize];
        for line in &flat {
            packed.push_str(line);
            ends.push(packed.len());
        }
        let mut memo: HashMap<String, [String; 2]> = HashMap::new();
        let area = "label-lines";
        variant!(area, "two-threads", count, expected, parallel(2));
        variant!(area, "four-threads", count, expected, parallel(4));
        variant!(area, "cached-btreemap", count, expected, {
            names
                .iter()
                .map(|n| btree[n.as_str()].clone())
                .collect::<Vec<_>>()
        });
        variant!(area, "cached-sorted-vec", count, expected, {
            names
                .iter()
                .map(|n| {
                    let at = sorted
                        .binary_search_by(|e| e.0.cmp(n.as_str()))
                        .expect("cached");
                    sorted[at].1.clone()
                })
                .collect::<Vec<_>>()
        });
        variant!(area, "cached-by-index", count, expected, expected.clone());
        variant!(area, "cached-shared-rc", count, expected, {
            shared
                .iter()
                .map(|lines| <[String; 2]>::clone(lines))
                .collect::<Vec<_>>()
        });
        variant!(area, "cached-flat-lines", count, expected, {
            flat.chunks_exact(2)
                .map(|pair| [pair[0].clone(), pair[1].clone()])
                .collect::<Vec<_>>()
        });
        variant!(area, "cached-packed-string", count, expected, {
            (0..count)
                .map(|i| {
                    [
                        packed[ends[2 * i]..ends[2 * i + 1]].to_owned(),
                        packed[ends[2 * i + 1]..ends[2 * i + 2]].to_owned(),
                    ]
                })
                .collect::<Vec<_>>()
        });
        variant!(area, "lazy-memo-entry", count, expected, {
            names
                .iter()
                .map(|n| memo.entry(n.clone()).or_insert_with(|| wrap(n)).clone())
                .collect::<Vec<_>>()
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_selection_hit_test_variants() {
    for count in [128_usize, 4096] {
        let ids = (0..count).map(path_of).collect::<Vec<_>>();
        let rects = (0..count)
            .map(|index| Rect::new((index % 64) as i32 * 96, (index / 64) as i32 * 96, 96, 96))
            .collect::<Vec<_>>();
        let mut selection = SelectionModel::default();
        let rubber = Rect::new(0, 0, 2000, 2000);
        selection.set_rubber(rubber);
        let expected = selection.hit_test(ids.iter().map(String::as_str).zip(rects.clone()));
        let hit = |i: usize| rects[i].intersects(rubber);
        let area = "selection";
        variant!(area, "hit-loop-insert", count, expected, {
            let mut out = BTreeSet::new();
            for (id, rect) in ids.iter().zip(&rects) {
                if rect.intersects(rubber) {
                    out.insert(id.clone());
                }
            }
            out
        });
        variant!(area, "hit-vec-sorted-collect", count, expected, {
            let mut found: Vec<String> = (0..count)
                .filter(|&i| hit(i))
                .map(|i| ids[i].clone())
                .collect();
            found.sort_unstable();
            found.into_iter().collect::<BTreeSet<_>>()
        });
        variant!(area, "hit-borrowed-then-own", count, expected, {
            let found: BTreeSet<&str> = (0..count)
                .filter(|&i| hit(i))
                .map(|i| ids[i].as_str())
                .collect();
            found
                .into_iter()
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
        });
        variant!(area, "hit-hashset-then-btree", count, expected, {
            let found: HashSet<String> = (0..count)
                .filter(|&i| hit(i))
                .map(|i| ids[i].clone())
                .collect();
            found.into_iter().collect::<BTreeSet<_>>()
        });
        variant!(area, "hit-mask-zip", count, expected, {
            let mask: Vec<bool> = rects.iter().map(|r| r.intersects(rubber)).collect();
            ids.iter()
                .zip(mask)
                .filter(|(_, m)| *m)
                .map(|(id, _)| id.clone())
                .collect::<BTreeSet<_>>()
        });
        variant!(area, "hit-clone-all-retain", count, expected, {
            let mut all: BTreeMap<&String, Rect> = ids.iter().zip(rects.iter().copied()).collect();
            all.retain(|_, rect| rect.intersects(rubber));
            all.into_keys().cloned().collect::<BTreeSet<_>>()
        });
        variant!(area, "hit-append-chunks", count, expected, {
            let mut out = BTreeSet::new();
            for start in (0..count).step_by(64) {
                let mut row: BTreeSet<String> = (start..(start + 64).min(count))
                    .filter(|&i| hit(i))
                    .map(|i| ids[i].clone())
                    .collect();
                out.append(&mut row);
            }
            out
        });
        variant!(area, "hit-row-cutoff", count, expected, {
            let below = rects.partition_point(|r| r.y < rubber.y + rubber.height);
            (0..below)
                .filter(|&i| hit(i))
                .map(|i| ids[i].clone())
                .collect::<BTreeSet<_>>()
        });
        variant!(area, "hit-two-threads", count, expected, {
            std::thread::scope(|scope| {
                let tail = scope.spawn(|| {
                    (count / 2..count)
                        .filter(|&i| rects[i].intersects(rubber))
                        .map(|i| ids[i].clone())
                        .collect::<Vec<_>>()
                });
                let mut out: BTreeSet<String> = (0..count / 2)
                    .filter(|&i| rects[i].intersects(rubber))
                    .map(|i| ids[i].clone())
                    .collect();
                out.extend(tail.join().expect("hit"));
                out
            })
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_layout_serialize_variants() {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let pairs: Vec<[u8; 2]> = (0..256_usize)
        .map(|b| [DIGITS[b >> 4], DIGITS[b & 15]])
        .collect();
    let joined: String = (0..256).map(|b| format!("{b:02x}")).collect();
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let line = |path: &PathBuf, p: &StoredPosition| {
        format!(
            "{}\t{}\t{}\t{}\n",
            hex(path.as_os_str().as_bytes()),
            hex(p.output.as_str().as_bytes()),
            p.cell.column,
            p.cell.row
        )
    };
    for count in [100_usize, 1000, 4096] {
        let positions = (0..count)
            .map(|index| {
                (
                    PathBuf::from(path_of(index)),
                    StoredPosition {
                        output: OutputId::new("DP-1"),
                        cell: Cell::new(index as i32 % 20, index as i32 / 20),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let expected = LayoutStore::serialize(&positions);
        // Writes every line with the given hex field encoder into one sized buffer.
        let build = |encode: &dyn Fn(&mut String, &[u8])| {
            let mut text = String::with_capacity(count * 100);
            for (path, p) in &positions {
                encode(&mut text, path.as_os_str().as_bytes());
                text.push('\t');
                encode(&mut text, p.output.as_str().as_bytes());
                let _ = writeln!(text, "\t{}\t{}", p.cell.column, p.cell.row);
            }
            text
        };
        let area = "layout-serialize";
        variant!(area, "format-per-line", count, expected, {
            positions
                .iter()
                .map(|(path, p)| line(path, p))
                .collect::<String>()
        });
        variant!(area, "lines-vec-concat", count, expected, {
            positions
                .iter()
                .map(|(path, p)| line(path, p))
                .collect::<Vec<_>>()
                .concat()
        });
        variant!(area, "pair-table-string", count, expected, {
            build(&|text, bytes| {
                for &b in bytes {
                    let [hi, lo] = pairs[usize::from(b)];
                    text.push(char::from(hi));
                    text.push(char::from(lo));
                }
            })
        });
        variant!(area, "str-slice-table", count, expected, {
            build(&|text, bytes| {
                for &b in bytes {
                    let at = usize::from(b) * 2;
                    text.push_str(&joined[at..at + 2]);
                }
            })
        });
        variant!(area, "nibble-flat-map", count, expected, {
            build(&|text, bytes| {
                text.extend(
                    bytes
                        .iter()
                        .flat_map(|b| [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 15)]])
                        .map(char::from),
                );
            })
        });
        variant!(area, "from-digit", count, expected, {
            build(&|text, bytes| {
                for &b in bytes {
                    text.extend(char::from_digit(u32::from(b >> 4), 16));
                    text.extend(char::from_digit(u32::from(b & 15), 16));
                }
            })
        });
        variant!(area, "byte-buffer-utf8", count, expected, {
            let mut out = Vec::with_capacity(count * 100);
            for (path, p) in &positions {
                for field in [path.as_os_str().as_bytes(), p.output.as_str().as_bytes()] {
                    for &b in field {
                        out.extend_from_slice(&pairs[usize::from(b)]);
                    }
                    out.push(b'\t');
                }
                out.extend_from_slice(p.cell.column.to_string().as_bytes());
                out.push(b'\t');
                out.extend_from_slice(p.cell.row.to_string().as_bytes());
                out.push(b'\n');
            }
            String::from_utf8(out).expect("ascii")
        });
        variant!(area, "two-threads", count, expected, {
            let entries: Vec<_> = positions.iter().collect();
            std::thread::scope(|scope| {
                let handles: Vec<_> = entries
                    .chunks(count.div_ceil(2))
                    .map(|part| {
                        scope.spawn(move || {
                            part.iter()
                                .map(|(path, p)| line(path, p))
                                .collect::<String>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| handle.join().expect("serialize"))
                    .collect::<String>()
            })
        });
        variant!(area, "fold-strings", count, expected, {
            positions.iter().fold(String::new(), |mut text, (path, p)| {
                text += &line(path, p);
                text
            })
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_drop_reposition_variants() {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    type Entry = (PathBuf, (String, DesktopItemKind));
    let output = OutputId::new("eDP-1");
    let grid = GridConfig::compute(Rect::new(0, 0, 1920, 1080), 100);
    let grids = BTreeMap::from([(output.clone(), grid)]);
    let directory = PathBuf::from("/home/user/Desktop");
    for count in [64_usize, 512, 4096] {
        let listing = (0..count)
            .map(|index| {
                let name = format!("report-final-{index:05}.pdf");
                (directory.join(&name), name)
            })
            .collect::<Vec<_>>();
        let mut base = DesktopModel::default();
        base.place_listing(&directory, &output, &grids, grid, listing, |name| {
            Some((name, DesktopItemKind::File))
        });
        let mut reference = base.clone();
        let changed = reference.reposition(&directory, &output, &grids, grid);
        let expected = (changed, reference);
        let entries = |model: &DesktopModel| -> Vec<Entry> {
            model
                .items()
                .map(|i| (i.path.clone(), (i.display_name.clone(), i.kind)))
                .collect()
        };
        let place = |model: &mut DesktopModel, listing: Vec<Entry>| {
            model.place_listing(&directory, &output, &grids, grid, listing, Some)
        };
        let area = "drop-reposition";
        // Each variant repeats on its own model; a reposition of an unchanged listing is idempotent.
        macro_rules! ordered {
            ($name:expr, |$model:ident| $listing:expr) => {{
                let mut model = base.clone();
                let run = |$model: &DesktopModel| -> Vec<Entry> { $listing };
                let sorted = run(&model);
                let result = place(&mut model, sorted);
                assert_eq!((result, model.clone()), expected, "{}", $name);
                harness::bench(area, $name, count, || {
                    let sorted = run(&model);
                    black_box(place(&mut model, sorted));
                });
            }};
        }
        ordered!("stable-sort-name", |m| {
            let mut v = entries(m);
            v.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));
            v
        });
        ordered!("unstable-sort-name", |m| {
            let mut v = entries(m);
            v.sort_unstable_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));
            v
        });
        ordered!("sort-by-full-path", |m| {
            let mut v = entries(m);
            v.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            v
        });
        ordered!("sort-by-name-bytes", |m| {
            let mut v = entries(m);
            v.sort_unstable_by(|a, b| a.0.as_os_str().as_bytes().cmp(b.0.as_os_str().as_bytes()));
            v
        });
        ordered!("sort-cached-key", |m| {
            let mut v = entries(m);
            v.sort_by_cached_key(|e| e.0.file_name().map(std::ffi::OsStr::to_owned));
            v
        });
        ordered!("btreemap-collect", |m| {
            entries(m)
                .into_iter()
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect()
        });
        ordered!("binary-heap", |m| {
            let v = entries(m);
            let mut heap: BinaryHeap<Reverse<(PathBuf, usize)>> = v
                .iter()
                .enumerate()
                .map(|(i, e)| Reverse((e.0.clone(), i)))
                .collect();
            std::iter::from_fn(|| heap.pop())
                .map(|Reverse((_, i))| v[i].clone())
                .collect()
        });
        ordered!("index-sort", |m| {
            let v = entries(m);
            let mut order: Vec<usize> = (0..v.len()).collect();
            order.sort_unstable_by(|&a, &b| v[a].0.cmp(&v[b].0));
            order.into_iter().map(|i| v[i].clone()).collect()
        });
        ordered!("check-sorted-first", |m| {
            let mut v = entries(m);
            if !v.is_sorted_by(|a, b| a.0 <= b.0) {
                v.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            }
            v
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_placement_variants() {
    let grid = GridConfig::compute(Rect::new(0, 0, 1920, 1080), 100);
    let columns = grid.columns.max(0);
    let rows = grid.rows.max(0);
    let slots = columns as usize * rows as usize;
    let nth = |index: usize| {
        if index < slots {
            Cell::new(index as i32 / rows, index as i32 % rows)
        } else {
            Cell::new(columns + (index - slots) as i32, 0)
        }
    };
    for count in [64_usize, 512, 4096] {
        let mut expected = BTreeSet::new();
        let mut cursor = FreeCursor::default();
        for _ in 0..count {
            let cell = first_free_from(&expected, grid, &mut cursor);
            expected.insert(cell);
        }
        macro_rules! placement {
            ($name:expr, $body:expr) => {{
                assert_eq!($body, expected, "{}", $name);
                harness::bench("placement", $name, count, || {
                    black_box($body);
                });
            }};
        }
        placement!(
            "closed-form-collect",
            (0..count).map(nth).collect::<BTreeSet<_>>()
        );
        placement!("closed-form-insert", {
            let mut set = BTreeSet::new();
            for index in 0..count {
                set.insert(nth(black_box(index)));
            }
            set
        });
        placement!("vec-then-collect", {
            let mut cells = Vec::with_capacity(count);
            cells.extend((0..count).map(nth));
            cells.into_iter().collect::<BTreeSet<_>>()
        });
        placement!("nested-column-row", {
            (0..columns)
                .flat_map(|column| (0..rows).map(move |row| Cell::new(column, row)))
                .chain((columns..).map(|column| Cell::new(column, 0)))
                .take(count)
                .collect::<BTreeSet<_>>()
        });
        placement!("hashset-probe", {
            let mut taken = HashSet::with_capacity(count);
            let mut next = 0;
            while taken.len() < count {
                taken.insert(nth(next));
                next += 1;
            }
            taken.into_iter().collect::<BTreeSet<_>>()
        });
        placement!("bitmap-first-zero", {
            let mut used = vec![false; slots];
            let mut set = BTreeSet::new();
            let mut at = 0;
            for index in 0..count {
                while at < slots && used[at] {
                    at += 1;
                }
                if at < slots {
                    used[at] = true;
                    set.insert(nth(at));
                } else {
                    set.insert(nth(index));
                }
            }
            set
        });
        placement!("btreemap-keys", {
            (0..count)
                .map(|index| (nth(index), ()))
                .collect::<BTreeMap<_, _>>()
                .into_keys()
                .collect::<BTreeSet<_>>()
        });
        placement!("reverse-insert", {
            let mut set = BTreeSet::new();
            for index in (0..count).rev() {
                set.insert(nth(index));
            }
            set
        });
    }
}

trait PendingMoves<'a> {
    fn len(&self) -> usize;
    fn insert(&mut self, cookie: u32, path: &'a PathBuf);
    fn remove(&mut self, cookie: u32) -> Option<&'a PathBuf>;
    /// Leftover paths in ascending cookie order.
    fn drain(self) -> Vec<&'a PathBuf>;
}

impl<'a> PendingMoves<'a> for BTreeMap<u32, &'a PathBuf> {
    fn len(&self) -> usize {
        BTreeMap::len(self)
    }
    fn insert(&mut self, cookie: u32, path: &'a PathBuf) {
        BTreeMap::insert(self, cookie, path);
    }
    fn remove(&mut self, cookie: u32) -> Option<&'a PathBuf> {
        BTreeMap::remove(self, &cookie)
    }
    fn drain(self) -> Vec<&'a PathBuf> {
        self.into_values().collect()
    }
}

impl<'a> PendingMoves<'a> for HashMap<u32, &'a PathBuf> {
    fn len(&self) -> usize {
        HashMap::len(self)
    }
    fn insert(&mut self, cookie: u32, path: &'a PathBuf) {
        HashMap::insert(self, cookie, path);
    }
    fn remove(&mut self, cookie: u32) -> Option<&'a PathBuf> {
        HashMap::remove(self, &cookie)
    }
    fn drain(self) -> Vec<&'a PathBuf> {
        let mut left: Vec<_> = self.into_iter().collect();
        left.sort_unstable_by_key(|entry| entry.0);
        left.into_iter().map(|entry| entry.1).collect()
    }
}

/// Unsorted list, sorted only when drained.
#[derive(Default)]
struct LinearMoves<'a>(Vec<(u32, &'a PathBuf)>);

impl<'a> PendingMoves<'a> for LinearMoves<'a> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn insert(&mut self, cookie: u32, path: &'a PathBuf) {
        match self.0.iter_mut().find(|entry| entry.0 == cookie) {
            Some(entry) => entry.1 = path,
            None => self.0.push((cookie, path)),
        }
    }
    fn remove(&mut self, cookie: u32) -> Option<&'a PathBuf> {
        let at = self.0.iter().position(|entry| entry.0 == cookie)?;
        Some(self.0.swap_remove(at).1)
    }
    fn drain(mut self) -> Vec<&'a PathBuf> {
        self.0.sort_unstable_by_key(|entry| entry.0);
        self.0.into_iter().map(|entry| entry.1).collect()
    }
}

#[derive(Default)]
struct SortedMoves<'a>(Vec<(u32, &'a PathBuf)>);

impl<'a> PendingMoves<'a> for SortedMoves<'a> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn insert(&mut self, cookie: u32, path: &'a PathBuf) {
        match self.0.binary_search_by_key(&cookie, |entry| entry.0) {
            Ok(at) => self.0[at].1 = path,
            Err(at) => self.0.insert(at, (cookie, path)),
        }
    }
    fn remove(&mut self, cookie: u32) -> Option<&'a PathBuf> {
        let at = self.0.binary_search_by_key(&cookie, |entry| entry.0).ok()?;
        Some(self.0.remove(at).1)
    }
    fn drain(self) -> Vec<&'a PathBuf> {
        self.0.into_iter().map(|entry| entry.1).collect()
    }
}

fn reduce_with<'a>(
    events: &'a [WatchEvent],
    mut moves: impl PendingMoves<'a>,
    mut batch: WatchBatch,
) -> WatchBatch {
    fn touch(batch: &mut WatchBatch, path: &PathBuf) {
        if batch.touched.len() >= 128 {
            batch.requires_rescan = true;
        } else {
            batch.touched.push(path.clone());
        }
    }
    for event in events {
        match event.kind {
            WatchEventKind::Overflow => batch.requires_rescan = true,
            WatchEventKind::Invalidated => {
                batch.requires_rescan = true;
                batch.watcher_invalidated = true;
            }
            WatchEventKind::MoveFrom if event.cookie != 0 => {
                if moves.len() >= 128 {
                    batch.requires_rescan = true;
                } else {
                    moves.insert(event.cookie, &event.path);
                }
            }
            WatchEventKind::MoveTo if event.cookie != 0 => {
                if let Some(old) = moves.remove(event.cookie) {
                    batch.renames.push((old.clone(), event.path.clone()));
                } else {
                    touch(&mut batch, &event.path);
                }
            }
            _ => touch(&mut batch, &event.path),
        }
    }
    for path in moves.drain() {
        touch(&mut batch, path);
    }
    batch
}

#[test]
#[ignore = "benchmark"]
fn bench_watch_reduce_variants() {
    for count in [32_usize, 2000] {
        let events = (0..count)
            .map(|index| WatchEvent {
                kind: match index % 4 {
                    0 => WatchEventKind::MoveFrom,
                    1 => WatchEventKind::MoveTo,
                    2 => WatchEventKind::Create,
                    _ => WatchEventKind::Modify,
                },
                path: PathBuf::from(path_of(index)),
                cookie: if index % 4 < 2 {
                    (index / 4) as u32 + 1
                } else {
                    0
                },
            })
            .collect::<Vec<_>>();
        let events = events.as_slice();
        let expected = reduce(events);
        macro_rules! watch {
            ($name:expr, $body:expr) => {{
                assert_eq!($body, expected, "{}", $name);
                harness::bench("watch-reduce", $name, count, || {
                    black_box($body);
                });
            }};
        }
        watch!(
            "borrowed-btreemap",
            reduce_with(black_box(events), BTreeMap::new(), WatchBatch::default())
        );
        watch!(
            "borrowed-hashmap",
            reduce_with(black_box(events), HashMap::new(), WatchBatch::default())
        );
        watch!(
            "linear-vec-moves",
            reduce_with(
                black_box(events),
                LinearMoves::default(),
                WatchBatch::default()
            )
        );
        watch!(
            "sorted-vec-moves",
            reduce_with(
                black_box(events),
                SortedMoves::default(),
                WatchBatch::default()
            )
        );
        watch!(
            "presized-hashmap",
            reduce_with(
                black_box(events),
                HashMap::with_capacity(128),
                WatchBatch::default()
            )
        );
        watch!(
            "presized-batch",
            reduce_with(
                black_box(events),
                BTreeMap::new(),
                WatchBatch {
                    renames: Vec::with_capacity(events.len() / 4),
                    touched: Vec::with_capacity(128),
                    ..WatchBatch::default()
                }
            )
        );
        watch!(
            "presized-linear",
            reduce_with(
                black_box(events),
                LinearMoves(Vec::with_capacity(128)),
                WatchBatch::default()
            )
        );
    }
}
