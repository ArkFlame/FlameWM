V21-OPEN
# L572 terminal paste confirm multiline

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths (hover, nth, paint); do not make error handling stricter or change which item is shown first; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if bracketed paste is honored when the child enabled it (DECSET 2004) verify in paste(); if the paste path writes raw text without wrapping when 2004 is on, fix it.

## Source evidence
- `crates/flamewm-terminal/src/app/selection.rs:271-288`: `send_paste` reads the focused pane's `screen.bracketed_paste`, passes that value to `paste_bytes`, then sends the resulting bytes.
- `crates/flamewm-terminal/src/app/selection.rs:299-310`: `paste_bytes` wraps sanitized, LF-to-CR text with `ESC [ 200 ~` and `ESC [ 201 ~` when bracketed mode is enabled.
- `crates/flamewm-terminal/src/screen.rs:715`: DEC private mode 2004 updates `bracketed_paste`.
- `crates/flamewm-terminal/src/app/tests.rs:1141-1160`: existing test assertions cover wrapper markers, sanitizing embedded marker input, and non-bracketed safety.
- `crates/flamewm-terminal/src/drop_target.rs:104-108`: dropped paths use the same `send_paste` path.

## Status: partial
No production defect found; leave `V21-OPEN`. Bracketed mode is already honored for clipboard, primary-selection and dropped-path paste. No production code changed.

## Files changed
- `docs/fusion/v21-units/L572-terminal-bracketed-paste.md` — records source evidence, status, and future acceptance observations.

## Hot-path functions read
- `App::send_paste` (`src/app/selection.rs:271`): mode lookup and dispatch path for paste.
- `paste_bytes` (`src/app/selection.rs:301`): sanitization and optional marker wrapping.
- `App::paste` and `App::paste_primary` (`src/app/selection.rs:243,259`): clipboard and PRIMARY entry points.
- `App::drop_paths` (`src/drop_target.rs:105`): dropped-path paste entry point.
- `Screen::set_private_mode` (`src/screen.rs:715`): updates mode 2004 state.

## Blockers
- Runtime behavior and existing tests were not executed; source-only constraints prohibit these checks.

## Next worst problems found
- None in the bounded paste-path review. No other subsystem was investigated.

## Future acceptance observations (not tests)
- Later authorized runtime acceptance should observe bracketed clipboard, PRIMARY, and dropped-path paste both with mode 2004 enabled and disabled; enabled input should be wrapped exactly once, disabled input should remain unwrapped, and sanitized payload content should remain intact.
- Observe mode changes across child updates and focused-pane changes to ensure each paste uses the currently focused pane's mode.
- These are future observations, not executed validation or a measured runtime claim.

## Reference-first record
- Vendor search performed: `.vendor/` was listed; no relevant terminal bracketed-paste reference was inspected. No vendor revision, license, or behavior finding is claimed.
