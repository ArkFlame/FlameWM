V21-OPEN
# L684 mixer device default marker

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-quick-controls mixer: the default output/input device row should be marked (e.g. a check or 'Default' suffix) from endpoint is_default; add via existing row projection if missing.

## Evidence and outcome

- Route: `flamewm-source-first`; Rust changes would also require `flamewm-rust-systems`. Loaded both, plus `lean-code` and `no-adhoc-scripts`.
- Workspace: `Cargo.toml:5-8` identifies 0.2.48, Rust 2024, MSRV 1.89. `scripts/version` was not run because it invokes forbidden Python.
- Source scan: `crates/flamewm-shell/src/taskbar/status/audio.rs:242-260` orders default sinks first; `:555-575` carries `endpoint.is_default` into `RowSource.selected`. `:293-337` supplies the same ordered, visible rows to the popup projection.
- Existing marker: `crates/flamewm-shell/src/projection/audio.rs:31-52` includes `row.selected` in the projection digest, and `:123-139` appends ` · Default` for selected rows (including both output and input endpoints). The quick-control caller at `crates/flamewm-shell/src/quick_controls/host/projection.rs:42-54` wires this projection to the mixer surface. Template label target exists at `ui/shell/audio.html:51-55` (and corresponding slots).
- No `.vendor` precedent was needed: the current production projection already implements the requested behavior; no upstream mechanism was invented or copied.

Status: partial — no production code landed because the requested default output/input marker is already wired to `is_default`.

Files changed:
- `docs/fusion/v21-units/L684-mixer-default-marker.md` — records source evidence, existing behavior, and deferred acceptance observations.

Blockers: no source-confirmed defect in the requested marker behavior. Projection code appends ` · Default` when `RowSource.selected` is true, and endpoint row construction derives that field from `is_default`.

Next worst problems found: the template exposes a “Set as default output” action only for non-default sink rows (`crates/flamewm-shell/src/projection/audio.rs:135-139`; `ui/shell/audio.html:59`). Input default selection is not represented by an equivalent action; this is outside the requested marker change.

Future acceptance observations (not tests): show the suffix on the current default output and input; remove it from the old endpoint and show it on the replacement after an external default-device change; ensure paging/scrolling does not detach the marker from its endpoint. Nothing was compiled or tested.
