V21-DONE
# L200-start-hover-r2

## Ownership
EXTENDED: may edit crates/flamewm-shell/src/app/start_view.rs, async_projection/start_view.rs, ui/shell/start*.html, ui/shell/flamewm.css start rules. Edit only. Prior L189 returned no code.

## Mission
Start menu hover: find where hover/selected rows get fills; make hover a single fill that is cleared for the previous row on every pointer move/leave/query/category/scroll change; keyboard selection uses a separate outline. Cite file:line of each edit; grep every symbol you call.

## Evidence
### Route and source evidence
- Route: `flamewm-source-first`; `flamewm-semantic-modularization`; `flamewm-rust-systems`; `flamewm-reference-mining`; `flamewm-parallel-execution`; `no-adhoc-scripts`.
- Read current Start projection and event routing. `app/start_view.rs:461-499` handles row hover; `:503-510` clears selection; `:514-579` projects old/new highlight and clears the previous surface on rail/flyout changes. `event_router/route.rs:599-604,666` dispatches hover and leave. Query/category/scroll paths reset/project at `app/start_view.rs:303-305,360-372,379-437`.
- `async_projection/start_view.rs:623-710` paints highlight and open-category state. Before this change the highlight pass added a border as well as a fill; this duplicated hover emphasis. `ui/shell/flamewm.css:117-121` has a separate `:focus-visible` outline and a power-session row hover rule.
- Template reviewed: `ui/shell/start.html:23-32` uses eight recycled app slots. Local `.vendor/plasma-desktop` lookup found no `AbstractKickoffItemDelegate.qml`; no upstream precedent was used. `scripts/version` was read but not run because it executes Python, forbidden by this task. No architecture exception or crate edge was introduced.
- Edit: `crates/flamewm-shell/src/async_projection/start_view.rs:641-642,696-697` (after removal) now projects the highlight fill without imposing a second border; keyboard DOM focus remains independently styled by CSS `:focus-visible`.

## Completion
- Status: partial; useful hover-style cleanup landed, but keyboard logical selection is still represented by the same projected fill as pointer hover.
- Files changed:
  - `crates/flamewm-shell/src/async_projection/start_view.rs` — removed runtime highlight borders so row highlight is a single fill and focus-visible styling remains separate.
  - `docs/fusion/v21-units/L200-start-hover-r2.md` — recorded evidence, status, limitations, and future acceptance observations.
- Blockers: source-only restriction forbids compiling/testing; this does not establish runtime behavior. Full separation of pointer-hover and keyboard-selection semantic state remains unresolved.
- Next worst problems found: logical keyboard selection and pointer hover still share `StartSelection`/`start_highlight`; distinguish them with owner-approved state and project an outline only for keyboard intent, while preserving event/cancellation semantics.
- Future acceptance observations (not tests): pointer crossings show only one filled row and clear the old row on leave/query/category/scroll changes; keyboard navigation presents a separate visible outline; recycled slots, search rail/flyout transitions, and power rows do not leave ghosts or duplicate hover fills on X11 and Wayland.
