V21-OPEN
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
- Reference-first check: no `.vendor/**` files were present in the checkout; no vendor precedent was available or used.
- Outcome: source inspection found these mechanisms already bounded and generation-aware. No concrete correctness/performance defect with a safe, scoped fix was confirmed; no production code was changed rather than speculate.

## Status

partial — useful code not landed; `V21-OPEN` remains.

## Files changed

- `docs/fusion/v21-units/L33-icons-fonts-clipboard.md` — recorded source evidence, constraints and remaining investigation.

## Blockers

- No source-confirmed defect was found in the inspected icon cache/loader or clipboard paths that justified a production change.
- Required source-only policy forbids build/test/runtime verification; no tests were authored or run.
- Workspace version not read because the version script invokes forbidden Python.

## Next worst problems found

- Continue source tracing of theme/font cache identity and resource teardown beyond the inspected shell icon cache; no defect established yet.
- Trace screenshot/recording privacy checks, startup/autostart, lock surface lifetime, and clipboard transfer callers to find an actionable source-confirmed gap.
- Inspect `.vendor/**` again only if it is populated in a later checkout; none was available here.

## Future acceptance observations (not tests)

- Verify icon cache invalidation on theme/font/scale/output changes and that stale asynchronous results cannot repaint a replacement target.
- Observe repeated clipboard reads of oversized, stalled, non-UTF-8, sensitive and locked-session selections; memory and event-loop work remain bounded and history is unavailable while locked.
- Verify lock/unlock surface teardown and screenshot/recording privacy behavior across both backends, including error and cancellation paths.
