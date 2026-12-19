# V41 lane report: X11 CSD move trace (read-only lane mxuiz9vm-5ae5aa)

I have completed the trace. Below is the read-only evidence report. No files were edited and no `git`/`cargo` command was run, per the brief.

## Summary

Traced the CSD (`_GTK_FRAME_EXTENTS` → `Decoration::ClientSide`) move/resize and `_NET_WM_STATE` paths. Bottom line:

- The registry **does** contain `TitleDrag` and `Resize` children for CSD windows, so `begin_client_moveresize` does **not** bail at its `find`.
- The drag preview is the **frame rect** (`plan.frame`); for CSD the frame rect equals the client X-window rect. `_GTK_FRAME_EXTENTS` is **ignored** for geometry (used only to classify the window), neither applied nor double-applied.
- The outline **is** cleared in the same root coordinate space on release/cancel; the only weakness is that the clear decision reads the *live* setting rather than what was actually drawn.
- `_NET_WM_STATE` add/toggle of `MAXIMIZED_HORZ+VERT` **is** honored for CSD windows (no decoration guard); the WM has **no** CSD-headerbar double-click path of its own, so maximize depends on the client emitting that message.
- Four concrete defect candidates are identified with line cites and small diff sketches below.

## Findings by question

### Q1 — Does the registry have `TitleDrag`/`Resize` for CSD, or does the `find` return early? — **OBSERVED-IN-CODE**

The registry has a `TitleDrag` child and eight `Resize` children for every managed client, CSD included; `find` succeeds.

- `crates/flamewm-wm-x11/src/frame/resources.rs:127-140` — `region_of` always maps the title-drag XID to `FrameRegion::TitleDrag` (lines 130-131) and the 8 resize XIDs to `FrameRegion::Resize` (136-139).
- `crates/flamewm-wm-x11/src/frame/resources.rs:168-188` — `register` inserts `by_xid` for **all** `resources.children()` (loop 176-186), independent of decoration.
- `crates/flamewm-wm-x11/src/wm/lifecycle.rs:38-55` — `LifecycleIds::resources` always builds 12 children (title_drag = `child_ids[8]`).
- `crates/flamewm-wm-x11/src/wm/manage.rs:630-744` — manage always creates the 12 InputOnly children and calls `registry.register(resources)` (742), for every decoration.
- `crates/flamewm-wm-x11/src/wm/window_state.rs:291-300` — only early-outs are an active session (291-297) and a missing `lookup_by_client` (298-300); the `find` at 301-307 then proceeds to `focus` + `reduce_and_execute` (308-309).

Caveat (OBSERVED): the title-drag and control children are **unmapped** for CSD (`crates/flamewm-wm-x11/src/wm/mod.rs:957-973`, CSD arm at 971 returns true only for `Resize`), but the synthesized `Press` does not consult mapping, so the mov

### Q2 — Which rect is previewed, and is the `_GTK_FRAME_EXTENTS` inset applied/ignored? — **OBSERVED-IN-CODE**

Preview = **frame rect** `plan.frame`, in root coordinates. For CSD this equals the client X-window rect; `_GTK_FRAME_EXTENTS` numeric values are never applied to geometry.

- `crates/flamewm-wm-x11/src/frame/controller/planning.rs:237-242` (move preview) and `313-319` (resize preview) emit `FrameEffect::DragOutline { rect: Some(plan.frame) }`; the leave-max path is `218-223`.
- `crates/flamewm-wm-x11/src/wm/effects.rs:277-294` draws that `RootRect` verbatim (no extent math); `crates/flamewm-wm-x11/src/snap_preview.rs:232-295` configures the ring at those root coords.
- CSD extents are zero: `crates/flamewm-wm-x11/src/wm/window_state.rs:43-47` (`ClientSide | None => FrameExtents::new(0,0)`), passed to the controller at `crates/flamewm-wm-x11/src/wm/controllers.rs:105-106`.
- `_GTK_FRAME_EXTENTS` is parsed only to choose the decoration: `crates/flamewm-wm-x11/src/decoration/policy.rs:144,153-158,180-185`; the values are consumed **nowhere else** (no geometry consumer). Client configure uses `frame_to_client_lo

Conclusion: the inset is **ignored** (not applied, not double-applied). Preview == client X-window rect (which includes GTK's shadow); it is not the "visible content" rect. Live mode uses the same zero extents; the only extra is the X borde

Minor documentation defect (OBSERVED): the `_NET_FRAME_EXTENTS` doc comment is attached to `effective_frame_border` at `crates/flamewm-wm-x11/src/wm/client_state.rs:151-156`, not to `set_frame_extents` (which starts at 163).

### Q3 — Is the outline cleared on release/cancel in the same coordinate space? — **OBSERVED-IN-CODE (yes), with one hypothesis**

Yes. Draw and clear both use `snap_preview` at root coords.

- `crates/flamewm-wm-x11/src/frame/controller/planning.rs:122-132` — `release_tail` prepends `DragOutline { rect: None }` when `!contents_while_dragging`.
- `crates/flamewm-wm-x11/src/frame/controller/reducer.rs:243-257` — `Cancel` emits `DragOutline { rect: None }` under the same condition.
- `crates/flamewm-wm-x11/src/wm/effects.rs:295-299` — `rect == None` calls `snap_preview.hide()` with no geometry; `snap_preview.rs:297-308` hides the same root-positioned window. `pointer.rs:297-299` also hides on release.

HYPOTHESIS: the clear decision reads the **current** `contents_while_dragging` (`controllers.rs:111`, `reducer.rs:124/247`, `planning.rs:128`), not the value in force when the outline was drawn. If the setting flips to live mid-drag, the re

### Q4 — `_NET_WM_STATE` add/toggle of `MAXIMIZED_HORZ+VERT` for a CSD window — **OBSERVED-IN-CODE (WM maximizes); client-side is HYPOTHESIS**

The WM maximizes CSD windows on the client message; there is no decoration guard.

- `crates/flamewm-wm-x11/src/wm/events.rs:1307-1319` → `apply_net_wm_state`.
- `crates/flamewm-wm-x11/src/wm/events.rs:1464-1485` — `plan_net_wm_state` collapses the `HORZ`+`VERT` pair to a single `StateStep::Maximize` (1470-1472), so `action=2` toggles once, not twice.
- `crates/flamewm-wm-x11/src/wm/events.rs:1372-1379` — compares against `is_maximized()` via `net_wm_state_enable` (1430-1438) and calls `toggle_maximize`.
- `crates/flamewm-wm-x11/src/wm/window_ops.rs:613-636` — `toggle_maximize`/`commit_maximize`, no CSD special case; `reducer.rs:355-358` → `toggle_placement` (`320-353`) → `full_configure` with CSD extents 0; state published at `client_state

Crucially, the WM has **no CSD titlebar double-click path**: `title_click_release` (`reducer.rs:290-317`) is reachable only through a `Move` session started by the WM's `TitleDrag` child, which is unmapped for CSD (`mod.rs:971`). So a CSD h

## Changes

- None — read-only trace, no edits made (per brief).

## Defect candidates and minimal diffs (text)

**D1 — CSD maps Flame resize grips over the client's edges (likely "handles"/press interception).** `crates/flamewm-wm-x11/src/wm/mod.rs:971` maps the eight resize children for `ClientSide`, contradicting `decoration/policy.rs:9` and `docs/
```rust
// crates/flamewm-wm-x11/src/wm/mod.rs
-        Decoration::ClientSide => matches!(region, Some(FrameRegion::Resize(_))),
+        Decoration::ClientSide => false,
```
and update the `windowed_corner_grip_stays_mapped` test (`mod.rs:992-1003`) to assert `false` for `ClientSide`, and the comment at `mod.rs:954-956`.

**D2 — `Cancel` leaves `placement.current` at the last outline rect while the native frame never moved (stale/offset preview on the next drag).** During an outline drag `store_controller` updates only `state.placement` (`interaction.rs:104-
```rust
// crates/flamewm-wm-x11/src/frame/controller/reducer.rs, Cancel arm
let (mode, start) = match state.session {
    InteractionSession::Move(m)   => (m.start_placement.mode, m.start_placement.rect),
    InteractionSession::Resize(r) => (r.start_placement.mode, r.start_placement.rect),
    _ => return (state, vec![FrameEffect::Noop]),
};
let contents = state.contents_while_dragging;
state.placement.mode = mode;
state.placement.current = start;
if mode == PlacementMode::Floating { state.placement.floating_restore = start; }
state.session.cancel();
let mut effects = if contents {
    full_configure(start, state.extents)          // revert a live drag
} else {
    vec![FrameEffect::DragOutline { rect: None }] // outline never moved the frame
};
effects.extend([FrameEffect::Ungrab, FrameEffect::SnapPreview { target: None }]);
(state, effects)
```

**D3 — CSD restore-anchor height is zero, so dragging a maximized CSD window jumps.** Press uses `move_anchor(pointer, start_rect, state.extents.titlebar_h)` (`reducer.rs:54`) and `maximized_restore_rect(..., state.extents.titlebar_h)` (`re

**D4 — `begin_client_moveresize` skips pointer prep done by the real frame-press path.** `pointer.rs:92,100` reset `edge_drag` and call `snap_preview.prepare` before a frame press; `window_state.rs:308-309` does not. Smallest diff: mirror t
```rust
// crates/flamewm-wm-x11/src/wm/window_state.rs, before `self.focus(client)?`
self.edge_drag = None;
self.snap_preview.prepare(self.conn, self.screen().root);
```

## Verification

- No `git`/`cargo` commands run (shared-checkout prohibition), no builds, no edits — as required by the brief. All findings are from static reading with `read`/`grep`.

## Follow-ups

- Runtime confirmation is still owed: which of D1/D2/D3 actually produces the observed "old/offset outline" and the failed double-click on Remmina. The GTK-side question (does GTK3 emit `_NET_WM_STATE` for a CSD headerbar double-click, or r
- Q4's WM path is correct in code, so the "does not maximize" symptom should be checked with `FLAMEWM_DEBUG`/counters (`client_message_maximize_total`, `counters.rs:169/228`) to see whether the message arrives at all.
- If the intended contract is "CSD maps resize grips" (`wm/mod.rs:954-956`), then D1 inverts: the code is right and `decoration/policy.rs:9` / `docs/CSD.md:22-24` are stale and must be corrected instead.

Status: PASS
