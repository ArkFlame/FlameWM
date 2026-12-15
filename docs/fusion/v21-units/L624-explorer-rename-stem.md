V21-OPEN
# L624 explorer F2 rename select stem

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths (taskbar projection, hover, paint); no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads (ui/shell/panel*.html, per-app templates). Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: when inline rename starts, selection should cover the name without extension for files; implement in the rename start path if absent.

## Source evidence
- `crates/flamewm-explorer/src/app/menus.rs:282-288`: rename action obtains the selected path/name, checks whether the matching entry is a directory, calls `rename_selection(&name, folder)`, and passes that range to `begin_edit`.
- `crates/flamewm-explorer/src/app/editing.rs:5-10`: `begin_edit` applies the supplied character range through `TextField::set_selected`.
- `crates/flamewm-explorer/src/lib.rs:1433-1440`: `rename_selection` selects the prefix before the final dot for files with an extension and selects all otherwise; its range is in character indices.
- `crates/flamewm-explorer/src/tests/text_field_tests.rs:3-10,51-58`: existing fixtures confirm typing replaces only the stem and cover multi-dot, no-extension, dot-file, folder, and Unicode names. No tests were run.

## Completion
- Status: partial (the requested production behavior is already present; no useful production change identified).
- Files changed: none in production; this unit record only documents source evidence.
- Blockers: none.
- Next worst problem found: none assessed; this bounded task only traced rename selection.
- Future acceptance observations: on an authorized runtime phase, invoke F2 and the context-menu Rename action for ordinary, multi-dot, extensionless, dot-file, folder, and Unicode names; confirm the intended stem/all range is highlighted and typing preserves the extension where applicable.
- Functions read: `ExplorerApp::begin_edit`, `ExplorerApp::commit_edit`, `ExplorerApp::commit_rename`, `ExplorerApp::action_menu` rename branch, `rename_selection`, and the rename-related key dispatch in `ExplorerApp::key`.
