use std::collections::BTreeMap;
use std::path::PathBuf;

/// Per-batch retention bound for unmatched `MoveFrom` cookies and incremental
/// `touched` paths. Beyond it paths are dropped and `requires_rescan` asks the
/// consumer to reconcile from the filesystem. Pairs within the limit keep
/// their rename identity; rename pairs themselves are not bounded here.
const MAX_PENDING_PATHS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEventKind {
    Create,
    Delete,
    Modify,
    MoveFrom,
    MoveTo,
    Overflow,
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub kind: WatchEventKind,
    pub path: PathBuf,
    pub cookie: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WatchBatch {
    pub requires_rescan: bool,
    pub watcher_invalidated: bool,
    pub renames: Vec<(PathBuf, PathBuf)>,
    pub touched: Vec<PathBuf>,
}

fn note_touched(batch: &mut WatchBatch, path: PathBuf) {
    if batch.touched.len() >= MAX_PENDING_PATHS {
        batch.requires_rescan = true;
    } else {
        batch.touched.push(path);
    }
}

#[must_use]
pub fn reduce(events: &[WatchEvent]) -> WatchBatch {
    let mut batch = WatchBatch::default();
    let mut moved_from = BTreeMap::<u32, PathBuf>::new();
    for event in events {
        match event.kind {
            WatchEventKind::Overflow => batch.requires_rescan = true,
            WatchEventKind::Invalidated => {
                batch.requires_rescan = true;
                batch.watcher_invalidated = true;
            }
            WatchEventKind::MoveFrom if event.cookie != 0 => {
                if moved_from.len() >= MAX_PENDING_PATHS {
                    // Pairing needs unbounded retention once the buffer is
                    // full: drop this source path (a later move_to for the
                    // cookie stays unpaired) and rely on the forced rescan.
                    batch.requires_rescan = true;
                } else {
                    moved_from.insert(event.cookie, event.path.clone());
                }
            }
            WatchEventKind::MoveTo if event.cookie != 0 => {
                if let Some(old) = moved_from.remove(&event.cookie) {
                    batch.renames.push((old, event.path.clone()));
                } else {
                    note_touched(&mut batch, event.path.clone());
                }
            }
            WatchEventKind::Create
            | WatchEventKind::Delete
            | WatchEventKind::Modify
            | WatchEventKind::MoveFrom
            | WatchEventKind::MoveTo => note_touched(&mut batch, event.path.clone()),
        }
    }
    for path in moved_from.into_values() {
        note_touched(&mut batch, path);
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_move_cookie_is_one_rename_not_delete_plus_create() {
        let batch = reduce(&[
            WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from("a"),
                cookie: 4,
            },
            WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: PathBuf::from("b"),
                cookie: 4,
            },
        ]);
        assert_eq!(
            batch.renames,
            vec![(PathBuf::from("a"), PathBuf::from("b"))]
        );
    }

    #[test]
    fn overflow_forces_authoritative_rescan() {
        let batch = reduce(&[WatchEvent {
            kind: WatchEventKind::Overflow,
            path: PathBuf::new(),
            cookie: 0,
        }]);
        assert!(batch.requires_rescan);
    }

    #[test]
    fn unmatched_moves_up_to_limit_keep_no_rescan() {
        let events: Vec<_> = (0..MAX_PENDING_PATHS)
            .map(|i| WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from(format!("src/{i}")),
                cookie: i as u32 + 1,
            })
            .collect();
        let batch = reduce(&events);
        assert!(!batch.requires_rescan);
        assert_eq!(batch.renames.len(), 0);
        assert_eq!(batch.touched.len(), MAX_PENDING_PATHS);
    }

    #[test]
    fn unmatched_move_burst_is_bounded_and_forces_rescan() {
        let total = MAX_PENDING_PATHS * 8;
        let events: Vec<_> = (0..total)
            .map(|i| WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from(format!("src/{i}")),
                cookie: i as u32 + 1,
            })
            .collect();
        let batch = reduce(&events);
        assert!(batch.requires_rescan);
        assert!(!batch.watcher_invalidated);
        assert_eq!(batch.renames.len(), 0);
        // Overflow sources are dropped; the rescan recovers final state.
        assert_eq!(batch.touched.len(), MAX_PENDING_PATHS);
    }

    #[test]
    fn move_to_after_overflow_is_unpaired_and_source_is_dropped() {
        let mut events: Vec<_> = (0..MAX_PENDING_PATHS)
            .map(|i| WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from(format!("src/{i}")),
                cookie: i as u32 + 1,
            })
            .collect();
        events.push(WatchEvent {
            kind: WatchEventKind::MoveFrom,
            path: PathBuf::from("src/overflow"),
            cookie: MAX_PENDING_PATHS as u32 + 1,
        });
        events.extend((0..MAX_PENDING_PATHS).map(|i| WatchEvent {
            kind: WatchEventKind::MoveTo,
            path: PathBuf::from(format!("dst/{i}")),
            cookie: i as u32 + 1,
        }));
        // Its move_to arrives, but the overflowed source was never buffered.
        events.push(WatchEvent {
            kind: WatchEventKind::MoveTo,
            path: PathBuf::from("dst/overflow"),
            cookie: MAX_PENDING_PATHS as u32 + 1,
        });
        let batch = reduce(&events);
        assert!(batch.requires_rescan);
        assert_eq!(
            batch.renames,
            (0..MAX_PENDING_PATHS)
                .map(|i| (
                    PathBuf::from(format!("src/{i}")),
                    PathBuf::from(format!("dst/{i}"))
                ))
                .collect::<Vec<_>>()
        );
        // Rename identity is lost for the overflow cookie; its move_to is
        // touched and the source path is not retained anywhere.
        assert_eq!(batch.touched, vec![PathBuf::from("dst/overflow")]);
        assert!(!batch.touched.contains(&PathBuf::from("src/overflow")));
    }

    #[test]
    fn touched_paths_are_capped_and_force_rescan() {
        let events: Vec<_> = (0..(MAX_PENDING_PATHS * 2))
            .map(|i| WatchEvent {
                kind: WatchEventKind::Create,
                path: PathBuf::from(format!("new/{i}")),
                cookie: 0,
            })
            .collect();
        let batch = reduce(&events);
        assert!(batch.requires_rescan);
        assert_eq!(batch.touched.len(), MAX_PENDING_PATHS);
    }

    #[test]
    fn many_interleaved_pairs_never_force_rescan() {
        let mut events = Vec::new();
        for i in 0..(MAX_PENDING_PATHS * 2) {
            events.push(WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from(format!("src/{i}")),
                cookie: i as u32 + 1,
            });
            events.push(WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: PathBuf::from(format!("dst/{i}")),
                cookie: i as u32 + 1,
            });
        }
        let batch = reduce(&events);
        assert!(!batch.requires_rescan);
        assert_eq!(batch.touched.len(), 0);
        assert_eq!(batch.renames.len(), MAX_PENDING_PATHS * 2);
    }
}
