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
use crate::watcher::{WatchEvent, WatchEventKind, reduce};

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
