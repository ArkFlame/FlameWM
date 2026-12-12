V21-DONE
# L165-explorer-selection-paint

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs (re-read; recently changed) . Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer selection change: repaint only rows whose selected state flipped (use ROW_WRITTEN slot map), not the full window.

## Evidence

- `crates/flamewm-explorer/src/app/input.rs:63-75` captures selection flags for visible row slots.
- `crates/flamewm-explorer/src/main.rs:560-612` routes changed marquee coverage to `project_rubber_step`, bypassing the full projection.
- `crates/flamewm-explorer/src/app/projection.rs:45-52,378-401,831-895` tracks written row identities and performs differential selection paint. The incremental paint now verifies the `ROW_WRITTEN` slot identity before changing its background, so a recycled slot is not repainted as though it still contains the current index.
- `.vendor/**`: no local reference files found; no upstream precedent used.
- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded; source-only inspection and implementation. `lean-code` and `no-adhoc-scripts` loaded.

## Completion

- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-explorer/src/app/projection.rs` — gate differential selection background writes on the current `ROW_WRITTEN` slot identity.
  - `docs/fusion/v21-units/L165-explorer-selection-paint.md` — record source evidence, route, completion, constraints, and future acceptance.
- Blockers: compilation and tests explicitly prohibited by the brief.
- Next worst problems found: ordinary non-marquee selection changes still go through `project` and rewrite the full row projection; this unit's assigned change only covers marquee selection.
- Future acceptance observations (not tests): on X11 and Wayland, marquee selection should repaint only visible rows whose selected state flipped; recycled slots must remain unchanged until their current entry is projected; selected count should update only when its value changes; list/grid, modifiers, scroll, cancel/release, and filesystem changes must preserve correct selection and paint.
- Verification: source review only; no build, test, or runtime commands run.
