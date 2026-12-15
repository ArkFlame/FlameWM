V21-DONE
# L801 imageviewer keyboard

## Evidence before edit
- `crates/flamewm-imageviewer/src/lib.rs:228-235`: `navigate` wraps through the current sibling list via `view::step_index`, then loads and paints.
- `crates/flamewm-imageviewer/src/lib.rs:428-445`: key dispatch already maps arrows/PageUp/PageDown/Space to previous/next and `+`, `-`, `1`, `0`, `f` to zoom/fit; Home and End are absent.
- `crates/flamewm-ui-x11/src/lib.rs:96-108`: key event exposes phase, normalized key string, modifiers, and text.
- The imageviewer window setup in `crates/flamewm-imageviewer/src/lib.rs:597-610` provides no fullscreen request API; no imageviewer source has fullscreen handling. Preserve existing `f` fit behavior rather than inventing or rebinding it. Delete has no safe file deletion flow, so do not bind it to destructive behavior.
- `.vendor/**` search found no local reference files; no upstream precedent is needed for this direct dispatch addition.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`. Version script was read but not run because it invokes prohibited Python.

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change (under ~50 changed lines, 2 files max). Do NOT change signatures/return types of shared fns (private ones too), tested comparators, constants, existing key semantics, error-arm lists in match statements you do not fully understand; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and explain why the change is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-imageviewer: check keys (Left/Right previous/next, +/- zoom, 0 fit, Home/End, F fullscreen, Delete). Add only missing ones through the existing key dispatch, without rebinding existing keys.

## Status: partial
- Files changed: `crates/flamewm-imageviewer/src/lib.rs` — add Home/End first/last image navigation.
- Blockers: fullscreen has no existing imageviewer/UI request API; `f` already means fit and is preserved. Delete would be destructive without an existing confirmation/deletion workflow and remains unbound.
- Next worst problems found: fullscreen key integration requires a supported native window-state API; image deletion needs a safe, explicit confirmation flow.
- Future acceptance observations: Home selects the first sibling and End the last; one-image lists remain unchanged; existing `f` still fits and no image is deleted by an unconfirmed key.
