# V19 hub commit audit (handlers.rs, source-only, not built)

Scope: `crates/flamewm-wm-wayland/src/handlers.rs` (edited). Other files are read-only here.
Build and test status: UNVERIFIED, nothing was compiled.

## Changed in handlers.rs

1. `recheck_constraint_region` (runs on every client commit): the tracked-surface check now runs
   first. Before, `constraint_focus_allowed` (switcher check, clamp env read, window and keyboard
   lookups) ran on every commit even when the surface held no constraint. That function is a pure
   read, so the result is unchanged.
2. `CompositorHandler::commit`, pixel-window classification: `window_for_surface` (linear scan of
   toplevels and X11 windows) is replaced by `window_for_surface_cached`. The existing
   `window_wl_surface(id)` root check still rejects any stale id, so a wrong cache answer can only
   fall back to the full build. Gain is small for a few windows (O(N) to a map lookup).

## Audited and left alone (already gated)

- Popup commit: `popups.commit` and `find_popup` run only for the xdg_popup role.
- Layer commit: `layer_map_for_output` runs only for the layer role. Arrange, reflow and keyboard
  sync run only on pending changes or resize. Layer configure is sent once.
- Toplevel configure: no per-commit `send_configure` in handlers.rs. The decoration path
  (`negotiate_decoration`) already re-sends only on a real mode change or before the initial configure.
- Foreign toplevel: `foreign_toplevel_refresh` already compares facts before building owned strings.
- Dmabuf feedback: `publish_surface_feedback` already skips an unchanged snapshot per surface.
- `buffer_geometry` runs twice only on the nested backend or for layers.

## Briefs for other owners (not edited here)

- state/outputs.rs `output_name_of` returns an owned `String` on every commit (primary name clone).
  Add a borrowed variant (`Option<&str>` or `&str`) and use it in `commit` for
  `publish_surface_feedback`. Also `dmabuf.rs` takes `Option<&str>`, so a borrow works.
- handlers.rs `commit_changes_pixels`: `get_children(surface)` builds a `Vec<WlSurface>` per commit
  in smithay. Needed for subsurface detection. A cheaper check would need a smithay API that counts
  children without allocating. Not changed.
- state/outputs.rs `output_handle_of` returns an `Output` clone for layer commits. Needed by
  `layer_map_for_output`. Low value.
- `clamp_enabled()` (used in `constraint_focus_allowed`): if it reads the environment on each call,
  cache it in a `OnceLock`. Owner: input/capture.rs.
