V21-DONE
# L33-icons-fonts-clipboard

## Ownership
Icon/theme/font caches (crates/flamewm-icons*, theme loaders), clipboard handling, startup/autostart, lock surface lifetime, screenshot/recording privacy paths (find owners).

## Mission
Bound and key caches by theme/font/scale generation, no synchronous disk/readback on hot paths, bounded clipboard I/O, lock-surface teardown, screenshot/recording privacy checks. Source-confirmed findings only; land code.

## Handoff sections
9, 11 (G03, G06, extras)

## Evidence

- Route: `flamewm-source-first` (required for FlameWM work), `flamewm-rust-systems` (Rust ownership/events), `flamewm-reference-mining` (reference-first check). Read the workspace handoff, architecture, harness/routes and agent contracts before source inspection.
- The V21 source-only contract prohibits compiling, tests, runtime actions, Python, and Git. `scripts/version` itself invokes Python, so the workspace version was not evaluated.
- Current icon path: `crates/flamewm-shell/src/icon_loader.rs` resolves asynchronously on one worker, bounds its request/result channels and retry/pending sets, and rejects stale generations. `crates/flamewm-shell/src/async_projection/icon_cache.rs` bounds cache count and pixel bytes with LRU eviction; settings/index changes invalidate it through `crates/flamewm-shell/src/app/settings.rs` and `crates/flamewm-shell/src/app/icons.rs`.
- Current clipboard path: `crates/flamewm-wm-wayland/src/protocols/clipboard.rs` caps selections at 1 MiB, reads nonblocking in 256 KiB turns with a two-second timeout, caps history to 20 entries/8 MiB, and bounds paste writers/time. Password-manager MIME hints prevent recording; lock clears history and prevents listing/reselection (`crates/flamewm-wm-wayland/src/session_lock.rs`). Shell displays only IDs/previews (`crates/flamewm-api/src/clipboard.rs`, `crates/flamewm-shell/src/clipboard_list.rs`).
- Reference-first check: no `.vendor/**` files were present in the checkout; cloning was unavailable under the strict tool contract, so no vendor precedent was used.
- Source-confirmed defect: `crates/flamewm-wm-wayland/src/font.rs::with_glyphs` keyed rasterized glyphs by rounded quarter-pixel size but rasterized at the unrounded `px`; distinct sizes in one quarter-pixel bucket therefore returned whichever size populated that character first. Key now uses `px.to_bits()`, matching the exact rasterization input. Caller `crates/flamewm-wm-wayland/src/render/titlebar.rs` uses one fixed titlebar size, while the public helper accepts other values.
- Clipboard path reviewed directly: `protocols/clipboard.rs::{TextHistory::push, TextSlot::complete, TextPersistence, State::read_client_selection, State::start_text_read}` maintains byte/history caps and selection generations. Read source beyond the earlier summary: no additional defect confirmed.
- Icon path reviewed directly: shell `icon_loader.rs::{refresh_icon_index, resolve_icon_raster, PendingSet}`; raster LRU `async_projection/icon_cache.rs::{get, insert, compact_order}`; theme file index `icon_theme/file_index.rs::{get, path, IconFileBuilder::push}`; directory watcher `icon_theme/watch.rs::{capture, changed}`. No additional actionable defect confirmed.

## Status

V21-DONE (source fix landed; uncompiled and untested).

## Files changed

- `crates/flamewm-wm-wayland/src/font.rs` — keyed glyph cache by exact rasterization size to prevent quarter-pixel aliasing.
- `docs/fusion/v21-units/L33-icons-fonts-clipboard.md` — recorded specific source review, fix, evidence and deferred acceptance.

## Blockers

- Required source-only policy forbids build/test/runtime verification; no tests were authored or run.
- Workspace version not read because the version script invokes forbidden Python.
- `.vendor/**` was absent; reference cloning was unavailable because Git is prohibited.

## Next worst problems found

- Continue screenshot/recording privacy checks, startup/autostart and lock-surface lifetime; those owner paths were not inspected in this slice.
- Inspect font resource teardown and theme/cache identity beyond the reviewed paths.
- Consult `.vendor/**` if a reference corpus becomes available; none was present here.

## Future acceptance observations (not tests)

- Verify icon cache invalidation on theme/font/scale/output changes and that stale asynchronous results cannot repaint a replacement target.
- Observe repeated clipboard reads of oversized, stalled, non-UTF-8, sensitive and locked-session selections; memory and event-loop work remain bounded and history is unavailable while locked.
- Verify lock/unlock surface teardown and screenshot/recording privacy behavior across both backends, including error and cancellation paths.
- Confirm titlebar glyph metrics/coverage do not alias across distinct pixel sizes; separately inspect privacy, startup and teardown paths in a permitted source-only slice.
