V21-OPEN
# L591 explorer ctrl-shift-delete permanent delete confirm

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not add cross-cutting counters/generations across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: if Delete moves to trash and Shift+Delete permanent delete (with confirm dialog) is unbound, check whether a permanent-delete job exists (rg delete_permanently, remove_all in jobs.rs); bind only if the job AND a confirm dialog variant already exist; else record the blocker.

## Source evidence

- `crates/flamewm-explorer/src/app/input.rs`, `key_inner` (lines 468-472): `"delete" if shift` routes to `self.confirm_delete()`; ordinary Delete routes to the trash action.
- `crates/flamewm-explorer/src/app/transfers.rs`, `confirm_delete` (lines 366-375): local delete constructs `Pending::Delete` through the existing confirmation dialog; remote paths use a separate confirmation.
- `crates/flamewm-explorer/src/app/transfers.rs`, `run_pending` (lines 441-466): confirmed `Pending::Delete` submits `WorkerJob::Delete`.
- `crates/flamewm-explorer/src/workers.rs`, Delete job arm (lines 329-343): this is a permanent filesystem removal job, reached after confirmation; trash uses its separate job and path.
- No binding defect was found after reading `key_inner`, `confirm_delete`, `run_pending`, and the Delete worker arm. `delete_permanently` / `remove_all` names are not used; the actual worker variant is `WorkerJob::Delete`.

## Completion

- Status: partial (the requested behavior was already implemented; no production change was needed).
- Files changed:
  - `docs/fusion/v21-units/L591-explorer-shift-delete.md` — records source evidence and the existing wiring.
- Blockers: none found.
- Next worst problems found: none assessed; this bounded task only traced Shift+Delete through its confirmation and worker path.
- Future acceptance observations: verify Shift+Delete opens the permanent-delete confirmation, Cancel leaves files untouched, Confirm removes selected local files; ordinary Delete continues to use Trash; remote deletion remains explicitly confirmed.
- V21-OPEN retained because no useful production code was landed.
