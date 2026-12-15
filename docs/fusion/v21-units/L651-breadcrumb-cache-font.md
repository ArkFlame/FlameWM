V21-DONE
# L651 breadcrumb fold cache font key

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot paths; no whitespace-only edits. Write file:line evidence BEFORE editing. If no safe change exists after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/projection.rs:757-760: the breadcrumb fold cache key ignores font settings, so a font change leaves a stale fold. Add the font size/scale value already available in scope to the cache key comparison (same struct, one extra field). Verify every constructor/comparison of that key.

## Evidence before edit

- `crates/flamewm-explorer/src/app/projection.rs:286-287`: `CRUMB_FOLD` stores
  `(PathBuf, u32, usize)`; it is the path/window-width/fold cache.
- `crates/flamewm-explorer/src/app/projection.rs:757-785`: `crumb_fold` reads the
  path and width key, calculates the fold using document layout, and writes the
  same tuple. Existing comment confirms a font-setting change leaves it stale.
- `crates/flamewm-explorer/src/app/projection.rs:526-530`: the full projection
  invokes `crumb_fold` through `self`, whose active theme projects font defaults.
- `crates/flamewm-explorer/src/theme.rs:32-34, 122-130, 237-239`: the theme
  stores the clamped `font_size_offset` and applies it to document font defaults;
  no getter currently exposes this value to the cache.
- Scope: add a read-only font-size-offset getter to `ExplorerTheme` and include
  that `i32` in the fold cache tuple/key check/write. No references or dependencies
  are needed; this fixes the explicit size-change stale-fold defect.

## Completion

- Status: landed.
- `crates/flamewm-explorer/src/app/projection.rs` — include the active font-size
  offset in breadcrumb fold cache lookup and storage; clarify cache inputs.
- `crates/flamewm-explorer/src/theme.rs` — expose the applied font-size offset
  through a crate-visible, read-only accessor.
- Blockers: none for the assigned source change. Compilation and tests were
  forbidden by the handoff and were not run.
- Next source-confirmed issue: `font_family` and `font_bold` also affect the
  projected typography (`theme.rs:32-34, 128-130, 238-239`) but are not fold-cache
  key inputs. Assess whether either can change at runtime and add appropriate
  invalidation/keying if verified.
- Future acceptance observation: change font size while staying on the same
  folder and window size; the next projection should recompute crumb fitting and
  show the last crumb inside the address field without unnecessary remeasurement
  on later unchanged projections.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-parallel-execution`, `lean-code`, and `no-adhoc-scripts`. Read
  `AGENTS.md`, V21 handoff sections 3–12, architecture, harness, routes, agent
  README/contracts/jobs/protocol, this unit, and the live projection/theme code.
