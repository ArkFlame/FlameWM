# w21 — flamewm-terminal RSS audit

Scope: `crates/flamewm-terminal`, read from the shared checkout at audit time. No `cargo`, no
build, no runtime measurement in this unit. The only measured numbers are the prior scrollback
run in `docs/TERRA_RESULTS.md:281-289`; everything else is a static bound check against current
source. No production edits were made (0 of the allowed 3): each asked mechanism already has one
append/free owner and either a hard cap or a parked wait. The one open byte dimension is recorded
below and belongs to the wave4/y02 design, not to this audit.

## Ranked findings (largest retained bytes first)

| # | Area | file:line | Retained bytes | Finding | Change | Risk |
|---|---|---|---|---|---|---|
| 1 | Scrollback ring | `screen.rs:48-49,97,258-280`; `store.rs:126,145,160-161` | Up to about 62 MiB extra at the 1,000,000-line setting (measured, `TERRA_RESULTS.md:284-289`); default 10,000 lines | Hard line cap enforced once in `push_history_into`; packed/trimmed forms reduce per-line cost; byte dimension still unbounded by design | none (audit only) | A user may set 1,000,000 lines and retain roughly 62 MiB per pane; per-byte eviction is planned in wave4/y02 step 2, not implemented here |
| 2 | Per-tab baked rows | `app.rs:145,207`; `view.rs:235-257`; `tabs.rs:49-60`; `layout.rs:470-499`; `grid.rs:170-202` | Active-tab rows only (roughly rows × cols × run size); capped by grid size | `pane_runs` entries removed on tab close, on pane removal, and retained to the active tree every frame; scratch `stale`/`changed`/`inputs`/`composed` Vecs reused, not grown per frame | none (audit only) | Inactive tabs rebuild on switch (CPU tradeoff for the memory bound); no unbounded growth over open/close cycles |
| 3 | PTY output in flight | `session.rs:173-183,189-279`; `wake.rs:11-13,18-41` | 16 KiB read buffer + 32 KiB batch + at most 4 MiB queued per tab; 256 KiB parsed per dispatch | Reader pauses at `MAX_QUEUED_BYTES`; batches recycled through a channel; `OUTPUT_BUDGET` re-arms the wake after a flood | none (audit only) | Backpressure fills the PTY and blocks the child by design; no heap growth under `cat`-style floods |
| 4 | Command suggestion store | `suggest.rs:18,60-61,136-162,451-467,550-565` | At most 8,000 commands before prune (4,000 after), each ≤ 4,096 bytes; read buffer cleared per sync | `MAX_COMMAND_BYTES` rejects long commands, `MAX_COMMANDS` prunes the trie, `read_buf` reused across once-per-second syncs | none (audit only) | A very large shell history is seeded once at open; bounded afterwards |
| 5 | Text/box glyph cache | `glyphs.rs:24-67,70-96`; `render-core/src/glyphs.rs:129,204` | Zero heap per box glyph in this crate; render-core glyph cache capped at 8 MiB / 1,024 entries | Terminal computes box/block glyphs into a fixed four-arm stack `Rects`; no font glyph cache lives in `flamewm-terminal`. The raster cache is owned by `flamewm-render-core` and already byte-bounded | none (audit only) | Cross-crate cache is outside this unit's ownership; a change there is wave3/x03 work |
| 6 | Idle wakeups | `session.rs:210-228`; `app/scroll.rs:10-34`; `main.rs:99-120,225-240,306-379` | No retained bytes; one parked reader thread per tab | Idle reader blocks in `poll` with no timeout, wake coalesced to one byte per 16 ms frame, glide ticker parks on `recv`, startup trims heap once after 10 s, settings fetch has a 2 s budget | none (audit only) | Optional profiler thread wakes at its configured interval; no periodic wake in the default idle path |

## Detail on the four asked areas

**Scrollback bound.** `Screen` owns `scrollback: VecDeque<History>` and `scrollback_limit`
(`screen.rs:48-49`). Both producers — the resize drain and live `scroll_up` — call the single
`push_history_into` helper (`screen.rs:258-280`), which appends, drops the front once when the
count exceeds the limit, and bumps `scrollback_drops`. `CSI J` mode 3 clears the ring and bumps
the same counter (`screen.rs:982-985`); RIS reset rebuilds `Screen` with the same limit
(`screen.rs:1085-1090`). Config default is 10,000 lines with a hard clamp of 1,000,000
(`store.rs:145,160-161`). Retained lines use the smaller of three forms — plain cells, one-style
text, or text plus style runs (`screen/history.rs:10-32`), and trailing default blanks are trimmed
before packing (`screen/cell.rs:46-53`). Cap tests cover live scroll, resize drain and the
compressed/blank-trimmed ring (`screen/tests/mod.rs:245-283`). Open gap: `History::charged_bytes`
(`screen/history.rs:119-127`) exposes an exact per-line byte charge, but no caller enforces a byte
budget; the typed `Scrollback` facade with line + byte budgets is planned as wave4/y02 step 2
(`docs/swarm/wave4/y02-terminal-scrollback-ram-design.md:89-92`). This audit does not pre-empt that
owner's edit.

**Glyph cache bounds.** `glyphs.rs` maps box/block characters to at most four rectangles held in a
fixed-size stack array (`MAX_RECTS = 4`, `glyphs.rs:70-96`); the dispatcher is a direct `match`
(`glyphs.rs:24-67`). There is no per-cell or per-glyph allocation and no glyph map in this crate,
so there is no cache to bound here. Font coverage rasterisation lives in
`crates/flamewm-render-core/src/glyphs.rs`, where `GLYPH_BYTE_CAP` is 8 MiB and `CACHE_LIMIT`
is 1,024 entries (`render-core/src/glyphs.rs:129,204`); that is a different unit's file.

**Per-tab buffers.** `App::pane_runs` (`app.rs:145`) holds one `RunCache` per visible pane.
`close_tab` retains only surviving ids and shrinks the map (`tabs.rs:49-60`), `remove_pane`
removes the id and shrinks when the tab goes vacant (`layout.rs:480-499`), and every grid frame
retains only ids in the active tree (`grid.rs:170-202`). Row scratch buffers are resized in place
(`view.rs:290-292`, `grid.rs:160-169,205-211`). The PTY reader keeps a 16 KiB read buffer and one
batch at a time, with a 4 MiB in-flight cap and a recycle channel (`session.rs:175-183,203-272`).
The command trie prunes at twice its 4,000-command limit and rejects commands over 4,096 bytes
(`suggest.rs:18,60-61,136-162`).

**Idle wakeups.** The reader's `poll` timeout is `None` when no wake is owed
(`session.rs:223-228`), so an idle tab parks its thread. Wake bytes are coalesced to one per 16 ms
frame while output is owed (`session.rs:172-173,210-216`), and a full dispatch parses at most
256 KiB before re-arming (`wake.rs:11-13,26-40`). The glide ticker receives on a channel rather
than polling (`app/scroll.rs:12-34`). The UI wake socket is drained to `WouldBlock` and the
controller then blocks (`main.rs:225-240`). The only periodic threads are an optional profiler
(`main.rs:109-119`) and a one-shot 10 s heap trim (`main.rs:99-108`); settings fetch retries under
a 2 s budget (`main.rs:306-309,368-379`).

## Reference precedent

- `.vendor/terminator-master/terminatorlib/config.py:248-249` — default `scrollback_lines = 500`,
  `scrollback_infinite = False`.
- `.vendor/terminator-master/terminatorlib/terminal.py:911-915` — resolves that pair to
  `vte.set_scrollback_lines(-1)` only for the explicit infinite sentinel, otherwise to the
  configured count.
- Choice: keep FlameWM's explicit line-count bound, with no infinite mode, since unbounded
  retention defeats the RAM goal. No vendor code, GTK dependency or asset is copied. The packed
  history round-trips through `cells_into` (`screen/history.rs:129-144`), so existing pixels stay
  identical.

## Verification status

No production edits, so there is nothing to mark UNBUILT. No tests were run: `cargo`, builds and
git are forbidden for this worker. All bounds above are from source read in this checkout; the
62 MiB figure is the prior measurement in `TERRA_RESULTS.md`, not a new run.
