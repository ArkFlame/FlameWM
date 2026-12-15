V21-OPEN
# L162-explorer-address-bar

## Ownership
May edit crates/flamewm-explorer/src/app/** address/breadcrumb code. Re-read before edit; Edit only; never revert committed work.

## Mission
Explorer breadcrumb/address bar: hover fill moves without rebuilding segments; typing path autocompletes from a cached directory listing, not a fresh read_dir per key.

## Evidence
### Source trace
- Route evidence: required routes `flamewm-source-first` and `flamewm-rust-systems`; supporting skills `flamewm-reference-mining`, `flamewm-semantic-modularization`, `lean-code`, and `no-adhoc-scripts` loaded. Read repository/workspace handoff contracts and architecture docs. `scripts/version` is Python-backed and was read, not run.
- `crates/flamewm-explorer/src/main.rs`: controller callback owns the mutable UI document, calls `app.event(action)`, then `app.project(document)`; hover actions return early through `hover_skips_projection`.
- `crates/flamewm-explorer/src/app/input.rs`: `event` has no document argument; its event routing only handles breadcrumb releases, and key edits flow through `key_inner`.
- `crates/flamewm-explorer/src/app/projection.rs`: breadcrumb segments are cached by path (`breadcrumbs_cached`) and their text/visibility/background are assigned in the full projection. Thus a paint-only hover needs a change at the main callback boundary, outside this unit's allowed paths; no hover state/painter is wired here.
- `crates/flamewm-explorer/src/app/navigation.rs`: `request_listing` loads the active local directory via `WorkerJob::Scan`; `scan_candidate` loads a pending destination, installed only after `WorkerResult::Scanned`. `Tab.entries` is the active listing cache (`crates/flamewm-explorer/src/lib.rs`); no app-owned listing cache for arbitrary typed parent paths was found. Remote listings have a separate worker stream and are likewise scoped to the active tab.
- `crates/flamewm-explorer/src/app/editing.rs`: path commits already route to local/remote address handling; `begin_path_edit` starts from the active path.
- `.vendor/**`: no local reference corpus found; no external reference was used.

### Implementation
- `crates/flamewm-explorer/src/app/address_bar.rs`: `complete_from_listing` uses loaded active-tab directory entries only, avoids filesystem I/O, selects the unmatched suffix, and now matches case-sensitively to respect Linux path names.
- `crates/flamewm-explorer/src/app/input.rs`: invokes the helper after path-field edits.
- `docs/fusion/v21-units/L162-explorer-address-bar.hub.md`: records the precise shared-callback change for the parent to apply.
- Breadcrumb hover remains unimplemented: its actual callback has the document, but that callback is in `main.rs`, outside this unit's owned paths. Writing an app-only hover state would not paint because the callback skips projection for hover.

### Route and verification
- Loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `flamewm-semantic-modularization`, `lean-code`, `no-adhoc-scripts`; route evidence from `.opencode/ROUTES.md`.
- No checks run: task forbids builds, tests, formatting, app launches, and other verification. Nothing compiled or tested.

## Result
Status: partial. Files changed: `crates/flamewm-explorer/src/app/address_bar.rs` — corrected matching to respect case-sensitive Linux component names; `docs/fusion/v21-units/L162-explorer-address-bar.hub.md` — specified parent-owned hover callback wiring; this unit file — recorded evidence and outstanding work. No blockers to address-bar source work. Keep `V21-OPEN` because paint-only hover cannot be landed within owned paths. Future acceptance observations: type a partial child name and verify only matching loaded directories complete with unmatched suffix selected and no filesystem read per key; type a differently cased prefix and confirm no incorrect completion; for hover, parent wires current document into paint-only breadcrumb updates and confirms segment content/layout stays unchanged, stationary leave/enter re-hit works, and row-drag highlighting remains correct.

## Next source-confirmed issue
Breadcrumb hover cannot be fully wired within the assigned app-only paths: the sole renderer-document handle for action events is held by the outer callback in `crates/flamewm-explorer/src/main.rs`. Expanding ownership to that caller is the smallest next action.
