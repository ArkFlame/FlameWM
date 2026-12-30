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
    }
}
