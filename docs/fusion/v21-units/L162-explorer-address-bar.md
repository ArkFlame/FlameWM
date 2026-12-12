V21-OPEN
# L162-explorer-address-bar

## Ownership
May edit crates/flamewm-explorer/src/app/** address/breadcrumb code. Re-read before edit; Edit only; never revert committed work.

## Mission
Explorer breadcrumb/address bar: hover fill moves without rebuilding segments; typing path autocompletes from a cached directory listing, not a fresh read_dir per key.

## Evidence
### Source trace
- `crates/flamewm-explorer/src/main.rs`: controller callback owns the mutable UI document, calls `app.event(action)`, then `app.project(document)`; hover actions return early through `hover_skips_projection`.
- `crates/flamewm-explorer/src/app/input.rs`: `event` has no document argument; its event routing only handles breadcrumb releases, and key edits flow through `key_inner`.
- `crates/flamewm-explorer/src/app/projection.rs`: breadcrumb segments are cached by path (`breadcrumbs_cached`) and their text/visibility/background are assigned in the full projection. Thus a paint-only hover needs a change at the main callback boundary, outside this unit's allowed paths; no hover state/painter is wired here.
- `crates/flamewm-explorer/src/app/navigation.rs`: `request_listing` loads the active local directory via `WorkerJob::Scan`; `scan_candidate` loads a pending destination, installed only after `WorkerResult::Scanned`. `Tab.entries` is the active listing cache (`crates/flamewm-explorer/src/lib.rs`); no app-owned listing cache for arbitrary typed parent paths was found. Remote listings have a separate worker stream and are likewise scoped to the active tab.
- `crates/flamewm-explorer/src/app/editing.rs`: path commits already route to local/remote address handling; `begin_path_edit` starts from the active path.
- `.vendor/**`: no local reference corpus found; no external reference was used.

### Implementation
- `crates/flamewm-explorer/src/app/address_bar.rs`: added `complete_from_listing`, restricted to the active tab's loaded directory entries; it completes matching directory names without filesystem access and selects the suffix for replacement by subsequent typing.
- `crates/flamewm-explorer/src/app/input.rs`: invokes the helper after path-field edits.
- Breadcrumb hover remains unimplemented: its actual callback has the document, but that callback is in `main.rs`, outside this unit's owned paths. Writing an app-only hover state would not paint because the callback skips projection for hover.

### Route and verification
- Loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `flamewm-semantic-modularization`, `lean-code`, `no-adhoc-scripts`; route evidence from `.opencode/ROUTES.md`.
- No checks run: task forbids builds, tests, formatting, app launches, and other verification. Nothing compiled or tested.

## Result
Partial source implementation; keep `V21-OPEN`. Future acceptance: type a partial child name in the address bar and confirm matching loaded directories complete with the unmatched suffix selected; confirm no filesystem read occurs per key. For hover, wire the controller's existing document into a paint-only breadcrumb update and verify segment content/layout stays unchanged while hover moves, then validate stationary leave/enter and row-drag drop highlighting.

## Next source-confirmed issue
Breadcrumb hover cannot be fully wired within the assigned app-only paths: the sole renderer-document handle for action events is held by the outer callback in `crates/flamewm-explorer/src/main.rs`. Expanding ownership to that caller is the smallest next action.
