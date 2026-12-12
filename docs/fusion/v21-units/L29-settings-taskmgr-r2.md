V21-DONE
# L29-settings-taskmgr-r2

## Ownership
flamewm-settings/**, ui/settings.html, flamewm-task-manager/**. Read L07/L08 unit files, L07 .hub.md (apply it) and diffs of settings nav.rs and task-manager app.rs.

## Mission
T01-T06 virtualized process table with sticky header, PID+starttime identity, stable sort, compact columns, shared sampler gating; S01-S04 compact grouped settings, search, percent sliders, async probes. Land substantial code.

## Handoff sections
6, 7, 11 (T01-T06, S01-S04)

## Evidence
- Routes loaded: `flamewm-source-first`. Source read: `crates/flamewm-task-manager/src/{app.rs,ui_state.rs,sort.rs,sample_gate.rs,model.rs,lib.rs,graph.rs,app/tests.rs}`, `crates/flamewm-settings/src/{nav.rs,sliders.rs,probe_worker.rs,exclusions_editor.rs,search_field.rs,ui_contract.rs,nav_indicator_layout_tests.rs,nav_focus_reveal_tests.rs}`, `ui/settings.html`, `ui/task-manager/task-manager.html`, `ui/task-manager/task-manager.css`, `docs/fusion/V21-HANDOFF.md` sections 6, 7, 11, and the L07/L08 unit files plus the L07 hub.
- `ui/task-manager/task-manager.html` holds 40 reusable `row-N` nodes and no scrollbar node; the crate owns `first`, `viewport` and the clamped scroll extent. The L07 hub request is still open, so L29 restates it with concrete geometry and the existing `UiActionEvent` payload in `L29-settings-taskmgr-r2.hub.md`.
- `ui/settings.html` declares 19 `data-action="settings.page.*"` sidebar rows while `nav_indicator_layout_tests.rs` asserted 18, so that test would fail on the current tree.
- Exclusions have no runtime reload: `crates/flamewm-wm-wayland/src/main.rs` starts `ResourceEmitter` from `startup_prefs()`, and `crates/flamewm-wm-x11/src/runtime/mod.rs` reads `persisted_settings()` once at WM start.
- No `.vendor/**` precedent was needed for these edits; no upstream code was copied.

## Status
Partial (landed): task-manager interaction fixes are in the crate, and the settings-side truth fixes are in. The process-table scrollbar needs the parent-owned template/CSS from the hub file before the two scroll actions and thumb geometry can be wired.

## Files changed
- `crates/flamewm-task-manager/src/app.rs` - hover highlight keyed by PID+starttime, first navigation key selects the first row instead of skipping it, menus close when the selected process is gone, Enter confirms termination, and the status line shows truthful pending/no-match states.
- `crates/flamewm-settings/src/nav_indicator_layout_tests.rs` - the sidebar row count now derives from `NAV_PAGES` instead of the stale literal 18.
- `ui/settings.html` - the exclusions note says the list is read at window-manager start, so a restart applies it to running windows.
- `docs/fusion/v21-units/L29-settings-taskmgr-r2.hub.md` - exact template, CSS, event and owner-side geometry contract for the process-table scrollbar.

## Blockers
- The scrollbar track/thumb lives in `ui/task-manager/**`, which is parent-owned; this unit can only supply the hub request and the existing clamped scroll state.

## Next worst problems found
- Process-table scrollbar: no track/thumb node exists, so wheel is the only scroll input and the thumb extent is invisible.
- Row memory text uses "MB"/"GB" for binary MiB/GiB while the header summary uses GiB; the unit labels should agree.
- Sidebar search matches page titles and hand-authored keywords only, never the actual setting labels inside a page.

## Future acceptance observations (not tests)
- With thousands of processes the scrollbar thumb reflects `visible / filtered` and its position tracks the clamped first row; track click and thumb drag move the same `first` as the wheel, and filter, resize, sort and process exit clamp it.
- Hovering one process keeps the highlight on it while samples reorder the table, and the highlight clears when the pointer leaves.
- Down/PageDown with no selection lands on the first row; Home/End reach the first/last matching row and keep it visible.
- A context or confirm menu closes by itself when its process exits, and Enter on the confirm dialog sends the same identity-checked termination as the mouse path.
- An empty filter result or the pre-sample state is stated in the status line instead of a stale action message.
- The settings sidebar test derives its row count from `NAV_PAGES`, and the exclusions note tells the user a restart is required.
- None of this was compiled or run: the shared checkout forbids `cargo`, and no tests were written or executed.
