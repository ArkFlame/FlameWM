V21-OPEN
# L724 finder verbs key

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: verify Tab/Ctrl+K or similar opens the verbs overlay for the selected item (Overlay::Verbs exists); if no key maps to it add Ctrl+K only if unbound.

## Source evidence
- `crates/flamewm-finder/src/keys.rs:81-86`: unmodified Tab maps to `Command::Actions`; Shift+Tab maps to `Previous`.
- `crates/flamewm-finder/src/input.rs:71-76`: Actions invokes `toggle_verbs()` for the currently selected item, while Scope activates directly.
- `crates/flamewm-finder/src/state.rs:421-435`: `toggle_verbs()` closes the existing sheet or builds the file/app verbs for the selected item and opens `Overlay::Verbs`; unsupported item kinds safely do nothing.
- `crates/flamewm-finder/src/input.rs:35-38`: while the verbs sheet is open, Tab closes it and Up/Down/Enter operate the sheet.
- Reference scan not needed: the behavior already exists; no new key binding or behavior was invented.

## Completion
- Status: partial (no production change; existing Tab binding satisfies the mission).
- Files changed: `docs/fusion/v21-units/L724-finder-verbs-key.md` — records source evidence and completion findings.
- Blockers: none; Ctrl+K is unnecessary because Tab already opens the sheet for selected files/apps.
- Next worst problems found: none established within this narrow key/verbs path.
- Future acceptance observations (not tests): selecting a file or app and pressing Tab opens its verbs sheet; Tab closes it; Up/Down and Enter operate its rows; unsupported selected item types do not open the sheet.
- Reviewed functions: `keys::command`, `Finder::key`, `Finder::toggle_verbs`, `Finder::sheet_open`.
