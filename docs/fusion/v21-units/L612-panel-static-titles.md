V21-DONE
# L612 panel show-desktop tooltip

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; no Alt+digit/WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell + ui/shell/panel*.html: check static title attributes exist on all icon-only panel buttons (show desktop, task view, search); add missing literal title in the HTML templates the code actually loads (panel.html and panel-vertical.html only, NOT index.html).

## Evidence before edit
- `ui/shell/panel.html:74` and `ui/shell/panel-vertical.html:73` each define the icon-only `#show-desktop` button with `data-action="desktop.show"` and no `title`.
- `crates/flamewm-shell/build.rs:20-22,46-48` lists both panel templates as build inputs and maps them to the panel artifacts.
- No task-view or search control is present in either panel template (searched both files); do not invent controls.

## Completion
- Status: landed.
- `ui/shell/panel.html`: added the literal `Show desktop` title to the icon-only show-desktop button.
- `ui/shell/panel-vertical.html`: added the same title to its show-desktop button.
- `docs/fusion/v21-units/L612-panel-static-titles.md`: recorded source evidence and completion.
- Blockers: task-view and search buttons are absent from both loaded panel templates; no controls were invented.
- Next worst source-confirmed issue: other icon-only tray buttons in these templates lack static titles; assess their dynamic accessible-name/tooltip behavior in a separately scoped task.
- Future acceptance observation: hovering and keyboard-focusing either show-desktop control exposes the same meaningful title, while both panel orientations retain the existing desktop action.
- Verification: source inspection only; nothing compiled or tested, as required.
