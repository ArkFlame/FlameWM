V21-DONE
# L148-start-menu-icons

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs, async_projection/**. Re-read before edit; never revert committed work.

## Mission
Start menu open: icons for visible rows load once and stay bound across search narrowing; no re-raster for rows whose key is unchanged; cite file:line.

## Evidence

- `async_projection/start_view.rs:332-358`: rail search projection no longer bumps the Start icon epoch on every refinement.
- `app/start_view.rs:59-64`: the epoch advances only when `start_icons_stale` marks a genuine icon invalidation/rebuild.
- `async_projection/icon_binding.rs:335-345`: when the unchanged visible key is still pending, its binding is refreshed to the current generation/epoch before the duplicate request is skipped. Its completion remains valid; changed key or generation follows the normal new-request/rebind path.

## Status

Landed, source-only. Changed files:
- `crates/flamewm-shell/src/app/start_view.rs` — scope epoch advancement to explicit stale-icon recovery.
- `crates/flamewm-shell/src/async_projection/start_view.rs` — remove per-search-projection epoch churn.
- `crates/flamewm-shell/src/async_projection/icon_binding.rs` — preserve live binding when coalescing unchanged pending icon requests.

Blockers: no builds, tests, runtime, or git operations permitted; compilation/runtime behavior remains unverified.

Next worst issues: verify lifecycle transitions that replace/rebuild the Start model consistently set `start_icons_stale`; confirm completion delivery and slot reuse under real search refinement.

Future acceptance observations (not tests): opening Start resolves each visible icon once; narrowing search preserves same-key raster/completion; a row whose slot key changes rejects the old completion and binds/requests the new key; theme/index invalidation reloads current visible rows.
