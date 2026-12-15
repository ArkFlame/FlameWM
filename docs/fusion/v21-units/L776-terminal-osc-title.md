V21-OPEN
# L776 terminal title from OSC

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~50 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, routing/caches, constants, existing key semantics, or move logic between functions; no new Cargo deps; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part before UI edits. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Terminal: verify OSC 0/2 window title is parsed and exposed to the window title; implement the missing wire (parser to title field to window title) only if both ends exist.

## Evidence
- `crates/flamewm-terminal/src/screen.rs:1167-1180`: OSC 0/2 is parsed, controls removed, and title length bounded.
- `crates/flamewm-terminal/src/app.rs:456-483,512-531`: output batches track changed pane titles and request repaint.
- `crates/flamewm-terminal/src/app/tabs.rs:399-429`: shell title reaches the tab strip, with Rename Tab taking precedence.
- `crates/flamewm-terminal/src/main.rs:236-249`: the native window is created with fixed title `FlameWM Terminal`.
- `crates/flamewm-ui-x11/src/lib.rs:341-368`: `UiWindowConfig.title` is forwarded only at construction. No runtime title-update API was found in the inspected terminal/UI paths.
- Reference search: `.vendor/*` returned no files; no upstream precedent was available.
- Route: `flamewm-source-first`, `no-adhoc-scripts`; Rust change route would also require `flamewm-rust-systems`. `scripts/version` was read but not executed because it invokes prohibited Python.

## Status
- Status: partial (no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L776-terminal-osc-title.md` — records source findings, blocker, and future acceptance observation.
- Blocker: OSC parsing and tab-strip exposure exist, but a mutable native-window-title endpoint/caller does not exist in the inspected APIs. The only discovered endpoint is constructor-time configuration. Adding the missing backend/runtime wire would require extending the UI/window runtime contract and its backend owner, beyond a safe source-only edit here; no alternate terminal-local path exists.
- Next worst problem found: expose an owned runtime window-title update path, then connect the active focused pane's OSC title to it while preserving Rename Tab and default-title behavior.
- Future acceptance observation: send OSC 0 and OSC 2 after launch and observe the native window title update to the bounded, control-free title; verify pane/tab switches and Rename Tab precedence without changing window identity.
