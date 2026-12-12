V21-DONE
# L77-notification-lazy-center

## Ownership
Sole writer: crates/flamewm-shell/src/notification_host.rs (and notification_center.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
NotificationHost::connect eagerly creates and projects both toast and center surfaces; create the center lazily on first bell open and tear it down on close or after idle; keep toast behavior and ordering. Wire every caller that assumed the center exists.

## Handoff sections
9 (G01)

## Evidence

- Route: `All FlameWM work` → `flamewm-source-first`; this source-backed efficiency/lifecycle
  change also used `flamewm-rust-systems` and `flamewm-reference-mining`; `no-adhoc-scripts`
  loaded for the source-only tool constraint.
- Contract/source read: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12,
  `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `scripts/version` (read only),
  `crates/flamewm-shell/src/startup.rs`, `crates/flamewm-ui-x11/src/surface_runtime.rs`,
  and the assigned host/center sources.
- Data flow: `startup.rs` connects the host once and sends all surface events to
  `NotificationHost::handle_event`; no other production caller requires a center surface.
  The host tick needs only toast projection while the center is closed.
- Reference search: searched `.vendor/plasma-workspace` for notification/center QML; found no
  relevant lazy notification-center lifecycle implementation. No vendor behavior was used;
  revision/license provenance is therefore not applicable.

## Status

- Status: landed useful source change; uncompiled and untested as required by the source-only brief.
- Files changed:
  - `crates/flamewm-shell/src/notification_host.rs` — defer center creation until bell open and
    destroy its runtime surface on close; toast setup and projection remain in `connect`.
  - `docs/fusion/v21-units/L77-notification-lazy-center.md` — record route, evidence, outcome, and
    deferred acceptance observations.
- Blockers: compilation/runtime behavior cannot be verified under the explicit source-only ban.
- Next worst source-confirmed problem: the center's saved position is derived from the startup
  output snapshot; later display topology/geometry changes do not reposition it.
- Future acceptance observations (not tests): opening creates one correctly styled center with
  current settings and backdrop; closing destroys it and releases pointer grab; repeated
  open/close has no stale surface/events; toast display/order, focus, Escape, outside-press latch,
  active actions, and settings updates remain unchanged; verify placement after output changes.
