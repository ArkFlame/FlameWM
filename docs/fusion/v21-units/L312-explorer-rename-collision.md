V21-DONE
# L312 explorer rename collision

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Do not move or reorder existing routing stages; make additive, locally verifiable changes.

## Mission
crates/flamewm-explorer/src/app/{editing,workers,projection}.rs: when a rename worker result reports a name collision or error, the editor must stay in EditMode::Rename keeping rename_target and the typed text, show the error under the field, and not clear the selection. Trace the worker-result handler and fix the path that drops edit state.

Status: landed; source-only, uncompiled and untested.
Changed paths:
- `crates/flamewm-explorer/src/app/editing.rs` — retain `rename_target` through asynchronous rename completion.
- `crates/flamewm-explorer/src/app/input.rs` — retain rename edit text/state at Enter and pointer commit; handle rename results separately, closing only on success and retaining editor on error.
- `crates/flamewm-explorer/src/main.rs` — add a distinct local rename completion result.
- `crates/flamewm-explorer/src/workers.rs` — route local rename worker outcomes through that result.
Evidence: local `WorkerJob::Rename` previously emitted generic `Completed`, whose handler always reset `busy` and replaced status without restoring rename state; Enter and pointer commit had already cleared the editor field/mode. `projection.rs` renders `field.display()` for the retained rename target. Errors remain visible in the Explorer status message while the typed name remains in the inline field.
Next: verify collision/error retry, success close, and selection retention in an authorized runtime/test phase; the status strip currently carries the error rather than a dedicated label directly beneath the inline field.
