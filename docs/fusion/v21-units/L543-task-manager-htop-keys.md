V21-DONE
# L543 task-manager f5 refresh and f10 quit

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings that can steal typing). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/app.rs: htop-style keys: if F5 (refresh now / toggle tree) or F10/q (quit via the existing close path) are unbound inside the non-search match, bind whichever existing fn applies.
## Evidence and delivery

- Route: `flamewm-source-first` and `flamewm-rust-systems`; required code route completed.
- Reference review: no compatible htop source is present in `.vendor`; did not copy implementation.
- `crates/flamewm-task-manager/src/app.rs`: F5 now requests an immediate sampler wake; F10 and q exit through the existing event-loop error/close path. The search and confirmation modal branches retain precedence.
- `crates/flamewm-task-manager/src/lib.rs`: the existing sampler worker treats explicit refresh as a sample-now wake.
- Status: source change landed, UNVERIFIED.
- Blockers: none for source edit.
- Next problems: F5 currently shares the worker channel with visibility/focus and can be dropped if its bounded queue is full; consider a coalesced refresh signal if later needed.
- Future acceptance: verify keys outside/inside search and confirmation modes, immediate sample behavior, and q/F10 close lifecycle in an authorized build/runtime phase.
- Checks: source inspection only; no compile, tests, runtime, or git were allowed.
