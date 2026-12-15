V21-OPEN
# L621 settings slider percent label

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths (taskbar projection, hover, paint); no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads (ui/shell/panel*.html, per-app templates). Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: verify every slider row shows a percent/value label that updates while dragging; add where missing using the existing label node projection.

## Source evidence

- `src/app_impl_3.rs:217-234`: `sync_glass_slider` formats and projects each slider's value node.
- `src/app_impl_1.rs:397-407`: every valid Motion sample updates the drag preview and immediately calls `sync_glass_slider`.
- `src/app_impl_3.rs:259-274`: `sync_glass_rows` projects the authoritative or preview value for every entry in `GLASS_SLIDERS`.
- `src/app_impl_3.rs:192-200`: animation-speed slider projection updates its value label; `src/view.rs:112` registers the node.
- Read `src/sliders.rs`, `src/app_impl_1.rs`, `src/app_impl_3.rs`, `src/view.rs`, and `ui/settings.html`. The glass labels use `slug-value` targets; no missing label/update path was found in the inspected flow.

## Result

- Status: partial (no code change; mission left open because current source shows the requested label/update behavior already wired).
- Files changed: this unit file only — records source evidence and outcome.
- Blockers: none; no defect found after reading the slider configuration, drag handler, projection and registered label target.
- Next worst problems found: none within the bounded slider-label inspection.
- Future acceptance observations: each displayed slider row has a value target; initial projection reflects current setting; every drag Motion visibly refreshes that target; release leaves it consistent with the settled value.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`.
- Checks: none run, as required.
