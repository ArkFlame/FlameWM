# Tile workspace: minimal wiring plan

Status: implemented in the night worktree on both engines, not compiled (no cargo in this run).

## Problem

`flamewm-window-core/src/tiling.rs` has four auto-layouts (`master_stack`, `columns`, `monocle`,
`dwindle`) and a `tile()` dispatcher. Nothing calls them. Every placement the WMs make today is one of
eight snap targets (halves and quarters) plus maximize, and `PlacementMode` is matched in 40+ places.
Adding a `Tiled(Layout)` mode would touch every one of those matches.

## Decision: reuse `Snapped(target)`, carry the exact tile beside it

No new placement mode. A tiled window is an ordinary `Snapped(target)` placement whose exact
un-margined rect is stored next to it:

- `target` is the snap target whose canonical rect overlaps the tile most (`nearest_snap_target`).
  It keeps the mode, the shortcut state machine (`next_tile`) and the floating restore working.
- The exact tile is stored where edge-tile resize already stores it: X11 `ManagedClient::snap_resize`
  (`SnapResize { target, tile, rect }`), Wayland `Managed::snap_frame` plus a new `snap_tile` record.
- Margin is applied by the existing per-backend path (`margined_rect` on X11, `apply_window_margin` on
  Wayland), so tiles are computed with gap 0 and the margin is never applied twice.

## Layout

- `tiling::WORKSPACE_LAYOUT = Layout::MasterStack` (one master on the left, the rest stacked right).
- Floating by default: a workspace tiles only when the action runs. No per-workspace state is added,
  so the action is a one-shot arrange. Windows opened later stay floating.
- Fewer than 2 eligible windows: no-op. A single window keeps its floating rect.

## Action

- `ACTION_TILE_WORKSPACE = "TileWorkspace"` in `flamewm-api/src/shortcuts.rs`.
- Default binding `Super+Shift+T` in `flamewm-platform/src/shortcuts.rs` (no existing chord uses it).
- Dispatch: X11 `wm/events.rs` action match, Wayland `input/shortcuts.rs` `dispatch_action`.

## Eligible windows

Same workspace as the focused window, not minimized, on the same work area (output) as the focused
window, and in `Floating` or `Snapped` placement. Excluded: maximized, fullscreen.

- X11 also excludes sticky, transient and non-`Normal` kinds (`WindowKind`).
- Wayland has no transient or kind data on `Managed`, so every visible window is eligible. Known gap.

Order: the focused window first (master), then the rest, X11 by XID, Wayland topmost first.

## Reflow on Wayland

Wayland re-lays out snapped windows from their target on every reflow (`configure` for margin or
titlebar, `set_client_min`, work-area changes). Without help, a tile such as a third-height stack slot
would collapse onto its canonical target and overlap its neighbours.

Fix in `model/geometry.rs::relayout_snapped`: if `snap_tile` is set, reuse it. When the work area
changed, rescale the tile from the stored work area to the new one with `tiling::rescale_tile`, which
maps each edge separately so shared edges stay shared. If the client's minimum does not fit the
custom tile, fall back to the canonical target, as before. `snap_to` clears `snap_tile`. `snap_to_tile`
sets it. `resize_snapped_edge` also records it, so edge-tile resize survives a reflow as well.

X11 needs no reflow change: snapped placements keep their stored `current` rect, and `snap_resize`
already holds the tile while the placement still matches.

## Edge cases

- Work area changed on X11: the window keeps its rect, as today for every snapped window.
- Client minimum larger than the tile: the window keeps the canonical snap placement, never a rect
  under its minimum.
- Focused window not eligible (maximized or fullscreen): it is not part of the arrangement.
- Windows on another output: untouched.

## Deferred (next units)

1. Per-workspace tiled flag, so the shortcut toggles back to floating (restore `floating_restore`).
2. Layout choice from settings (`Columns`, `Dwindle`) instead of the constant.
3. Wayland transient and dialog exclusion (needs parent data on `Managed`).
4. Re-tile when a window opens or closes on a tiled workspace.
5. Verification: `cargo test -p flamewm-window-core`, `-p flamewm-wm-x11`, `-p flamewm-wm-wayland`,
   `-p flamewm-platform`, via `scripts/check-changed` in a session that is allowed to build. Screenshot
   of tiled X11 and Wayland sessions, read as an image.
