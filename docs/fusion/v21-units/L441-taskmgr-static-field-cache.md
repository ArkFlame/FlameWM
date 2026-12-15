V21-DONE
# L441 task manager sample reuse

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it; edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: find where /proc is sampled per tick (rg 'read_dir.*proc|/proc') and ensure per-PID static fields (exe path, cmdline, uid->user name) are read once per PID+start time and cached, with only stat/statm/io re-read each tick. Add the cache keyed on (pid,start) with removal for exited PIDs if missing.

## Status
V21-DONE — cached executable path, command line, and UID-derived username are loaded when a PID/start-time identity is first observed; unchanged identities reuse these static values and exited PIDs are removed with their task cache. Dynamic process counters retain the existing sampling schedule.

## Evidence
- Route: source-first and Rust systems; root work confined to `crates/flamewm-task-manager/src/model.rs`.
- `.vendor`: no matching vendor process-monitor reference was present in the local `.vendor/**` listing; no precedent/revision/license can be recorded.
- Removed periodic stat-mtime probing and static-field refresh; status, cmdline, and `/proc/<pid>/exe` are read on initial PID/start-time observation only.
- Changed: `crates/flamewm-task-manager/src/model.rs`.
- Checks: none, per source-only prohibition (no cargo/git/build/test/test-writing/app launches/profiling/python/sleep/install).
- Reference check: `.vendor/**` listing was empty; no applicable reference, revision, or license found.
- Unit append: none beyond this completed status.
