V21-DONE
# L125-explorer-marquee-cost

## Ownership
May edit crates/flamewm-explorer/src/app/**marquee*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code already committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Marquee: compute intersecting rows by index range arithmetic, not by scanning every entry; update selection only when the range changes.

## Evidence

- `crates/flamewm-explorer/src/lib.rs:501` already returned early for an unchanged band on a valid basis; the remaining cost was in how a changed band fetched rows.
- `crates/flamewm-explorer/src/lib.rs` `band_update`: the incremental pass called `visible_path_at` once per flipped row, and with a query each call skips from the start of the cached match index (`O(start)` each, `O(band * start)` per motion). The basis-invalid pass collected the whole window to use one range.
- Local precedent (same repository): `crates/flamewm-desktop/src/rubber.rs` keeps an `AppliedBand` basis keyed by a selection revision and flips only the old/new touched set.
- Vendor precedent: `.vendor/xfdesktop-master/src/xfdesktop-icon-view.c` (GPL-2.0-or-later; exact revision not recorded in the local archive), rubber-band motion around lines 2083-2144. It invalidates the old/new rectangle union and, when the band shrinks, removes only icons that intersect the old rectangle and no longer intersect the new one. Adapted as the symmetric difference of row spans; implemented independently, no code copied.
- Reference search: `.vendor/plasma-desktop` has no item-view rubber-band owner (only a QML folder view mention); xfdesktop is the applicable icon-view reference.

## Completion

- Status: landed.
- Changed paths:
  - `crates/flamewm-explorer/src/app/marquee.rs` (new): marquee row-span arithmetic; `clamp_span` clamps a desired inclusive span to the window, `span_diff` returns the leave/enter ranges of a band move as at most two contiguous ranges per side, `visible_paths` fetches one window slice per range. Included from `lib.rs` with `#[path = "app/marquee.rs"] mod marquee;` because ownership puts marquee files under `app/` while the band state lives in the library.
  - `crates/flamewm-explorer/src/lib.rs` (shared hub): registers the marquee module; `band_update`/`band_release` compute the window length arithmetically and fetch only the changed/band ranges, update `BandApplied` in place on a valid basis, and drop the now-unneeded `band_span`; `select_vertical_band`, `select_range_to_with_mode` and `select_all_filtered` read the cached match index by range instead of re-filtering the listing from its start.
- Blockers: none for source. Compilation, tests, clippy and formatting were forbidden by the task, so all changes are statically reviewed only.
- Next worst source-confirmed problems: `BandApplied.search` still clones the query and `drag.base` still clones on every basis-invalid motion; `visible_paths` clones one `PathBuf` per row when a leave range is large; `toggle_selection` recomputes `min()` over the whole selection on each Ctrl-click; `typeahead_match` walks `visible()` and re-tests every entry even when the match index is cached; binary-side `marquee_selected_slots`/`project_rubber_step` rescan all `ROW_SLOTS` per changed motion (bounded at 24).
- Future acceptance observations (not tests): a band drag across scroll and query changes keeps exactly the plain reference selection with no stale rows and bumps `band_epoch` only when the applied rows change; band rows under a filter resolve to the same rows as the old full-window pass; Shift range and Select All under a query select exactly the visible rows between the indexes; vertical band selection matches slots `from..=to`; watcher refresh with a small and with a huge selection behaves as before.
