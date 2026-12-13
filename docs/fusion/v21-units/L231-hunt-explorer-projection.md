V21-DONE
# L231-hunt-explorer-projection

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer projection.rs (row cache keys, scroll window, selection pass, icon slots). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
- Read `crates/flamewm-explorer/src/app/projection.rs` in full; traced row window and cache inputs at lines 231-247, 301-321, 477-492, 765-900, and icon-slot handling at 923-993.
- Caller/model traces: `app/navigation.rs:95-115` (`origin`, `entry_at`, visible rows); `app/input.rs:63-74,77-90,519-523` (selection sampling, revision, worker wake); `app/scroll.rs:76-90,114-126` (resize and scroll totals); `main.rs:311-376,560-678` (app state and projection dispatch); `lib.rs:69-73,83-95,290-356,576-613,904-944` (row mapping, entries, listing/revision/filter semantics); `thumbs.rs:691-761` (pending queue retention); `main.rs:729-745` (icon choice).
- `.vendor` glob inspection returned no files; no relevant local reference was available.
- Rerun: `.vendor` does have content in this checkout (54 upstream trees: cosmic-epoch, plasma-desktop, plasma-workspace, kwin-master, labwc, icewm, gamescope, …). Route `flamewm-source-first` and `flamewm-rust-systems` loaded. No upstream code or precedent was used for the fixes below: they are cache-key and coordinate-domain corrections verified against this repository's own callers (`scroll.rs`, `navigation.rs`, `input.rs`, `workers.rs`), so no vendor path/revision/license is claimed.

## Final
- Status: partial at the time of this run (record-only; no useful production code landed). Superseded by the defect-hunt rerun at the end of this file.
- Files: `docs/fusion/v21-units/L231-hunt-explorer-projection.md` — recorded evidence, blocker, leads, and future acceptance; `projection.rs` remains unchanged.
- Blockers: the scoped source was deeply traced, but no three projection defects could be proven from its contracts and caller data flow without assuming document persistence or unsupported event behavior. No speculative fix was applied.
- Next worst problems / concrete leads:
  - `projection.rs:850` uses the slot admission test `slot<=rows+1`, while computing indices with `row_slot_index(origin,slot)`; verify emitted slot boundaries for `rows == ROW_SLOTS` and a short final listing. `visible_rows` is clamped to `ROW_SLOTS` (`navigation.rs:110-115`), while `row_slot_index` maps slot zero to `origin-1` (`lib.rs:69-73`).
  - `projection.rs:491-492` sets the asynchronous fact window from `tab.scroll`, whereas row projection uses `origin()` and may use search results; trace the fact worker's intended coordinate domain before changing it.
  - `projection.rs:821-833` retains queued thumbnail work by window and tab revision; `Tab::apply_facts_for_sort` increments revision (`lib.rs:304-335`), so confirm cost/behavior for metadata-only revisions and search-row reorder before modifying the pass.
- Future acceptance observations: source review only; prohibited builds/tests/checks were not run. A future authorized runtime pass should exercise first/last scroll rows, filtered/search results, listing refreshes, one-row recycling with thumbnails pending, and undersized windows.

## Final (defect-hunt rerun)

- Status: landed (four source-confirmed defects fixed in the owned file; nothing compiled or tested).
- Files changed:
  - `crates/flamewm-explorer/src/app/projection.rs` — the four fixes below.
  - `docs/fusion/v21-units/L231-hunt-explorer-projection.hub.md` (new) — exact request for the `visible_rows` clamp fix in the shared `app/navigation.rs`.
  - `docs/fusion/v21-units/L231-hunt-explorer-projection.md` — this record.
- Defects fixed (line numbers after the edits, failing input):
  1. `projection.rs:22,496-497` — chrome cache key. `ChromeKey` held revision, app and four theme colours but not the window size. A leading-edge resize applies through `apply_size` without `note_state_change` (`app/scroll.rs:76-79`), and when it changes the origin `sync_scroll` starts a glide, so `project` took the rows-only fast path and left root/body size, columns, sidebar, tabs, address visibility and popup positions laid out for the old size for the rest of the glide. Failing input: resize while a glide or thumb-drag projection is running. Fix: window size is part of the key.
  2. `projection.rs:240-255,914` — thumbnail pass key. `ThumbPassKey` was keyed on `first` (which `saturating_sub(1)` makes equal for origin 0 and 1), rows, path and revision, but not the visible slot mask. A one-row scroll at the top, or a glide settling with a boundary row hidden, kept queued decodes (and pending marks) for rows no longer visible. Failing input: scroll one row from the top of an image folder, or wheel-scroll so a boundary row is visible mid-glide and hidden at rest. Fix: key on the real origin and the visible mask.
  3. `projection.rs:518-519` — metadata-fill window. It was published from raw `tab.scroll`, but the displayed range is `tab.window_start(rows)`: `tab.scroll` can exceed the listing after a resize or filter change, and during a search it is a search-result offset, not a listing index (`workers.rs:165-177` documents the range as on-screen listing indices). Failing input: resize taller at the bottom of a listing, or an active search. Fix: publish the clamped folder window.
  4. `projection.rs:498-503` — redundant per-frame work. The chrome fast path admitted only a running glide, but a thumb drag calls `set_origin`, which resets the glide (`app/scroll.rs:171-175`), and the thumb action is already exempt from the revision bump (`app/input.rs:79-90`). Every pointer motion of a thumb drag re-projected the whole chrome (theme, address bar, tabs, 32 sidebar slots, columns, status strip, popups, dialog/chooser/menu checks). Failing input: drag the scrollbar thumb. Fix: admit the fast path while `scroll_drag` is set; rows and thumb still fully reproject.
- Blockers: no cargo/rustc build, check, test, clippy, run, benchmark or git is permitted in this phase; all four changes are statically reviewed only.
- Next worst problems found (not fixed here):
  - `visible_rows` clamps to `ROW_SLOTS`, but DOM slot 0 is the glide buffer, so a 24-row window paints/handles only 23 rows, the blank bottom band is still a drop target (`navigation.rs:303-309`), and the final listing row is unreachable at the end of a listing. Exact fix requested in the hub file.
  - The glide window has one buffer slot but a wheel step leads up to three rows (`scroll::max_lead` is `2*rows`), so the entering edge can show blank rows during fast wheel glides; a real fix needs a paint/hit-test redesign.
  - The chrome fast path is still unsafe across a theme snapshot that changes colours outside the four in `ChromeKey` (L118 records this) and across uncover events.
  - Sidebar place icons write all 11 icon families per place slot on every projection; a `TYPE_ICON_SHOWN`-style cache would remove them (the row icon path already does this).
  - `context_scroll` is clamped only for display, so wheel-up after over-scrolling an open menu lags by the overshoot; the fix is in `app/input.rs`.
  - `project_chooser` sizes the app list `chooser_w-2.0`, which is negative when the window is narrower than 3 px even though `chooser_w` itself is clamped to 1.
- Future acceptance observations (not tests): resize during a glide repaints chrome at the new size; a one-row scroll at the top and a settling glide drop queued decodes for hidden rows; the fill worker receives the on-screen listing window under search and after clamped scrolls; a thumb drag repaints rows and thumb only; after the hub lands, a 24-row-height window paints and hits the same rows. Nothing was compiled, formatted by cargo, or tested.
