V21-DONE
# L249-hunt-launcher-index

## Ownership
May edit crates/flamewm-shell/src/launcher.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in launcher app index, search, categories. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Source inspected: `crates/flamewm-shell/src/launcher.rs` (full file), `crates/flamewm-shell/src/app/launcher_session.rs`, `crates/flamewm-shell-core/src/selection.rs`, and `crates/flamewm-shell-core/src/start_menu.rs`.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`. `.vendor/**` lookup found no reference files.
- Launcher fixes (current source before edits: lines 109-113, 152-159, 176-187):
  - `window` and `follow_selection` used unchecked additions; a near-`usize::MAX` internal index could overflow range/scroll arithmetic. Now additions saturate.
  - `app_at` accepted result indices outside the visible window, so a stale or malformed `launcher.app.N` action could launch an unrendered result. It now refuses non-visible result indices.
  - `app_at` directly indexed `applications` with cached model indices; an invalid index could panic. It now uses checked slice lookup.
- Status: partial. `launcher.app.N` event parsing and click index addition live in `crates/flamewm-shell/src/event_router/route.rs` and `crates/flamewm-shell/src/app/launcher_session.rs`, outside this unit's ownership. The visible-window guard makes activation fail closed even if the caller supplies an invalid/overflowed index.
- Files changed: `crates/flamewm-shell/src/launcher.rs` — saturating window arithmetic and fail-closed result lookup; this unit file — evidence, status, and deferred acceptance.
- Blockers: three source-confirmed edge cases were addressed; no category/search defect was established from current source, so the requested three concrete defects are not all demonstrated.
- Next worst problems found: trace the action-slot parser and click arithmetic in the unowned event-routing files; confirm launcher model-generation refresh behavior if the Start model can change while open.
- Future acceptance observations (not tests): out-of-range and malformed row actions do not launch an invisible result; empty and last-page windows remain bounded; stale indices are rejected; normal launcher row activation still selects the rendered application.
- Verification: no tests, builds, formatting, or runtime actions were performed, as required by the source-only brief.

## Second pass (source-only)

- Status: landed. The three earlier fixes (saturating `window`/`follow_selection`, visible-window
  guard in `app_at`, checked application lookup) are present in current source. This pass added
  three more source-confirmed fixes and routed two unowned defects to the hub file.
- Files changed:
  - `crates/flamewm-shell/src/launcher.rs` — ARIA selected state follows the real highlight,
    `leave` clears the transient hover target, and a query edit that keeps the same rows no longer
    invalidates launcher icon bindings.
  - `docs/fusion/v21-units/L249-hunt-launcher-index.md` — second-pass status and evidence.
  - `docs/fusion/v21-units/L249-hunt-launcher-index.hub.md` (new) — exact patches requested for
    unowned call sites: checked slot-to-index mapping and launcher sync after a Start model swap.
- Defects fixed this pass (file:line, failing input):
  - `crates/flamewm-shell/src/launcher.rs:310,320` (`project`): `selected()` maps "no highlight"
    to `0`, so `aria-selected="true"` was written on row 1 while `launcher-highlight` was hidden.
    Failing input: open the launcher with at least one result and project before any navigation;
    the listbox reported the first option selected although nothing was selected. `project` now
    compares against `selection.highlighted()`.
  - `crates/flamewm-shell/src/launcher.rs:245-257` (`refresh`): every query edit bumped the
    launcher view epoch even when the filtered indices were unchanged, dropping in-flight icon
    completions and re-requesting every visible icon. Failing input: type a character that keeps
    the same matched applications in the same order (for example a redundant letter after the
    ranking has already narrowed to one result); the epoch now bumps only when the row set changes.
  - `crates/flamewm-shell/src/launcher.rs:83-88` (`leave`): the documented pointer-leave path
    reset keyboard selection but left `hovered_slot` set, so `project_hover` kept drawing the
    hover fill after the pointer left. Failing input: `hover_slot(3)` then `leave()`.
- Blockers: the remaining index defects live in unowned files and are specified in
  `L249-hunt-launcher-index.hub.md`; nothing was compiled, tested, formatted or run, so none of
  these edits has runtime evidence.
- Next worst problems found: `launcher.app.N` slot arithmetic in `app/launcher_session.rs:202`
  and `event_router/route.rs:804` is unchecked; `apply_bus_bootstrap` (`app/ipc.rs:149`) can
  replace the Start model under an open launcher, leaving `count`/`order` stale.
- Future acceptance observations (not tests): with no highlight every row reports
  `aria-selected="false"`; typing a query that keeps the same rows does not re-request visible
  icons; pointer leave hides both the hover fill and the keyboard highlight; a forged
  `launcher.app.<huge>` action launches nothing and does not overflow; a launcher open across a
  late bus bootstrap still navigates and activates within the new application list.
