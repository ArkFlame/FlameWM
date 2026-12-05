# w18 result — `flamewm-explorer` RSS audit

Scope: `crates/flamewm-explorer`. Static audit only: the shared-checkout rules forbid `cargo`,
builds and Git here, so every code edit below is **UNBUILT**. Hotlist row 8
(`docs/PERF_HOTLIST.md:22`, "Explorer thumbnail/icon cache and listings") is cross-referenced, not
duplicated: the bounds below are the evidence behind that row. One new retained buffer was found
and bounded.

## Ranked retained heap (static estimates)

| # | Site | What is held | Bound / estimate | Verdict |
| --- | --- | --- | --- | --- |
| 1 | `lib.rs:169`, `lib.rs:47` | Per-tab `Vec<Entry>` listing | Up to `MAX_LISTED_ENTRIES` = 100 000 entries (`lib.rs:42`, streamed at `lib.rs:105-137`), ~80-120 B each => **8-12 MB per open tab**; hidden tabs free capacity via `release_entries` (`lib.rs:195`) | Already bounded; hotlist row 8 |
| 2 | `thumbs.rs:610-617`, `thumbs.rs:669-703` | Decoded thumbnail LRU | 256 entries / 256 KiB pixel cap (`thumbs.rs:34-36`), oversized canvas refused at insertion (`thumbs.rs:679`), hidden window drops cache after grace (`thumbs.rs:743-784`) => **<= ~256 KiB + key overhead** | Already bounded; hotlist row 8 |
| 3 | `lib.rs:167`, `lib.rs:234-251` | Per-tab navigation history | Previously one `PathBuf` per visit, never dropped: ~64-160 B x visits => **unbounded**, ~1-2 MB after 10 000 navigations and still growing | **NEW — bounded here** by `MAX_HISTORY` = 256 (`lib.rs:46`) => <= 256 paths (~16-40 KiB) per tab |
| 4 | `thumbs.rs:342-392`, `workers.rs:69-90` | Source read + RGBA decode buffers | Whole-file read only when the 64 KiB header probe cannot reject (`HEADER_BYTES`, `thumbs.rs:44`), up to `MAX_SOURCE_BYTES` 25 MiB (`thumbs.rs:30`, `335`); raster decode up to `MAX_SOURCE_PIXELS` 25 M pixels ~100 MiB (`thumbs.rs:32`, `281`). **Transient**, one in-flight decode, never retained in the cache | Largest spike; already bounded; hotlist row 8 |
| 5 | `search.rs:33`, `search.rs:161` | Search hits + directory queue | <= `MAX_HITS` 2000 hits (`search.rs:17`) at ~200-400 B => ~0.4-0.8 MB; queue bounded indirectly by `MAX_VISITS` 200 000 (`search.rs:18`, `225`) | Bounded |
| 6 | `appicon.rs:104-192` | Icon candidate paths | `icon_candidates` caps at 512 `PathBuf`s (`appicon.rs:24`, `137`) ~50 KiB; production path `resolve_icon` probes one path at a time | Bounded |
| 7 | `jobs.rs:103-122` | Undo/redo journal | <= `MAX_UNDO` 50 entries (`jobs.rs:28`), each <= 3 `PathBuf`s => <= ~25 KiB; both stacks trimmed on push | Bounded |
| 8 | `app/projection.rs:137,195,221,243` | UI projection caches | `TAB_TITLES` truncated to `tabs.len()` (`projection.rs:434`); `ROW_LABELS` indexed by slot <= `ROW_SLOTS` 24 (`projection.rs:270`); breadcrumb/menu/free-space are single-slot values | Bounded |
| 9 | `progress.rs:119-124` | Job progress snapshots | One `Snapshot` + boxed sink per in-flight job, dropped with the job | Bounded |

## Reference-first check

`.vendor/cosmic-epoch/cosmic-files/src/tab.rs:3500-3504` uses the same truncate-forward-on-visit
pattern as `Tab::visit` but keeps every older step; `.vendor/FileWheel-main/src/engine.rs` has no
thumbnail-cache precedent. Neither vendor caps navigation history, so the cap here is an explicit
RSS-safety bound rather than a copied upstream rule. `.vendor/**` is read-only evidence, never a
dependency.

## Change rows (all UNBUILT)

| file:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-explorer/src/lib.rs:46` | No bound on retained navigation paths | Add `pub const MAX_HISTORY: usize = 256` with rationale comment | UNBUILT — constant only, no behavior by itself |
| `crates/flamewm-explorer/src/lib.rs:238-251` | `history.push` grew without limit | Drain oldest steps once past the cap and shift `cursor` by the same amount | UNBUILT — back/forward now stop at 256 steps instead of the full session; visible path and all visuals unchanged |
| `crates/flamewm-explorer/src/lib.rs:375-409` | No test for the new bound | Inline `history_bound_tests`: cap retained after overflow, cursor valid, forward history still truncated on a branch | UNBUILT — test added beside the code, not run |

No dependencies added. No visual or layout data changed. No gate loosened.

## Verification

Not run: `cargo`/builds/tests are forbidden for this shared-checkout worker. The two edits and their
test are UNBUILT and must be compiled and the test run by the orchestrator after the batch lands.

PASS — the audit ranked every retained heap site in `flamewm-explorer`, confirmed the three named
areas (thumbnail LRU, listing buffers, icon caches) are already bounded and match hotlist row 8
without duplicating it, and found and bounded one genuinely unbounded buffer (per-tab navigation
history) with a small coherent edit plus an inline unit test. All three edits are UNBUILT because
builds are out of scope for this worker; the only residual risk is the 256-step back/forward limit,
which is invisible and was chosen well beyond normal navigation depth.
