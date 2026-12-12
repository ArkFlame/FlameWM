V21-DONE
# L111-explorer-sidebar-hover

## Ownership
Sole writer: crates/flamewm-explorer/src/app (sidebar/places code). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Explorer sidebar and toolbar hover: single hover fill node moved between rows; no per-row rewrite on pointer move; skip when hovered index unchanged.

## Evidence
## Route Evidence

- Loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `lean-code`, and `no-adhoc-scripts`.
- Ownership: `crates/flamewm-explorer/src/app/projection.rs` renders sidebar-place backgrounds (lines 540-586);
  `crates/flamewm-explorer/src/app/input.rs` treats hover as passive (lines 77-90);
  `crates/flamewm-explorer/src/main.rs` skips projection for hover (lines 579-582, 690-694).
- Existing presentation: `ui/explorer/explorer.css` styles `.place:hover` through the shared `button:hover`
  rule (lines 9 and 36); `ui/explorer/explorer.html` has per-slot place buttons and no shared hover-fill node.
- Current source already avoids app projection and per-row document mutation during pointer hover. The requested
  single movable fill cannot be implemented entirely in the assigned Rust owner: its node must exist in the
  shared HTML template, which this unit does not own. No duplicate hover state or per-row rewrite was added.
- Reference-first scan: `.vendor/cosmic-epoch/cosmic-files/src/tab.rs` and
  `.vendor/cosmic-epoch/cosmic-workspaces-epoch/src/view/mod.rs` contain hover-related UI; no mechanism was
  adopted. Exact upstream revision and license were not established, so these are not implementation evidence.
- Constraints followed: no `git`, `cargo`, builds, tests, runtime, installs, or Python. `scripts/version` was read
  but not executed because it invokes prohibited Python.

## Status

Partial (no useful production code could be landed within the assigned path ownership).

### Files changed

- `docs/fusion/v21-units/L111-explorer-sidebar-hover.md`: records source evidence, route skills, and the template
  ownership blocker.

### Blockers

- A single hover-fill node requires adding an element to `ui/explorer/explorer.html`; that template is outside this
  unit's assigned `crates/flamewm-explorer/src/app` ownership. Parent must assign/coordinate the template edit.
- No build or test was permitted; behavior remains unverified at runtime.

### Next worst problems found

- Once the shared fill node is assigned, wire semantic hover identity and old/new bounds through the real action
  path, preserving selected and drag-drop fills and ensuring leave/re-hit on stationary pointer after layout changes.
- Toolbar hover currently uses separate CSS hover effects; extending the shared fill to toolbar controls needs an
  explicit template/layout contract and must preserve native hit testing.

### Future acceptance observations (not tests)

- Crossing sidebar rows should move one fill node, avoid full projection and per-row rewrites, and restore selected or
  drag-target appearance correctly.
- Leaving the sidebar, changing row layout under a stationary pointer, and entering toolbar controls should leave no
  stale fill and show the correct target immediately.

