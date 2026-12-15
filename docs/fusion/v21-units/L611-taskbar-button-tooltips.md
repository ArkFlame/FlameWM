V21-DONE
# L611 taskbar button tooltips

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; no Alt+digit/WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell: taskbar window buttons and Start button: verify each has a title attribute (window title / 'Start'); the window-button title should update when the window title changes via the existing taskbar projection; add the title projection where the button label text is already projected (same change-gated branch), skip if present.

## Source evidence before edit
- `crates/flamewm-shell/src/projection/panel.rs:873-879`: each populated task slot computes the current label and projects image/text under `if let Some(state)`, but does not project a `title` attribute. A window title is available in `WindowSnapshot.title` (`crates/flamewm-api/src/window.rs:13-16`). The Start control is static in `ui/shell/index.html:184` and presently lacks a `title` attribute.
- Focused search found the live projection owner `projection/panel.rs`, template `ui/shell/index.html`, and window contract `crates/flamewm-api/src/window.rs`; no `.vendor` precedent was needed for this direct projection.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`.

## Status
PATCH_APPLIED_NEEDS_VERIFY. Production projection derives the window title by the task's existing `WindowRef` and writes it as the button's `title` in the same populated-slot branch as label text; this follows subsequent window snapshots. The Start button now has `title="Start"` in the template.

Changed paths:
- `crates/flamewm-shell/src/projection/panel.rs` — project live window title onto rendered task button.
- `ui/shell/index.html` — add the Start button's static title attribute.
- `docs/fusion/v21-units/L611-taskbar-button-tooltips.md` — record source evidence, route, status, next.

Next: future authorized acceptance should observe the Start tooltip and changing a live window title while preserving task button identity; do not claim build/runtime proof. No checks permitted; nothing compiled or tested.
