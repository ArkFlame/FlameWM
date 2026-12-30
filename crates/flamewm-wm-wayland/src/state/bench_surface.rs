//! Surface-to-window lookup on the commit path.

use std::collections::{BTreeMap, HashMap};
use std::hint::black_box;

use super::{CachedSurfaceWindow, SurfaceWindowCache, SurfaceWindowLookup};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_surface_lookup() {
    for n in [8_usize, 200] {
        let list: Vec<(u64, u64)> = (0..n as u64).map(|id| (id, id * 7919)).collect();
        let hash: HashMap<u64, u64> = list.iter().map(|&(id, key)| (key, id)).collect();
        let tree: BTreeMap<u64, u64> = list.iter().map(|&(id, key)| (key, id)).collect();
        let mut cache = SurfaceWindowCache::<u64>::default();
        for &(id, key) in &list {
            cache.insert(
                key,
                CachedSurfaceWindow {
                    window: Some(id),
                    model_revision: 1,
                    managed_count: n,
                    pending_associations: 0,
                },
            );
        }
        let key = (n as u64 - 1) * 7919;
        harness::bench("surface_lookup", "current_cached", n, || {
            black_box(matches!(
                cache.get(&black_box(key), 1, n),
                SurfaceWindowLookup::Hit(_)
            ));
        });
        harness::bench("surface_lookup", "stale_then_rescan_insert", n, || {
            if cache.get(&black_box(key), 2, n) == SurfaceWindowLookup::Miss {
                let window = list.iter().find(|e| e.1 == key).map(|e| e.0);
                cache.insert(
                    key,
                    CachedSurfaceWindow {
                        window,
                        model_revision: 1,
                        managed_count: n,
                        pending_associations: 0,
                    },
                );
            }
        });
        harness::bench("surface_lookup", "linear_scan", n, || {
            black_box(list.iter().find(|e| e.1 == black_box(key)));
        });
        harness::bench("surface_lookup", "reverse_scan", n, || {
            black_box(list.iter().rev().find(|e| e.1 == black_box(key)));
        });
        harness::bench("surface_lookup", "plain_hash", n, || {
            black_box(hash.get(&black_box(key)));
        });
        harness::bench("surface_lookup", "btree", n, || {
            black_box(tree.get(&black_box(key)));
        });
        // Every variant above and below finds the same window id.
        let want = Some(n as u64 - 1);
        assert_eq!(hash.get(&key).copied(), want);
        let keys: Vec<u64> = list.iter().map(|e| e.1).collect();
        assert_eq!(keys.binary_search(&key).ok().map(|at| list[at].0), want);
        harness::bench("surface_lookup", "sorted_keys_binary_search", n, || {
            black_box(
                keys.binary_search(&black_box(key))
                    .ok()
                    .map(|at| list[at].0),
            );
        });
        assert_eq!(
            keys.iter().position(|&k| k == key).map(|at| list[at].0),
            want
        );
        harness::bench("surface_lookup", "soa_position", n, || {
            black_box(
                keys.iter()
                    .position(|&k| k == black_box(key))
                    .map(|at| list[at].0),
            );
        });
        assert_eq!(
            list.get((key / 7919) as usize)
                .filter(|e| e.1 == key)
                .map(|e| e.0),
            want
        );
        harness::bench("surface_lookup", "direct_index", n, || {
            let key = black_box(key);
            black_box(
                list.get((key / 7919) as usize)
                    .filter(|e| e.1 == key)
                    .map(|e| e.0),
            );
        });
        assert_eq!(
            list.chunks(8)
                .find_map(|c| c.iter().find(|e| e.1 == key))
                .map(|e| e.0),
            want
        );
        harness::bench("surface_lookup", "chunked_scan", n, || {
            black_box(
                list.chunks(8)
                    .find_map(|c| c.iter().find(|e| e.1 == black_box(key))),
            );
        });
    }
}
