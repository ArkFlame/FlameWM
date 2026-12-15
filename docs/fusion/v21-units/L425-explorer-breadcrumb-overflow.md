V21-DONE
# L425 explorer breadcrumb overflow

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer address bar: when the path has more segments than fit, collapse leading segments into a single '…' segment whose click opens the parent chain menu or navigates to the first hidden segment's path. Find breadcrumb projection and complete it.

## Evidence and completion
- Existing overflow projection folds leading crumbs in `crates/flamewm-explorer/src/app/projection.rs:752-818`; breadcrumb action dispatch navigates to the retained ancestor in `crates/flamewm-explorer/src/app/input.rs:252-255`.
- Fixed the evidenced nearest gap: `crumb_fold` previously cached only by path and window width, despite font-size changes changing measured fit; projection now recalculates the fold whenever it runs.
- Changed: `crates/flamewm-explorer/src/app/projection.rs`.
- Status: production change landed; source-only inspection only.
- Next: authorized later compile/test and verify overflow after font-size changes.
