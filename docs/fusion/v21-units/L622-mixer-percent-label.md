V21-OPEN
# L622 mixer slider value label

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths (taskbar projection, hover, paint); no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads (ui/shell/panel*.html, per-app templates). Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-quick-controls mixer host: verify each volume slider row shows 'N%%' text updated on change and on drag final; add if missing.

## Evidence

- The named `crates/flamewm-quick-controls` crate does not exist in this checkout; the active
  owner is `crates/flamewm-shell`.
- `crates/flamewm-shell/src/projection/audio.rs:71-84, 112-143` projects each visible row's
  `volume_percent` into `audio-slot-N-value` as `N%`, and includes the percentage in the projection
  digest so changed values are not suppressed.
- `ui/shell/audio.html:56-57, 68-69, 80-81, 92-93` declares a value label beside each of the four
  slider rows.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:283-301` routes slider press and
  motion values and flushes the newest pending value on release; `audio_drag_flush` enqueues that
  final request. Authoritative model updates are then used by the projection above.
- `.vendor` contains no `plasma-pa` source (the available local reference directory listing did not
  include it); no upstream precedent was used.

## Completion

- Status: partial (no source defect found in the bounded active path; unit remains open).
- Files changed: this unit file — recorded current-source findings and the implementation owner.
- Blockers: runtime confirmation of asynchronous model-update/reprojection timing is unavailable
  under the source-only constraint; no claim is made about live drag behavior.
- Next worst problems found: none assessed beyond this unit's mixer-label path.
- Future acceptance observations (not tests): each visible row renders its authoritative `N%`;
  changing a slider updates that label, and releasing a drag leaves the label at the final accepted
  backend value without stale projection.
- Functions read: `project_audio_full`, `audio_drag_write`, `audio_drag_flush`,
  `route_helper_event`, `audio_pointer_request`, and `project_snapshot`.
