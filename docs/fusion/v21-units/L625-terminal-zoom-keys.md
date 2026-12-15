V21-DONE
# L625 terminal ctrl+shift+plus zoom keys

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths (taskbar projection, hover, paint); no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads (ui/shell/panel*.html, per-app templates). Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal keys.rs: check Ctrl+Plus/Ctrl+Minus/Ctrl+0 font zoom shortcuts exist; add only the missing ones using the existing zoom function.

## Evidence before edit

- `crates/flamewm-terminal/src/keys.rs:81-94`: Ctrl+Plus/Equals maps only when Shift is false, so Ctrl+Shift+Plus does not zoom; Ctrl+Minus and Ctrl+0 already map through the existing font shortcuts.
- `crates/flamewm-terminal/src/app/keyboard.rs:257-275`: `FontLarger`, `FontSmaller`, and `FontReset` already dispatch to `change_font_size`/`reset_font_size`; no dispatch change is needed.
- `.vendor/**`: no terminal key-routing reference was present in the bounded filename scan, so no upstream behavior was used.

## Status

landed

Changed paths:
- `crates/flamewm-terminal/src/keys.rs`: recognize Shift-modified Plus/Equals and retain the existing Ctrl-only zoom bindings.
- `docs/fusion/v21-units/L625-terminal-zoom-keys.md`: record source evidence, route/skills, verification limits, and future observations.

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`. Source-first and Rust-systems routes apply; no architecture boundary change.

Verification: none, as required by source-only constraints. Nothing compiled or tested.

Next: later verify Ctrl+Plus across keyboard layouts, Ctrl+Minus, Ctrl+0, and Ctrl+Shift+Plus without hijacking text input or navigation.
