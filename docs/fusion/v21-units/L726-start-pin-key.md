V21-OPEN
# L726 start menu pin/unpin key

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell launcher: verify there is a way to pin an app from keyboard; record only if pin store absent.

## Evidence

- `crates/flamewm-shell/src/event_router/overflow_keys.rs:17-54`: Start-app menu exposes the favorite toggle as its first keyboard row and Properties second.
- `crates/flamewm-shell/src/event_router/route.rs:250-270,328-330,704-740`: key routing obtains these rows, navigates/activates them, then routes the favorite action to `toggle_start_favorite`.
- `crates/flamewm-shell/src/app/start_view.rs:675-698`: favorite toggle updates the Start model and submits `START_FAVORITES_KEY` through the dispatcher for persistence.
- `crates/flamewm-shell/src/event_router/route.rs:772-787`: Start-app secondary action opens the context menu.
- Routed skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `no-adhoc-scripts`, `lean-code`.

## Completion

- Status: partial; no source defect found, so the unit remains `V21-OPEN`.
- Files changed:
  - `docs/fusion/v21-units/L726-start-pin-key.md` — records current keyboard activation and persisted favorites evidence.
- Blockers: no code blocker; source-only policy excludes runtime verification.
- Next worst problems found: none confirmed in this bounded pin-key path.
- Future acceptance observations: open a Start-app context menu, use Down/Up and Enter or Space to toggle Add/Remove Favorite, confirm the visible list updates and the favorite survives settings reload; also verify keyboard focus/highlight behavior at runtime.
- Functions reviewed: `menu_row_actions`, `route_event`, `activate_menu_row`, `route_secondary`, `toggle_start_favorite`.
- Verification: static source inspection only; no build or tests run, as required.
