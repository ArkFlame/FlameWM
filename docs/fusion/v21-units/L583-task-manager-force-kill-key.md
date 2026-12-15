V21-DONE
# L583 task-manager kill signal choice

## Evidence before edit

- `crates/flamewm-task-manager/src/app.rs:110-116` defines separate `ConfirmAction::Terminate` and `ConfirmAction::Kill`.
- `app.rs:523-542` dispatches Kill as `force: true`; `app.rs:949-974` paints the separate force-kill confirmation.
- `app.rs:1259-1260` routes F9 and Delete to Terminate only; no Shift+Delete route exists.
- `app.rs:1141-1153` handles any already-open confirmation before normal key routing.

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: htop offers F9 Kill with SIGTERM/SIGKILL choice; check whether the confirmation offers Terminate and Force Kill separately (ConfirmAction variants); if only Terminate exists and Kill exists elsewhere, wire a key (Shift+Delete) to the existing Kill confirm; if Kill action is absent, record exact blocker.

## Status: landed

- `crates/flamewm-task-manager/src/app.rs` — Shift+Delete now opens the existing identity-bound Force Kill confirmation; Delete and F9 still open Terminate.
- `docs/fusion/v21-units/L583-task-manager-force-kill-key.md` — recorded source evidence and this completion.
- Blockers: none. Reference search under `.vendor` found no relevant confirmation/action precedent used; no reference claim is made.
- Next worst source-confirmed problem found: none assessed beyond the assigned key-routing gap.
- Future acceptance observations (not tests): with a selected process, Shift+Delete shows Force Kill confirmation; Enter dispatches the force signal for the same PID/start identity. Delete/F9 retain Terminate confirmation; modifiers are case-insensitive.
- Nothing was compiled or tested, as required.
