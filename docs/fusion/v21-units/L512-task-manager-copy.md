V21-DONE
# L512 task-manager ctrl-c copy pid

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first; do not touch const arrays whose length is pinned). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/app.rs: if Ctrl+C on a selected process does not copy its name/PID line to the clipboard, add it using the clipboard facade other flamewm apps use (rg flamewm_clipboard in Cargo.toml of the crate first; do not add deps unless already a workspace dep, then add the Cargo.toml line).

## Evidence
- Route: FlameWM source-first and Rust systems skills loaded; workspace version is 0.2.48 (Cargo.toml). Read AGENTS.md, V21-HANDOFF.md sections 3–12, ARCHITECTURE.md, HARNESS.md, ROUTES.md, and agent README/contracts/jobs. No runtime route ledger was written because this unit is constrained to source and unit-file changes.
- Source: app.rs `Application::new`, `Application::selected_process`, and `Application::key`; task-manager `run` dispatches `UiControllerEvent::Key` directly to `key`. Before change, task-manager had no clipboard dependency or Ctrl+C action. Existing `flamewm-clipboard::Clipboard::connect`/`set_text` is used by terminal and Explorer.
- Reference scan: `.vendor` inventory showed Plasma taskbar applet sources, not a process-monitor implementation; no reference code or behavior was adopted.

## Status
- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-task-manager/Cargo.toml` — add the existing workspace-member clipboard crate as a direct dependency.
  - `crates/flamewm-task-manager/src/app.rs` — retain an optional clipboard handle and copy selected process name plus PID on Ctrl+C outside modal/search input; report clipboard errors in the UI.
- Blockers: none for source implementation. Clipboard initialization can fail when no X11 clipboard connection is available; Ctrl+C then displays an unavailable message.
- Next worst problems found: no additional source-confirmed issue established in the bounded Ctrl+C/key-path review; a broader task-manager scan was outside this unit's scope.
- Future acceptance observations (not tests): select a live process and use Ctrl+C, then paste into another application and observe its name, tab separator, and PID; verify no copy while the search field or confirmation dialog is active, and verify clipboard connection/set errors are surfaced without terminating the manager.
