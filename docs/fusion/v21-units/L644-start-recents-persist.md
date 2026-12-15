V21-OPEN
# L644 start menu recents persisted

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits or message rewording of existing text; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 8 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell start menu: recents need persistence. Find the existing state-store/settings JSON persistence used by shell (rg 'state_store|settings.json|write_atomic' crates/flamewm-shell crates/flamewm-platform) and the launch path; add a bounded (max 8) recents list recorded on launch, loaded lazily on first Start open, saved off the UI thread via the existing aux/background mechanism. If no off-thread persistence helper exists, record the exact blocker in the unit and stop.

## Source evidence

- `crates/flamewm-shell` has no matches for `state_store`, `settings.json`, or `write_atomic`; platform has atomic settings persistence at `crates/flamewm-platform/src/settings/persist.rs:82-110`.
- Shell launch-path searches found launcher and Start UI files but no attributable launch-to-Start recent state API within the bounded source inspection performed. The only verified persistence helper is settings-specific and does not establish a shell recents storage format or an off-UI-thread persistence route.
- No production change is safe without establishing those contracts and the exact launch/open callers. Stop rather than add an orphan store or UI-thread file IO.

Status: partial — source gap recorded; no code landed.
Files changed: `docs/fusion/v21-units/L644-start-recents-persist.md` — records verified persistence evidence and blocker.
Blockers: no verified shell-owned recents store/load interface or off-UI-thread write path established in this bounded inspection.
Next: trace shell launch dispatch and its existing auxiliary worker API, then define recents ownership and persistence format before implementation.
Future acceptance observations (not tests): launch updates the in-memory list with a maximum of eight entries; first Start open loads once; saves occur off the UI thread and survive restart.
