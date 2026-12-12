V21-DONE
# L45-renderer-shared-cache

## Ownership
flamewm-render-* text/icon/geometry caches.

## Mission
Bounded text/icon/geometry caches keyed by theme/scale/font generation; no redraw on unchanged layout; teardown.

## Handoff sections
9 (G03)

## Evidence

- `Cargo.toml`: workspace version `0.2.48`, Rust MSRV `1.89`; `scripts/version` invokes Python and was not run under the source-only/Python ban.
- `docs/fusion/V21-HANDOFF.md` sections 3–12 and section 9 (G03): source-only, bounded cache and teardown requirements; checks and tests prohibited.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Scope route: V21 unit L45; no shared hub or architecture exception was needed.
- `crates/flamewm-render-x11/src/text_mask_cache.rs`: text-mask LRU budgets only mask payload bytes while each entry owns a key in both its hash map and recency index; zero-length masks could bypass the byte limit.
- `crates/flamewm-render-x11/src/text_shadow_cache.rs`: shadow LRU similarly budgets only pixel bytes while duplicating key strings in its map and recency index.
- `crates/flamewm-render-x11/src/xft/backend_mask.rs`, `backend.rs`, `backend_measure.rs`, `app/render/text_shadow.rs`: active cache population and lookups; text measurement already avoids caching strings above 256 bytes and invalidates advances when font family changes.
- Reference-first inspection: `.vendor/kwin-master/src/scene/shadowitem.cpp` and `.vendor/kwin-master/src/shadow.cpp`; no mechanism was adopted. Exact upstream revision/license were not established because no Git commands are permitted.

## Status

- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-render-x11/src/text_mask_cache.rs` — cap retained entries at 4096 and skip storing keys over 256 combined family/text bytes, in addition to the existing pixel-byte budget.
- `crates/flamewm-render-x11/src/text_shadow_cache.rs` — apply the same key and entry bounds while preserving displaced-image teardown and pixel-byte eviction; saturating budget addition prevents capacity-check overflow.
  - `docs/fusion/v21-units/L45-renderer-shared-cache.md` — record evidence, implementation, limits, and future acceptance observations.
- Blockers: no compilation, tests, runtime, profiling, or Git inspection was allowed; external font/theme cache generation beyond the existing family/size/weight key was not changed.
- Next worst problems found: the two caches duplicate owned key strings in their recency indexes, and byte budgets still do not account precisely for allocator/map overhead; the added entry/key caps bound those costs but do not measure them.
- Future acceptance observations (not tests): churn beyond 4096 distinct short runs remains bounded; zero-byte and overlong-key inserts do not grow cache state; font/theme changes retain correct cache identity and teardown frees server-side shadow resources.
