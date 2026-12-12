V21-DONE
# L66-terminal-pty-paint

## Ownership
crates/flamewm-terminal/** (L26 returned without code; this is the second attempt: be concrete).

## Mission
Open the PTY read loop and the paint path. Land: (1) bounded per-wake PTY drain with a pending-wake flag so a flood cannot starve input/paint, (2) dirty-row tracking so paint only reshapes changed rows, (3) skip paint (but still drain) when the tab/window is hidden. Edit the files; list exact symbols.

## Handoff sections
9 (P01-P03)

## Evidence
- No `.vendor/**` reference was used for these edits; everything below comes from current source.
- P01 bounded drain + pending wake (already in source, verified): `session.rs` `read_loop` with `unsent`/`last_wake`, `wake_due`, `poll_budget`, `BATCH_BYTES`/`READ_BYTES`, `MAX_QUEUED_BYTES` backpressure; `wake.rs` `drain_and_commit` with `OUTPUT_BUDGET`, `DISPATCH_TIME_BUDGET` and the wake re-arm `app.wake.write(&[1])`; `OutputBacklog` round-robin per tab.
- P02 dirty rows/scroll (already in source, verified): `screen.rs` `take_dirty_into`, `take_scroll_shift`, `scrollback_drops`; `view.rs` `RunCache::update`; `ui.rs` `UiCache::project_rows`/`project_row`/`write_run` slot diffing.
- P03 hidden paint with I/O drain (already in source, verified): `main.rs` `visible` cell + `UiControllerEvent::Visibility`, commit closure skipping `project`; `app.rs` `shows_pane`, `apply_session_event`.

## Status
landed

## Files changed
- `crates/flamewm-terminal/src/app/grid.rs` - keep each pane's baked `RunCache` rows when its tab is not active: a tab switch rebuilds only the rows that changed while hidden instead of every row. Entries are still released by `close_tab`/`remove_pane`, so the map stays bounded by open panes.
- `crates/flamewm-terminal/src/view.rs` - `RunCache::update` counts rebuilt rows inside the rebuild pass instead of a second full bitmap scan per pane per frame.

## Blockers
- Source-only brief: no cargo/rustc build, check, test, clippy or fmt was run. Both edits are UNVERIFIED by the compiler and by tests.

## Next worst problems found
- No cursor blink timer exists (`cursor_shape` is static); adding one would add idle wakeups, so it was not implemented.
- `OutputBacklog::fill` drains the whole channel per wake and does a linear per-tab scan per event; bounded in practice by the reader's 4 MB in-flight cap.
- `UiCache::project_rows` still walks every pool row per dirty frame (slot comparison after the handle check is the remaining cost).
- Background-tab `RunCache` entries now stay resident while the tab is open; one baked row set per pane is far smaller than that pane's `Screen` cells.

## Future acceptance observations
- Two tabs alternating: `pane_runs[&id].rebuilt` after returning stays at the rows changed while hidden, not the full viewport.
- Resize, palette change and alternate-screen switch while a tab is backgrounded still force a correct full rebuild on return.
- Flood one tab while hidden and another visible: the visible tab stays responsive, the hidden screen catches up, no bytes are lost.

