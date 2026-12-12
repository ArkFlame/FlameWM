# L44 shared-hub request

Parent-owned integration changes required to complete the unit's wiring mission:

- Connections list: retain `ScrollViewport` in the owning quick-control surface,
  build its row-key slice from stable device identity (not visible slot), clamp
  against the current list and viewport dimensions, use `hit_row` for pointer
  targeting, and project/paint only `model(row_count).visible_rows()` inside
  the clipped content region. On keyboard focus, call
  `model(row_count).ensure_key_visible(keys, focused_key)` and persist the
  returned `scroll_offset`.
- Task Manager process table: replace the local `first`/`viewport` row-window
  arithmetic with `ScrollViewport` projection over `(pid, starttime)` identities.
  Preserve its selection identity, use visible rows for both paint and hit-test,
  and reveal the selected process on keyboard navigation. Keep its own scroll
  step policy and fixed header/footer.
- These callers are outside L44 ownership (`flamewm-shell` and
  `flamewm-task-manager`); parent integration is necessary. No shared registry
  or crate edge change is requested.
