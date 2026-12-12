# L183 shared-hub request

`ShellLoop` is declared in `crates/flamewm-shell/src/app.rs`, outside this unit's
owned paths. Add a persistent per-slot Start projection identity cache there
(initialized empty and cleared on a full Start-view/icon invalidation). Pass the
cache to `async_projection::project_start_rail` and into `project_app_window`.
For each visible slot, cache the absolute row rank and application identity
(desktop/application ID plus icon name). Rewrite the label and request/set its
icon only when either cached value changes; clear the cache entry when the slot
becomes empty or a non-application row. Preserve generation-safe icon requests
and force refresh when `start_icons_stale` is true. This requires the parent to
edit the shared `app.rs` declaration/constructor and apply the parameter changes
within the owned projection path.
