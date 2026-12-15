V21-DONE
# L434 wayland game mode exclusion match

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it; edit only templates that the code actually loads (rg the include_str!/loader before touching any ui/*.html, never ui/index.html mock). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-wm-wayland/src/resource_emit.rs and wm-x11 resource_emit.rs: exclusion matching must be identical on both (case-insensitive exact app_id/class/WM_CLASS match after trim, empty entries ignored). Diff the two matchers and align the divergent one to the shared behavior; prefer a shared pure fn in flamewm-platform if both can call it.

## Evidence
- The X11 and Wayland emitters both call `flamewm_integrations_linux::process_identity::app_excluded`; the divergent behavior was in that shared matcher, which did not trim either operand or ignore whitespace-only exclusion entries.
- No matching exclusion implementation was found in `.vendor/**`; implementation extends the active shared owner rather than inventing a separate backend matcher.
- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `flamewm-reference-mining`; `lean-code`, `no-adhoc-scripts`.

## Status
- Landed: trim the app id and each user exclusion before case-insensitive exact comparison; empty/whitespace-only user entries are ignored, while an empty app id remains fail-closed.
- Files changed:
  - `crates/flamewm-integrations-linux/src/process_identity.rs` — normalize exclusion operands and ignore blank entries in the common matcher used by both WMs.
- Blockers: build/test execution prohibited by the source-only brief.
- Next worst problems found: none confirmed within this matcher scope.
- Future acceptance observations (not tests): identical trim/case behavior for app_id/class/WM_CLASS input from X11 and Wayland; blank exclusion entries do not match, and unknown/empty app identity remains excluded.
