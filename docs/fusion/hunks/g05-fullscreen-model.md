# Hunk: G05 / G15 / G29 fullscreen model (native Wayland)

Status: edited in the working tree, NOT compiled (no cargo by workers). Lead owns the first build.

## Changed files (done)

- `crates/flamewm-wm-wayland/src/model.rs`
  - New `pub enum FullscreenPhase { Windowed, Pending, Effective, Suspended, RestorePending }`.
  - New `pub enum FullscreenIntent { Requested, Borderless }` (request vs borderless intent).
  - `Managed` gains `fullscreen_phase`, `fullscreen_intent`, `fullscreen_owner: Option<String>`.
    `WindowModel::add` initialises them; `Managed` has no other literal.
  - `Managed::fullscreen_advertised()`: true only for `Mode::Fullscreen` + `Requested`.
  - `set_fullscreen(id, output, on)` is kept as a wrapper over the new
    `set_fullscreen_on(id, owner: Option<&str>, output, on, intent)`. `owner: None` keeps the
    current owner. A zero-sized output is refused (last valid placement kept).
  - `settle_fullscreen(id)`: Pending -> Effective, RestorePending -> Windowed.
  - `fullscreen_owner_on(output, workspace)`: topmost, non-minimised, non-suspended owner.
  - `suspended_fullscreen_on(output)`: ids to re-request when an output returns.
  - `retain_work_areas(live)` suspends fullscreen windows whose owner left `live`.
  - `commit_move`, `snap_to`, `maximize_to` drop all fullscreen state (owner, phase, intent,
    restore mode/rect) when the window was fullscreen: Meta+drag leaves no residue.
- `crates/flamewm-wm-wayland/src/model/tests/fullscreen.rs` (new, 11 tests) and one line
  `mod fullscreen;` in `model/tests/mod.rs`.
- `crates/flamewm-wm-wayland/src/handlers.rs`
  - `fullscreen_request` now reads the `WlOutput` (`Output::from_resource(..).name()`) and passes it on.
  - `set_fullscreen_id(id, on)` keeps its signature (shortcuts, xwayland) and delegates.
  - New `set_fullscreen_requested(id, requested: Option<&str>, on)` and private `fullscreen_target`:
    a live requested output wins; unknown or missing falls back to the window's own output.
- `crates/flamewm-wm-wayland/src/state/mod.rs`
  - New `State::window_output_name(id) -> &str` next to `output_rect_of` (`output_name_of` is taken
    by `state/outputs.rs` for a surface).
  - `apply_geometry`: xdg `Fullscreen` state and the geometry key use `fullscreen_advertised()`.
    Borderless placements fill the output without advertising fullscreen.
  - `apply_geometry`: X11 path and the Smithay "already current" path call `settle_fullscreen(id)`.
  - `settle_geometry_transaction`: on ack or the bounded deadline, calls `settle_fullscreen(id)`.

## Hunks for other owners (not applied by me)

1. Output hot-plug / refit (where `WindowModel::retain_work_areas` and `record_work_area` are
   called): when an output returns, re-request its suspended windows with its full rect:

   ```rust
   for id in self.model.suspended_fullscreen_on(name) {
       self.set_fullscreen_requested(id, Some(name), true);
   }
   ```

   Verify that `retain_work_areas` receives the live output names on hot-unplug. I did not check that call site.

2. `xwayland.rs` (around the `self.model.set_fullscreen(id, output, true)` call): it still compiles
   through the wrapper, with no owner. To get per-output ownership for X11 windows, call
   `self.model.set_fullscreen_on(id, Some(name), output, true, FullscreenIntent::Requested)`.
   Not done here; X11 is G02/G03/G04 territory.

3. Anything that tests `Mode::Fullscreen` for the xdg state must use `Managed::fullscreen_advertised()`
   instead. Current Wayland call sites are updated; grep before adding new ones.

## Not done / unverified

- No compile, no tests run (no cargo by workers). Test names: `request_on_named_output_*`,
  `fullscreen_on_one_output_*`, `fullscreen_on_another_workspace_*`, `topmost_fullscreen_window_*`,
  `unfullscreen_restores_*`, `moving_a_fullscreen_window_*`, `borderless_covers_*`,
  `zero_sized_output_*`, `losing_the_owning_output_*`, `pending_becomes_effective_*`,
  `a_windowed_window_*`.
- No frame or real-session evidence. G05 acceptance (TF2 fullscreen at the requested output) needs a live run.
- Borderless intent has no caller yet; it is modelled and tested, not wired to any request.
- REEMIT NEEDED: none (no TS mirror).
