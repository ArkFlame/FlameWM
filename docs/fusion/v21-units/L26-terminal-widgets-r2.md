V21-DONE
# L26-terminal-widgets-r2

## Ownership
flamewm-terminal/**, desktop widget sampling in flamewm-desktop, GameMode follow-ups in shell/desktop (resource_* in flamewm-integrations-linux remain parent-owned). Read L10 unit file.

## Mission
Terminal PTY bounded fair drain with pending wake, dirty rows/cells, scroll strips, hidden-tab paint pause with I/O drain, bounded history; then widget revision gating and IPC dedup. Land real code.

## Handoff sections
9, 11 (P01-P03, G01-G06)

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems` apply; workspace version read from `Cargo.toml` via `scripts/version`, `.opencode/ROUTES.md` and `.opencode/HARNESS.md` read. Constraints: source-only, no build/test/runtime/git, only rg/sed/Read/Edit and the owned-file formatter.
- Mission audit against current source (all previously landed, none needs a second fix):
  - Bounded fair PTY drain with pending wake: `crates/flamewm-terminal/src/session.rs:181` (`MAX_QUEUED_BYTES` in-flight cap), `session.rs:212` (`read_loop`), `session.rs:186` (`wake_due`); `crates/flamewm-terminal/src/wake.rs:15` (`OUTPUT_BUDGET`), `wake.rs:22` (`DISPATCH_TIME_BUDGET`), `wake.rs:133` (`drain_and_commit`), `wake.rs:124` (`commit_due`).
  - Dirty rows/cells: `crates/flamewm-terminal/src/screen.rs:221` (`take_dirty_into`); `crates/flamewm-terminal/src/view.rs:249` (`RunCache`), `view.rs:276` (`RunCache::update`).
  - Scroll strips: `screen.rs:471` (`scroll_up` records `scroll_shift` and rotates the damage bitmap with the content); `view.rs` rotates baked rows and rebuilds only the exposed ones.
  - Hidden-tab paint pause with I/O drain: `crates/flamewm-terminal/src/app.rs:456` (`apply_session_event`), `app.rs:525` (`shows_pane`); background output is parsed but requests no frame (`wake.rs` test `output_on_a_background_tab_does_not_request_a_frame`). Window-level obscured gating is in `main.rs`.
  - Bounded history: `screen.rs:294` (`push_history_into` evicts past `scrollback_limit`), packed lines in `crates/flamewm-terminal/src/screen/history.rs`.
  - Widget revision gating: `crates/flamewm-desktop/src/widgets/sampling.rs` (`sample_key`, `key_is_current`), `widgets/samples.rs` (`Samples::commit` bumps a generation only when drawn output changes), `widgets/render.rs` (sync key fast paths), `widgets/lifecycle.rs` (covered/game-mode suspend).
  - IPC dedup: landed by L100; no duplicate subscription was found in the owned desktop widget path, so nothing was changed there.
- This round's gap (recorded by L124 as the next worst problem): dragging a selection past the pane edge clamped at the edge instead of scrolling the view.
- Reference: no `.vendor` source was needed; the mechanism follows the existing glide ticker and scroll model in this crate.

## Status
landed (source-only; nothing compiled or tested)

## Files changed
- `crates/flamewm-terminal/src/app.rs` - `Pane::drag_pointer` and `App::drag_scroll` state, a tick now also steps a held drag, resize clears both.
- `crates/flamewm-terminal/src/app/pointer.rs` - drags record the signed pointer even outside the pane, start/stop auto-scroll, and `advance_drag_scroll` moves the view one line per tick and re-extends the selection.
- `crates/flamewm-terminal/src/app/layout.rs` - a removed pane can no longer remain the auto-scroll target.
- `docs/fusion/v21-units/L26-terminal-widgets-r2.md` - this record.

## Blockers
None for this slice. Verification (build, fmt check, tests) is deferred to the orchestrator's authorized phase.

## Next worst problems found
- Word selection does not join wrapped lines; history lines carry no wrapped-continuation flag (`docs/fusion/v21-units/L124-terminal-selection-copy.md`).
- The startup banner rebuilds its rows every frame while it is up (`crates/flamewm-terminal/src/app/grid.rs`, `banner_lines_for` call in `frame`); cache it if a profile ever shows it.
- Click counting restarts on any cell movement (`next_click_count`), so a jittery double-click can become a single click; intentional per the existing test.
- GameMode follow-ups in the shell runtime remain blocked on shared ownership (`L113-gaming-mode-ipc.hub.md`); no shell file was touched.
- `flamewm-integrations-linux` `resource_*` sampling stays parent-owned; nothing here was edited.

## Future acceptance observations (not tests)
- Drag a selection past the top edge: the view scrolls into scrollback one line per frame, the selection grows with it, stops at the oldest line, and release publishes the final span on PRIMARY; no ticker keeps running after release.
- Drag past the bottom edge: the view returns toward the live grid and stops at offset 0.
- Dragging back inside the pane stops auto-scroll; wheel scrolling during a drag cancels the glide instead of fighting it.
- Alternate screen (no scrollback) does not auto-scroll.
- Background tab output still parses and requests no frame; a fully obscured window drains output and projects once on uncover.
- No output was compiled or tested: only source reads, edits, and `rustfmt` on the owned files (formatter only, not a build).
