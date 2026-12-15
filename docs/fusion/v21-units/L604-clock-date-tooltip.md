V21-DONE
# L604 taskbar clock tooltip date

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; do not use Alt+digit or other WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell: the panel clock button title should show the full date (e.g. 'Saturday, 13 December 2026') updated when the day changes; find the clock projection (rg panel clock tick) and add title projection only when the date string changes.

## Evidence
- `crates/flamewm-shell/src/projection/clock.rs:45-56` projects only the compact visible date and has no `clock-button` title projection.
- `crates/flamewm-shell/src/app/timers.rs:275-283` already detects date changes and gates date projection to changed/forced ticks.
- `crates/flamewm-ui-document/src/template.rs:306-310` provides `UiDocumentAccess::attribute`, suitable for setting the native button's title.

## Result
- Status: landed (source-only; unverified).
- `crates/flamewm-shell/src/projection/clock.rs`: projects a full localized weekday/day/month/year string into the clock button's `title` attribute.
- Blockers: none found; no build or runtime proof permitted.
- Next worst problems found: none investigated within this bounded clock task.
- Future acceptance observations: hover the panel clock before and after local midnight on X11 and Wayland; verify the title reads the full date and updates on the next date projection without per-second title writes.
