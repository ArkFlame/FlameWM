# G19 / G21 / G28 / G29 / G31 DRM hunks (not compiled, not live)

Gate status: UNVERIFIED. No cargo, fmt, clippy, test or build was run. No live DRM was touched.
Visual status: not run. Nothing here is PASS until a read frame and a unit test run say so.

## Landed in the owned drm files

- `drm/lease.rs` (new, `mod lease;` in drm/mod.rs): pure `ModeLease<M>` per output with `Owner
  {window, generation}`, `Begin {Validate, Held, AlreadyThere, Busy}`, `Release {Idle, NotOwner,
  Restore, Dropped}`, `EndReason` (FocusLost, AltTabConfirmed, Minimized, Exit, Crash, Vt, Hotplug,
  Suspend), and `plan_mode` (default keeps desktop mode; XWayland emulation, user pins, non-native
  and not-opted-in all keep it). Tests in the file. `forget()` covers unplug without a commit.
- `drm/scaling.rs` (new, `mod scaling;`): `fit_rect` (Stretch, Fit, Integer), `scale_path` returns
  `Native | PlaneScale(rect) | GpuOnePass(rect) | Reject(reason)`. `PlaneScale` only when the plane
  exposes scaling and the rect covers the output. Tests in the file.
- `drm/mod.rs`: `ScanoutEligibility.no_switcher_overlay` (G28). `scanout_eligible` returns
  `Err("switcher_overlay")` while the control service reports the switcher open. `scanout_candidate`
  computes it from `state.control`. The existing precheck test gained the new field and one case.
  Rejection table is 13 names, within its 14 slots.
- `drm/mod.rs` `OutputSurface.lease: lease::ModeLease<DrmMode>`; `drm/outputs.rs` init
  `lease: super::lease::ModeLease::new()`.
- `rollback.rs` unchanged. It is the commit-side authority for lease restores (`begin`, `commit_failed`,
  `commit_succeeded`, `abandon`).

## Hunk A: lease hooks (G19, G21), owner = state/focus and input/shortcuts owners

Hook the lease from the fullscreen focus model, one owner per output:
1. Fullscreen window gains focus on a native output and `plan_mode` returns `Temporary`:
   `let target = ...; match out.lease.begin(owner, target, out.current_mode()) { Validate{target} =>
   test_state(target); if ok { out.lease.validated(); rollback.begin(ConnectorState{mode: target, ..});
   real commit; if ok rollback.commit_succeeded() else { out.lease.rejected()?; rollback.commit_failed() } }
   else { out.lease.rejected(); }, Busy{..} => keep desktop, log }`.
2. Release with `EndReason::FocusLost | AltTabConfirmed | Minimized | Exit` on the owning output only:
   `match out.lease.release(owner, reason, &out.current_mode()) { Restore{to, ..} =>
   rollback.begin(ConnectorState{mode: to, ..}); commit; commit_succeeded, Dropped|Idle|NotOwner => {} }`.
3. Crash: the session wrapper or the window-destroy path calls the same release with `EndReason::Crash`.
4. VT switch and suspend (`drm/resume.rs`, `kept_fd_resume` / `pauses_scanout` path): release every
   output's lease with `EndReason::Vt` or `EndReason::Suspend`. Best effort: a failed restore while
   paused is dropped, and the next resume re-reads the mode.
5. Hotplug (`drm/hotplug.rs`, the primary-lost path and `outputs.rs` `drop_outputs`): release with
   `EndReason::Hotplug` when the output still exists, otherwise `forget()`. Never touch another output.

Owner identity: the lease is keyed on `Owner {window, generation}`. Re-fullscreen bumps the generation.

## Hunk B: switcher open and close repaint (G28, G29)

`control/switcher.rs` `begin_open` / `cancel_switcher` / `finish_switcher_if_released`: request a
redraw on open and on close. `no_switcher_overlay` is evaluated per paint, so the frame after
open composes (`frame_flags(path, false)` drops `ALLOW_PRIMARY_PLANE_SCANOUT`) and the frame after
close returns to scanout only when `scanout_eligible` passes and the atomic test in
`DrmCompositor::render_frame` accepts it. Owner of the redraw call: `state/redraw.rs`.
Residual risk to read in a frame capture: a switcher open that does not schedule a paint would keep
the last scanned-out frame under the overlay.

## Hunk C: scaling path wiring (G31), owner = outputs.rs plane query and render path

- `outputs.rs` `build_output`: query the primary plane `SRC_*`/`CRTC_*` scaling capability and store
  it on `OutputSurface` (new field, not added here). Until then `plane_scaling` is `false`.
- `drm/mod.rs` `scanout_candidate`: replace `covers_output` with
  `matches!(scale_path(window_size, output_size, facts), ScalePath::Native | ScalePath::PlaneScale(_))`
  once the plane flag is real. Today `covers_output` is kept as is, so lower-res content still
  composes, which matches current behaviour.
- Composition path: `GpuOnePass(rect)` is one textured draw into `rect`. Nearest sampling for
  `Aspect::Integer`, linear otherwise. The renderer owner must not add a second resampling stage.

## Upstream evidence (read-only `.vendor`)

- gamescope `src/Backends/DRMBackend.cpp` lines 1711, 3230, 3255: `needs_modeset` set only on real
  mode or topology change; line 1858 `DRM_MODE_ATOMIC_ALLOW_MODESET` only on that path. Focus changes
  do not modeset.
- kwin `src/backends/drm/drm_commit.cpp` lines 155 and 164: TEST_ONLY commit is a separate call from the
  real commit, so a probe never promotes state.
- cosmic-comp `src/backend/kms/surface/mod.rs` 1053-1055 (already cited in `frame_flags`): clear the
  overlay bit for fullscreen.
- jay `src/gfx_api.rs` `DirectScanoutError` (already cited in `scanout_eligible`): scaled or transformed
  buffers are vetoed from direct scanout.

## Gate owed (for the lead, not run here)

- `DrmMode` must be `Clone + PartialEq` for `ModeLease<DrmMode>` and `Rollback<DrmMode>`. The drm crate
  is not in tree to verify. This is the same gate already owed in `docs/fusion/hunks/APPLIED.md`.
- Run `cargo test -p flamewm-wm-wayland drm::lease drm::scaling drm::frame_flag_tests
  direct_scanout_precheck` and `cargo fmt --check`.
- Not done: G21 `resume.rs`/`hotplug.rs` call sites (Hunk A items 4 and 5), G29 focus-return
  no-modeset assertion in the focus owner, a live frame read. Next units: wire Hunk A, run a read frame
  for the switcher-over-fullscreen case, then the plane scaling query (Hunk C).
