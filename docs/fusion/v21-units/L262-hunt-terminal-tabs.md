V21-DONE
# L262-hunt-terminal-tabs

## Ownership
May edit crates/flamewm-terminal/src/app/tabs.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal tab model. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

### Route and source evidence

- Loaded `flamewm-source-first` and `flamewm-rust-systems` (`.opencode/ROUTES.md` maps all FlameWM work and
  Rust ownership/events to them). Read repository `AGENTS.md`, `docs/fusion/V21-HANDOFF.md`,
  `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/{README,CONTRACTS,JOBS}.md` and this unit file.
- Workspace version `0.2.48` read from `Cargo.toml`; `scripts/version` is Python-backed and was not run because
  the unit prohibits Python.
- Read the whole of `crates/flamewm-terminal/src/app/tabs.rs` (635 lines before the edits) and its callers and
  contracts: `app/{pointer,keyboard,grid,layout,preferences}.rs`, `view.rs` (`Row = Arc<[Run]>`), `pool.rs`
  (run slots per row) and `ui.rs` (`fit` merges an overflowing row's tail).
- Reference-first: searched `.vendor/**` for `tab_bar|tabbar|tab strip` (Rust/QML/C++/headers) and inspected
  `cosmic-epoch/cosmic-term/src/main.rs:3376`, which delegates its tab strip to libcosmic's
  `widget::tab_bar::horizontal`; libcosmic is not vendored and no vendored terminal implements a tab-strip
  overflow policy. No applicable path+revision+license precedent was found, so the windowing rule is local.

### Defects fixed

1. `tabs.rs:12-13,30-39,400-405,416-420` - title truncation counted Unicode scalar values while the bar is laid
   out in display cells (`bar_text_run`/`display_cells`). Failing input: a shell title of 24 CJK glyphs
   (`東京` repeated 12 times) rendered 48 cells although `TAB_TITLE_CELLS` is 24, so the label overran its own
   hit area and every following tab. `title_prefix` now cuts at 24 cells (dropping a wide glyph that would cross
   the limit) and `title_is` compares that same prefix without allocating, so the cache check stays exact.

2. `tabs.rs:193-196,219-225,530-540,568-579` - a bar rebuild (a shell title change, a tab switch) reset `hover`
   to `None`. Failing input: pointer resting on a tab while its shell title updates - the hover fill blinked off
   until the next pointer motion. The cache now keeps `hover_col` and re-resolves it against the rebuilt hit
   areas; `set_tab_hover` and `tab_hit_at` share the one `hit_at` lookup.

3. `tabs.rs:359-375,377-397` - `Rename.tab` was repaired only on `App::close_tab`. Failing input: 3 tabs, inline
   rename on tab 2, the shell in tab 0 exits (`SessionEvent::Exited` -> `App::remove_pane` ->
   `retarget_active`, `layout.rs:495`). `rename.tab` stayed 2 with `tabs.len() == 2`: the strip stayed forced
   open, no cursor was drawn and every keystroke was swallowed by the stale rename. The repair now lives in
   `retarget_active`, which every tab-removal path calls; `close_tab` no longer duplicates it (no double
   decrement).

4. `tabs.rs:15-19,41-51,266-303,452-456,476-517` - the strip advanced `col` without a bound. Failing input: 12
   tabs in an 80-column window - tabs past the edge were painted off-screen (`ui.rs::fit` then merged the row's
   tail into one pooled run) and could never be clicked. The strip now lays out every tab first and windows the
   tabs ending at the active tab inside `cols - 3` cells, always keeping the active tab and the `+` button
   visible; hit areas and drop slots carry the logical tab index, so `drop_index`/`drop_column` stay correct
   when leading tabs are hidden. The cache key now includes `cols`, so a resize re-fits the window.

### Changed files

- `crates/flamewm-terminal/src/app/tabs.rs` - cell-based title truncation, hover preserved across rebuilds,
  rename index repair moved into `retarget_active`, and a width-bounded tab-strip window.

## Status: landed (source-only; nothing compiled or tested)

## Blockers

- Source-only phase: no build, check, test, clippy or runtime was run, so these changes are not compiled or
  tested. `rustfmt --check --edition 2024` parses the file and reports no formatting diff (formatter only, not a
  compiler, no type checking).
- The windowed strip does not auto-scroll while a drag sits at its edge; a hidden tab must be activated before it
  can be a drag target.
- The active tab is always painted even when it alone is wider than the window, and inline rename text is
  neither truncated nor windowed around its cursor, so a long rename can still overrun a narrow window.

## Next worst source-confirmed problems

- `open_tab` (`tabs.rs:335-350`) leaves an inline rename on the old tab while the new tab becomes active
  (reachable by clicking `+` during a rename): keystrokes keep editing the non-active tab.
- `slice_run` (`tabs.rs:91-107`) cuts run text one character per cell; a wide glyph split by the drag marker
  would claim more cells than its text. Current marker columns always land on single-cell cells, so it is
  latent.

## Future acceptance observations (not tests)

- A wide (CJK/emoji) shell title keeps its close button and following tabs aligned with the painted cells.
- With the pointer resting on a tab, a title update keeps the hover fill.
- Rename a later tab, then exit an earlier tab's shell: the rename follows its tab or ends, never swallowing
  keys with no cursor.
- With more tabs than fit, the active tab and `+` stay visible and clickable; dragging to the right edge
  reorders up to the last shown tab; resizing re-fits the window.
