V21-OPEN
# L673 settings ctrl+f focus search verified and Escape

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: verify keyboard-only flow: Ctrl+F focuses search, Escape clears then unfocuses; add any missing link without changing existing arms.

## Evidence

- `src/app_impl_1.rs:734-805`: `handle_key_event` routes Ctrl+F to `SettingsAction::SearchFocus` and settles; Escape clears `nav_query`, resets focus, and settles.
- `src/app_impl_1.rs:1686-1689`: `SearchFocus` marks the navigation search focused and font search unfocused.
- `src/app_impl_1.rs:205-210`: while navigation search is focused, keyboard text input is routed to `nav_search_text` and settled.
- `src/app_impl_2.rs:1046-1051`: focused/query state projects a caret/query or placeholder into `nav-search-text`; the empty-state visibility also follows the search filter at `1041-1045`.
- `src/controller/tests/close.rs:63-96`: current source tests Escape clearing/unfocusing and painting the placeholder/hiding the empty state.
- `.vendor/` search found no settings-search keyboard-flow precedent used for this review.

## Status

Status: partial (no source defect found; no production edit warranted).

Files changed:
- `docs/fusion/v21-units/L673-settings-search-flow.md`: recorded source review, current behavior, blockers, and future acceptance observations.

Blockers: this source-only assignment explicitly forbids running tests, so the existing test coverage was inspected but not executed; keyboard behavior is not claimed as runtime-verified.

Next worst problems found: none within the bounded Ctrl+F / Escape search flow.

Future acceptance observations (not tests): in the settings window, Ctrl+F visibly focuses navigation search and accepts text; Escape clears the query, restores the placeholder and full sidebar, and leaves search unfocused. Verify both when opening from an unfiltered sidebar and after following a filtered page.
