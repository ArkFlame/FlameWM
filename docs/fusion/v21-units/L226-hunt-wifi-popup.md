V21-DONE
# L226-hunt-wifi-popup

## Ownership
May edit crates/flamewm-shell/src/app/control.rs network popup code (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in network popup code (secret entry, tab switching, error display). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Status: landed.
- Route: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; source-only restrictions honored. Workspace version is 0.2.48 from `Cargo.toml`. Handoff sections 3–12 and architecture contract reviewed. `.vendor/**` contains no reference files, so no precedent was used.
- `crates/flamewm-shell/src/app/control.rs:636-638`: disconnect left the in-memory secret intact, unlike helper action handling; disconnecting while a secret was entered retained plaintext. Clear it before dispatch.
- `crates/flamewm-shell/src/app/control.rs:640-649`: connect resolved visible slot IDs against an unfiltered `popover_view`, while `project_visible_rows` applies the active query; a filtered view could dispatch a different AP path for the same slot. Resolve using `network_query`.
- `crates/flamewm-shell/src/app/control.rs:656-668`: when cancel/submit arrived after the pending secret request disappeared, `network_secret_request` returned `None`; the event router then skipped its clear path and retained plaintext. Clear the value on this missing-request path.
- Files changed:
  - `crates/flamewm-shell/src/app/control.rs` — clear stale secret on disconnect/missing secret request and resolve connect slots through the filtered row projection.
  - `docs/fusion/v21-units/L226-hunt-wifi-popup.md` — record source evidence, status and deferred acceptance observations.
- Blockers: no current matching `.vendor` reference; parent-side network state has no scroll-offset field, so slot resolution uses offset zero. Source-only rules excluded compilation and tests.
- Next worst problems found: the helper-side `network.filter.clear` branch in `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` clears the filter without setting `reprojection`; outside this unit's ownership.
- Future acceptance observations (not tests): verify filtered connect actions activate the displayed AP; confirm disconnect and stale cancel/submit erase secret state; verify helper clear-filter immediately refreshes displayed rows; exercise network service loss and stale AP actions.
