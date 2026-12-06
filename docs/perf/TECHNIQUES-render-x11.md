# render-x11 techniques

Caching and damage-tracking techniques used by the X11 UI renderer, ranked by
expected CPU gain on the slow Intel Bay Trail target. Each entry names the
technique, where it lives, what it saves, the competitor precedent when one
exists, and the risk.

Competitor trees available in `.vendor/` at the time of writing: `ark-master`,
`coconut-main`, `CodexBar-main`, `cosmic-epoch`, `creamui-main`,
`cursors-icons-themes-kdestore`, `FileWheel-main`, `flamewm-c-reference`,
`flamewm-liquid-glass`, `icewm-master`, `iNiR-main`, `kensaku-master`,
`kwin-master`, `labwc`, `libdrm`, `libinput`, `lightdm-main`, `LingmoOS-main`,
`LordOS-main`, `MacTahoe-gtk-theme-main`, `MacTahoe-icon-theme-main`, `mangowm`,
`mate-desktop-master`, `mesa`, `nox-main`, `plasma-workspace`, `qtbase`,
`rustfetch-main`, `RustWebRender-0.0.9`, `sddm-develop`, `seatd`,
`smithay-master`, `starling-main`, `systemd`, `terminator-master`, `vela-main`,
`wlroots`, `xfdesktop-master`, `xfwm4-master`.

## 1. `paint-node-memo`

- Where: `crates/flamewm-render-x11/src/app/scroll.rs` (`PaintNodeCache`, `paint_memo`).
- Saves: one full paint-command emission per unchanged visible node per frame.
  A hover re-emits only the node whose resolved style changed instead of the
  whole scrolled paint list.
- Competitor: KWin schedules a repaint only for the changed scene item
  (`.vendor/kwin-master/src/scene/item.cpp:430`); wlroots accumulates per-node
  scene damage into a damage ring, clipped to the output
  (`.vendor/wlroots/types/scene/wlr_scene.c:439`).
- Risk: low. The memo is differential-tested against a full rebuild over random
  edits (`node_memo_matches_full_rebuild_over_random_edits`).

## 2. `coverage-shape-memo`

- Where: `crates/flamewm-render-x11/src/app/render/shape.rs`
  (`coverage_mask_unchanged`, `store_coverage_mask`) and
  `crates/flamewm-render-x11/src/app/mod.rs` (`CoverageMaskCache`).
- Saves: the coverage rasterization (one span per rect row, then a sort and
  merge), the span hash, and the XShape request whenever the coverage-relevant
  command inputs are unchanged. A hover that recolours a row, swaps text or
  changes a shadow keeps the same mask.
- Competitor: the "forward only changed damage" rule of
  `.vendor/wlroots/types/wlr_damage_ring.c` and the per-slot journal of
  `.vendor/kwin-master/src/backends/drm/drm_layer.cpp:134`; cosmic-comp asks
  each render element for `damage_since`
  (`.vendor/cosmic-epoch/cosmic-comp/src/backend/render/element.rs:148`).
- Risk: medium-low. The projection keeps exactly the fields `build_coverage_scaled`
  reads (rect, effective radius, non-zero alpha, clips), so equality is exact, not
  a hash guess. The memo is tied to the span hash latched by `shape_needs_apply`.

## 3. `paint-style-memo`

- Where: `crates/flamewm-render-x11/src/app/scroll.rs` (`paint_memo`).
- Saves: the resolved-style lookup for every visible node on frames where the
  document revision is unchanged and the node was not hovered, active or
  focused before or after. That lookup clones a whole `Style` for nodes with
  style or geometry overrides, which is most rows of a terminal or menu.
- Competitor: the same idea as KWin's per-item state handling: only items whose
  state changed are re-evaluated (`.vendor/kwin-master/src/scene/item.cpp`).
- Risk: low. Every non-interaction style input bumps `RuntimeDocument::revision`;
  interaction styles are selected by the node's own membership, checked in both
  the old and new state.

## 4. `clip-style-memo`

- Where: `crates/flamewm-render-x11/src/app/scroll.rs` (`clip_chains`, `PaintScratch::clips`).
- Saves: the `clips_descendants` style resolution in the clip-chain walk, with
  the same revision and interaction-membership gate as `paint-style-memo`.
- Competitor: no direct equivalent; it extends the per-item state idea above.
- Risk: low. Only `overflow_x`/`overflow_y` are read, and both are invalidated by
  the document revision or by the node's interaction membership.

## 5. `backdrop-shape-latch`

- Where: `crates/flamewm-render-x11/src/app/render/shape.rs` (`backdrop_shape_key`,
  `StaticShapeKey::Backdrop`).
- Saves: rebuilding and hashing the rounded backdrop mask on every frame. The
  mask is a rounded rect fixed by surface size and corner radius, so it joins the
  existing static-shape latch and is only re-applied after a resize or a clipped
  slide.
- Competitor: no direct equivalent; nearest is KWin's rule that an item only
  schedules a repaint when its state changes
  (`.vendor/kwin-master/src/scene/item.cpp:430`).
- Risk: low. The key carries size and radius; the latch is invalidated whenever
  the applied shape is reset.

## 6. `clip-chain-scratch-reuse`

- Where: `crates/flamewm-render-x11/src/app/scroll.rs` (`PaintScratch`).
- Saves: four allocations per frame (clip ids, clip-chain arena, visible order,
  run clip rects) by keeping them in the window-owned scratch. The chain arena
  and order buffers grow once and are reused for every later frame.
- Competitor: wlroots keeps its damage ring and pixman regions across frames
  (`.vendor/wlroots/types/wlr_damage_ring.c`); KWin keeps a `DamageJournal` per
  swapchain slot (`.vendor/kwin-master/src/multigpuswapchain.cpp:57`).
- Risk: low. Buffers are cleared at the start of each build and never outlive it.

## Skipped

These looked worthwhile but need a compiler, runtime pixel comparison, or files
outside the assigned scope. They are not applied.

- `per-node-coverage-spans`: cache each node's coverage spans and merge only
  changed runs. It avoids re-rasterizing unchanged rows, but proving the merged
  result is pixel-identical to `build_coverage_scaled` needs the full
  differential test suite. Unsafe to land without compiling and testing.
- `shared-command-flattening`: keep per-node commands as `Arc<[PaintCommand]>`
  and present through ranges. It would remove one atomic `Arc<str>` clone per
  text command per frame, but `CachedPaint.commands: Vec<PaintCommand>` and the
  present loop live in `app/render.rs`, which is outside the assigned files.
- `resolved-style-borrow`: avoid the `Style` clone in
  `RuntimeDocument::runtime_style_cow` for nodes with overrides by comparing
  against the override source without materializing a `Style`. Requires a
  `flamewm-render-core` API change, outside this crate.
- `region-paint-by-default`: the planner and strips already exist, but
  correctness depends on runtime pixel comparison (Xft has no XRender clip and a
  stale region leaves partial windows). Cannot be verified without running, and
  `app/damage_plan.rs` is outside the assigned files.
- `xrender-color-memo`: memoize `pixel()` by last colour. It only serves the
  non-XRender fallback; the canonical path fills through XRender. Tiny gain.
- `shape-override-latch`: cache the caller-supplied alpha silhouette by pointer
  and length. A reused allocation could pair a new vector with the old key, so
  it is not exact without an ownership token.
- `dock-mask-latch-contract`: `surface_controller/dock.rs` writes the bounding
  shape without resetting `shape_applied`, which the latch contract requires.
  Fixing it interacts with the band-based dock mask and needs runtime shape
  inspection.
