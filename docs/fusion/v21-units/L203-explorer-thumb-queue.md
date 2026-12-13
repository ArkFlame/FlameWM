V21-DONE
# L203-explorer-thumb-queue

## Ownership
May edit crates/flamewm-explorer/src/thumbs.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Thumbnails: prioritize visible rows, cap concurrent decodes to 2, drop queue entries for rows scrolled away; cite file:line.

## Evidence

- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `lean-code` and `no-adhoc-scripts` loaded for this
  unit; `docs/fusion/V21-HANDOFF.md` sections 3-12 and `docs/ARCHITECTURE.md` were read.
  `scripts/version` was inspected but not run because it invokes Python, which this brief
  forbids.
- Mission clause 1 (visible rows first): `crates/flamewm-explorer/src/app/projection.rs:983-994`
  enqueues only `in_view && !hidden` misses, and the projection walk produces them in row
  order, so the FIFO queue is already visible-row first and off-view rows never enqueue.
- Mission clause 2 (cap concurrent decodes at 2): `crates/flamewm-explorer/src/main.rs:469`
  spawns exactly one thumbnail worker, `workers.rs:70-109` decodes one key at a time, and
  `thumbs.rs` `ThumbQueue::in_flight` (around :518-521) tracks one decode. Concurrency is
  structurally 1, within the cap of 2. Reaching 2 would need a second worker spawn and
  multi-slot in-flight tracking; no measurement is possible under this brief, so the
  stricter single lane is kept rather than adding an untested parallel decode path.
- Mission clause 3 (drop rows scrolled away): `projection.rs:816-833` retains only queued
  keys still projected in visible slots; `thumbs.rs` `ThumbQueue::retain` returns the
  dropped keys, `Thumbnails::start_pass_keeping` clears their pending marks, and
  `ThumbQueue::clear` drops the queue when the window is covered.
- Landed hardening this run (source-confirmed in the current source):
  - `open_source` now caps the opened file with `Read::take(MAX_SOURCE_BYTES)`. The
    metadata gate alone can be raced by a file that grows after it, and `read_rest` would
    then read past the documented 25 MiB cap. The type/size pre-check that keeps a FIFO or
    device from blocking the worker is unchanged.
  - `fit_canvas` no longer falls back to `centre_on_canvas(source)` when `scale_rgba`
    fails: `centre_on_canvas` requires the image to fit, so an oversized source would
    underflow its offsets and panic. It returns an empty canvas instead, which the
    pipeline caches as a failure so the row keeps its type icon.
  - `ThumbQueue::push` refuses a key whose decode is already running and not cancelled,
    so a stale pending mark cannot queue a duplicate decode. A cancelled decode stays
    replaceable, preserving the in-flight identity invariant (L140).
  - `ThumbQueue::take_next` now owns the pop/in-flight marking shared by `pop` and
    `pop_timeout`, so the two paths cannot drift apart.
- Reference-first: `.vendor/cosmic-epoch/cosmic-viewer/viewer-core/src/cache.rs` (local
  checkout, revision unknown, SPDX `GPL-3.0-only`) keeps separate `pending` /
  `pending_thumbnails` sets so one path is never requested twice; it corroborates the
  push-side duplicate guard. No code was copied. `.vendor` does have content in this
  checkout.

## Delivery

- Status: landed (source-only; nothing compiled or tested).
- Files changed:
  - `crates/flamewm-explorer/src/thumbs.rs` - bounded source handle, panic-free failed
    scale fallback, no duplicate in-flight enqueue, shared pop/in-flight helper.
  - `docs/fusion/v21-units/L203-explorer-thumb-queue.md` - this record.
- Blockers: none for this unit. No build, test or runtime check is permitted here.
- Next worst source-confirmed problems: the queue keeps old FIFO order for jobs that stay
  visible, so scrolling back can decode the newly exposed top row after rows below it
  (needs a ranked retain in `projection.rs`); `thumb_pass_changed` keys only on first row
  and count, so a glide offset that hides a boundary row can leave its job queued until
  the next row change.
- Future acceptance observations (not tests): rapid scrolling should show visible rows
  first; queue entries for rows that leave view should be discarded before decode;
  simultaneous active thumbnail decodes should never exceed two; a source that grows
  during a decode must stay within the byte cap; a failed scale must never panic.
