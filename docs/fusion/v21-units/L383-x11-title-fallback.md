V21-DONE
# L383 x11 net_wm_name fallback

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never discard error text, never change strings asserted by existing tests (rg tests first), update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-wm-x11: window title reads should prefer _NET_WM_NAME (UTF8) and fall back to WM_NAME with lossless-lossy decode, never panic on invalid UTF-8. Find the title read and fix.

## Evidence
- Route: `flamewm-source-first`, `flamewm-x11-window-manager`, `no-adhoc-scripts`; source contract and V21 handoff reviewed.
- Current source: `wm/client_state.rs::read_title` already prefers nonempty `_NET_WM_NAME`, falls back to `WM_NAME`, and uses `String::from_utf8_lossy`; the snapshot path in `ports.rs::finish_window` fell back only when the UTF-8 property was missing or its reply failed, not when it was empty.
- Reference: no vendor precedent consulted; this was a local source-contract defect.

## Completion
- Status: landed (source-only; unverified).
- `crates/flamewm-wm-x11/src/ports.rs`: request legacy `WM_NAME` alongside `_NET_WM_NAME`; use it when the UTF-8 title is absent or empty, propagating fallback reply errors through existing classification.
- `docs/fusion/v21-units/L383-x11-title-fallback.md`: recorded source evidence and completion.
- Blockers: builds, checks, tests, runtime execution, and git operations were explicitly prohibited.
- Next worst source-confirmed problems: none assessed beyond this title path; follow-up should inspect the wider X11 snapshot consumers for property-validation and error semantics.
- Future acceptance observations (not tests): snapshot title selection uses nonempty `_NET_WM_NAME` first, empty/missing primary falls back to `WM_NAME`, invalid bytes decode without panic, and title refresh notifications remain coherent.
