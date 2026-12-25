# Start menu rows go blank on Up/Down (round 223a)

Status: no definite cause by static trace. No code changed.
## Key path (read)
- Down/Up: `app/start_view.rs:443` `move_start_selection` sets highlight only.
  Highlight paint writes slot background/border, never label text
  (`async_projection/start_view.rs:925-933`, `projection/start.rs:281-308`).
- Edge step scrolls: `app/start_view.rs:507` -> `scroll_start_list` (711-740)
  -> `project_start_window` (744-799) -> `project_app_window`
  (`async_projection/start_view.rs:719-854`). Text and icons are written only there.

## Verdicts
- a) off-by-one / clamp: NOT DEFINITE. `start_scroll_max` (`projection/start.rs:570`) and
  `visible_range` (`flamewm-ui-core/src/virtual_list.rs:31-45`) agree. Two row counts
  remain: `async_projection/start_view.rs:730` (`rows.len()`) and `app/start_view.rs:814`
  (`start_program_row_count`).
- b) skip gates: `icon_binding.rs:224-251` and `:422-428` look sound. `:430` paints an
  empty image on a miss, so icons blank until a completion arrives.
- c) colour: REFUTED. Fill is translucent accent (`projection/start.rs:286-290`).
  `ui/shell/*.css` `.start-app` (line 116) has no selected-row colour rule.
- d) async icon miss: PARTLY. Request only when `loader` is Some (`icon_binding.rs:432`).
  `app/start_view.rs:762` passes `self.icon_loader.as_mut()`; None means no retry.
- e) damage: `damage.rs:910-923` bumps `revision`, not `layout_revision`; `layout.rs:496-548`
  patches boxes only. Labels are flex children (not isolated): not proven to blank text.

## Five spots and probes
1. `async_projection/start_view.rs:748-763` window. After line 764 add
   `eprintln!("start-probe first={first} last={last} rows={} scroll={scroll_rows} rh={row_height}", rows.len())`.
2. `async_projection/start_view.rs:826-831` `None` arm (label "", slot hidden). Count
   None arms per call (`blanks=`). Non-zero with 8+ rows means a bad window.
3. `async_projection/start_view.rs:730` vs `app/start_view.rs:814`. Log both counts
   in one call; a mismatch means wrong slot mapping.
4. `async_projection/icon_binding.rs:432`. Log `loader.is_some()` at `app/start_view.rs:762`
   on the scroll path.
5. `async_projection/start_view.rs:737-745` zero-height fallback. Log when `row_height == 0`
   fires after an Up/Down.

## Repro at 09:00
- Open Start, press Down past row 8, then Up; capture with the shot script.
- Grep stderr for `start-probe`; read each PNG; record blank slot and first/last.

## Round 226a static verdicts (no code changed, no cargo run)
- Counts: `project_app_window` uses `start_program_rows(..).len()`; `scroll_start_list` uses
  `start_program_row_count`. Both reduce to the same ranked set: query -> `filtered_count` vs
  `filter_view` on one cache key; AllPrograms -> `applications().len()` vs `results_view()`
  (sorted permutation, assumed full); category -> same bucket predicate. NOT DEFINITE: no
  mismatch found. Verify `sorted` is a full permutation if the probe shows a gap.
- Window math: `visible_range` (`virtual_list.rs:31-45`) with aligned offset gives exactly
  `first..first+8` while `N-first >= 8`; `start_scroll_max` clamps identically. N == 8, N == 9,
  N < 8 and last-row wrap are consistent. NOT DEFINITE.
- Labels: every App row calls `text_ref(label)` unconditionally (`async_projection/start_view.rs`
  ~809-815). Icon-binding misses only blank the ICON image, never the label. So suspect (1)
  cannot explain text going blank; it can explain missing icons only.
- Completion path (`app/icons.rs:143-304`): Start key match -> `apply_icon_result` paints and
  `need_submenu` redraws. Stale key -> `apply_cached_binding` repaints only if the bound key is
  cached. Slot indices are stable (`StartSlot(index)`), so a completion never lands on a moved
  slot. Pending-but-rebound keys re-request, and a stale completion still fills the cache.
  Damage is covered by `redraw`. NOT DEFINITE.
- `loader None`: `ensure_loader` runs on every window projection; None lasts only the 2 s retry.
- Verdict: no definite defect. The label blank must come from runtime window or hidden-slot
  state; only the 09:00 probe can show it.
