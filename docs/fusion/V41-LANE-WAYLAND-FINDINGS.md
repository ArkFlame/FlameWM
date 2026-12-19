# V41 lane report: Wayland xdg-shell review (read-only lane mxuizj7n-799c9b, unverified by runtime)

## Summary

Read-only review of the V41 Wayland path. No files edited, no builds/tests run (both forbidden by the brief). Six defects found; three are user-visible (surface placement vs. `xdg` window geometry, swallowed release on client-initiated grabs, unanswered maximi

---

## Q1 — Is the move preview/outline positioned from the surface origin or the window-geometry origin?

**Answer: it is positioned in window-geometry (model) space — which is the protocol-correct space — but the client surface is drawn and hit-tested as if its origin were that same rect, so the `xdg` geometry offset is applied zero times instead of once.** Geome

### F1 — `xdg_surface` window-geometry offset is not subtracted from the surface origin (draw, hit-test, capture, stamp) — **OBSERVED-IN-CODE**, user-visible

Model rect == window-geometry rect (configure sends that size): `state/mod.rs:1966` `state.size = Some(Size::from((managed.rect.w, managed.rect.h)))`. Per `xdg-shell`, the client's surface is then `geometry.size + shadow` and the *visible frame* is at `surface

- `render/mod.rs:703` — `surface_elements(renderer, surface, rect.x, rect.y, scale)` (1:1 managed path); `managed_client_elements` never reads geometry.
- `render/mod.rs:715` — stretched fallback `physical_point(rect.x, rect.y, scale)`.
- `xwayland.rs:1301-1308` — `client_origin` returns `(rect.x, rect.y)` for every managed window (`"Global origin of a managed window's client (0,0)"`).
- `input/pointer.rs:980-983` — `window_surface_frame` fallback `(f64::from(rect.x), f64::from(rect.y))`.
- `render/backdrop.rs:1328` — `collect_desktop_stamp` for `SceneItem::Managed` uses `managed.rect` as the surface origin.
- `presentation.rs:375-384` — `Placement::origin_for_window` (exactly this subtraction) is referenced only by the test at `presentation.rs:1044-1052`.
- Precedent: `.vendor/kwin-master/src/xdgshellwindow.cpp:164-168` — `rect.left() + borderLeft() - m_windowGeometry.left()`; `m_windowGeometry` from `xdgSurface()->windowGeometry()` at `:625` and `:1865`.

Consequence: a GTK3 CSD client (geometry e.g. `(12,10)`) is drawn with its visible frame at `rect.loc + (12,10)`, overflowed 12/10 px past the bottom-right of its tile/maximize rect and clipped there; the tiling/snap/resize-edge math stays at `rect`. The snap/

**Smallest diff (illustrative, not applied).** `client_origin` becomes the true surface origin; the three call sites that bypass it with `rect.x/rect.y` follow it; the popup origin must add the offset back exactly once (see F2).

```rust
// xwayland.rs:1301  (handlers.rs:2556 helper promoted to pub(crate))
 pub fn client_origin(&self, id: WindowId) -> Option<(f64, f64)> {
-    if let Some(placement) = self.window_placement(id) {
-        let origin = placement.origin();
-        return Some((origin.x, origin.y));
-    }
-    let rect = self.model.get(id)?.rect;
-    Some((f64::from(rect.x), f64::from(rect.y)))
+    let (x, y) = if let Some(placement) = self.window_placement(id) {
+        let origin = placement.origin();
+        (origin.x, origin.y)
+    } else {
+        let rect = self.model.get(id)?.rect;
+        (f64::from(rect.x), f64::from(rect.y))
+    };
+    // The surface (0,0) sits `geometry.loc` up-left of the window geometry the model rect names:
+    // a CSD client draws its shadow outside the geometry it declared.
+    let surface = self.window_wl_surface(id)?;
+    let (gx, gy) = crate::handlers::xdg_window_geometry_offset(&surface);
+    let (sx, sy) = self.window_stretch(id).unwrap_or((1.0, 1.0));
+    Some((x - f64::from(gx) * sx, y - f64::from(gy) * sy))
 }

// render/mod.rs:702-704
-    let Some((sx, sy)) = client_stretch(state, id, surface, rect) else {
-        return surface_elements(renderer, surface, rect.x, rect.y, scale);
-    };
+    let (ox, oy) = state.client_origin(id).unwrap_or((f64::from(rect.x), f64::from(rect.y)));
+    let (ox, oy) = (ox.round() as i32, oy.round() as i32);
+    let Some((sx, sy)) = client_stretch(state, id, surface, rect) else {
+        return surface_elements(renderer, surface, ox, oy, scale);
+    };

// render/mod.rs:714-717
-        .unwrap_or_else(|| {
-            let legacy = physical_point(rect.x, rect.y, scale);
-            (legacy.x, legacy.y)
-        });
+        .unwrap_or_else(|| {
+            let legacy = physical_point(ox, oy, scale);
+            (legacy.x, legacy.y)
+        });

// render/backdrop.rs:1327-1329
-                let origin = physical_point(managed.rect.x, managed.rect.y, scale);
+                let (cx, cy) = state
+                    .client_origin(id)
+                    .unwrap_or((f64::from(managed.rect.x), f64::from(managed.rect.y)));
+                let origin = physical_point(cx.round() as i32, cy.round() as i32, scale);

// input/pointer.rs:979-983
-            None => (
-                (f64::from(rect.x), f64::from(rect.y)),
-                None,
-                (f64::from(rect.w), f64::from(rect.h)),
-            ),
+            None => (
+                self.client_origin(id).unwrap_or((f64::from(rect.x), f64::from(rect.y))),
+                None,
+                (f64::from(rect.w), f64::from(rect.h)),
+            ),
```

### F2 — Popup origins are correct today only because F1 is wrong; the fix must add the parent offset back once — **OBSERVED-IN-CODE**

`scene.rs:411-424` draws a popup at `client_origin(id) + smithay_offset*stretch`. Smithay's offset is relative to the parent's **window geometry** (`smithay-0.7.0/src/desktop/wayland/popup/mod.rs:83-99` reads `XdgPopupSurfaceData.current.geometry`, i.e. the po

```rust
// scene.rs:413-424
         let (client_x, client_y) = state
             .client_origin(id)
             .map_or((managed.rect.x, managed.rect.y), |(x, y)| {
                 (x.round() as i32, y.round() as i32)
             });
+        // Popup geometry is stated relative to the parent's window geometry, which sits
+        // `geometry.loc` inside the parent surface: fold that offset in once (same as
+        // `State::popup_target`).
+        let (gx, gy) = state.window_geometry_offset(id).unwrap_or((0.0, 0.0));
         for (popup, offset) in PopupManager::popups_for_surface(&surface) {
-            let dx = (f64::from(offset.x) * sx).round() as i32;
-            let dy = (f64::from(offset.y) * sy).round() as i32;
+            let dx = (f64::from(offset.x) * sx + gx).round() as i32;
+            let dy = (f64::from(offset.y) * sy + gy).round() as i32;
```

`window_geometry_offset(id)` is the promoted `xdg_window_geometry_offset(surface)` at `handlers.rs:2556-2566`, times `window_stretch`.

---

## Q2 — Serial/seat validation, grab release on button release, cancel, destroy

### Correct (not defects)

- Serial is validated against the newest forwarded press, the press's surface tree, a still-held forwarded button, session lock, and window state — `handlers.rs:1096`, `:1125`, `:2483-2498`, `input/pointer.rs:129-140` (`same_tree && serial == request`). The gr
- Seat: ignored (`_seat`), with the single-seat justification at `handlers.rs:1092-1095` / `:1116-1119`. Acceptable for one seat; there is no per-seat serial identity, so a future second seat would need one.
- Cancel: Escape → `state/mod.rs:1266-1295` (restores pre-grab rect, hides ring, reconfigures), wired at `input/keyboard.rs:623` and `drm/events.rs:350`.
- Surface destroy: `handlers.rs:1292-1297` clears the grab and hides the ring; hide-from-workspace on `refocus` `state/focus.rs:361-366`; session lock `session_lock.rs:528`; output loss `state/outputs.rs:237`.
- A second `move_request` during a grab is refused via `client_grab_window_allows` (`state.grab.is_none()`, `handlers.rs:2590-2596`).

### F3 — A client-initiated grab swallows the button release the client saw — **OBSERVED-IN-CODE**, user-visible

`input/buttons.rs:105-106` computes `ends_grab = !pressed && self.grab.is_some()`, and `consumed = ends_grab` gates delivery at `:279-302`. That is right for a compositor grab (Super+drag), whose press was consumed at `:208-233`, but `move_request`/`resize_req

```rust
// state/mod.rs:570-590 — one flag on the two variants
 pub enum Grab {
     Move { … , titlebar: bool, client_owned: bool },
     Resize { … , edge: ResizeEdge, client_owned: bool },
 }
+impl Grab {
+    /// True when the client asked for the drag (`xdg_toplevel.move`/`resize_request`): it saw the
+    /// press, so it must see the release. A compositor grab swallowed the press and both.
+    pub const fn client_owned(self) -> bool { … }
+}
// handlers.rs:1105 / :1139 — pass `true`; buttons.rs:222, :225, :252, :260 — pass `false`.
// input/buttons.rs:104-106
-        let ends_grab = !pressed && self.grab.is_some();
+        let ends_grab = !pressed && self.grab.is_some_and(|grab| !grab.client_owned());
         let mut consumed = ends_grab;
```
(The `self.grab = None` at `:204` still ends the drag.)

### F4 — Any button release ends a move/resize grab — **OBSERVED-IN-CODE**, minor

Same two lines: the grab is not tied to the button that started it, so pressing a second button mid-drag and releasing it ends the move and commits the rect (`input/buttons.rs:118-205`). Smallest fix: store `button: u32` in both variants and require `!pressed 

---

## Q3 — Do maximize/unmaximize configure correctly and restore geometry?

**Size and restore: correct.** `maximize_request`/`unmaximize_request` (`handlers.rs:1203-1209`) → `set_maximized_id` (`:1345-1360`) → `model.rs:1169-1198` `toggle_maximize`: entering stores `maximize_restore_mode`/`maximize_restore_rect` (`:1186-1187`), leavi

### F5 — An idempotent or fullscreen-time maximize/unmaximize request is never answered with a configure — **OBSERVED-IN-CODE**

`handlers.rs:1351-1353`:
```rust
if want_max == is_max || current == Mode::Fullscreen {
    return;
}
```
The sibling fullscreen path deliberately does the opposite, and documents why: `handlers.rs:1409-1421` → `state/mod.rs:1895-1900` `answer_geometry_request` ("A client that asked for a state waits for the configure, so it is never skipped"). A client that sends

```rust
// handlers.rs:1351-1353
-        if want_max == is_max || current == Mode::Fullscreen {
-            return;
-        }
+        if want_max == is_max || current == Mode::Fullscreen {
+            // A state request is always answered: the client waits on the configure. Same rule as
+            // the fullscreen path (`answer_geometry_request`).
+            self.answer_geometry_request(id);
+            return;
+        }
```

**HYPOTHESIS** (not proven, no second read): a maximize requested while `Mode::Fullscreen` is dropped rather than remembered, so `unfullscreen` restores the pre-fullscreen mode (`model.rs:1176-1195` has no `Fullscreen` arm) instead of honoring the pending maxi

---

## Q4 — Is `_GTK_FRAME_EXTENTS` applied as an inset for XWayland clients?

### F6 — The extents are used only as a boolean; the values are never read, and no inset is applied — **OBSERVED-IN-CODE**, user-visible

- `xwayland.rs:658-672` `gtk_frame_extents_nonzero` reduces the property to `any(edge != 0)`; the cache at `:185`/`:660-670` stores a `bool`; `map_properties` reads it into `MapProperties.gtk_frame_extents_nonzero` (`:731`, `:808`).
- Its only consumer is the decoration *decision*: `xwayland.rs:2300-2307` `x11_frame_is_client_side` → `model.rs:289-297` `x11_client_side` (suppresses the titlebar band). No geometry path touches it.
- The X11 configure target is the raw model rect: `state/mod.rs:1923-1932` `size = x11_target_size(…)` with `(managed.rect.w, managed.rect.h)` and `target = Rectangle::new((rect.x, rect.y), size)`. For a GTK window with extents `(l,t,r,b)` the WM should config
- Precedent inside the repo is also incomplete: `flamewm-wm-x11/src/decoration/policy.rs:153-158` parses the four values, but `:175-183` uses them only to yield `Decoration::ClientSide`, and `wm/client_state.rs:110-128` publishes `_NET_FRAME_EXTENTS` from `con

Smallest diff — keep the numeric extents instead of the verdict and fold them into the two places that map model rect ↔ X11 window:

```rust
// xwayland.rs:658  (new: numeric, the boolean becomes `!= [0; 4]`)
+    /// `_GTK_FRAME_EXTENTS` as `(left, top, right, bottom)`, `None` when unset.
+    pub fn gtk_frame_extents(&self, window: X11Window) -> Option<[u32; 4]> {
+        let v = self.read32(window, self.gtk_frame_extents, AtomEnum::CARDINAL);
+        (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
+    }
-    pub fn gtk_frame_extents_nonzero(&self, window: X11Window) -> bool { … }

// state/mod.rs:1929-1932 — place the window up-left by the extents, size it plus the extents
-            let target = Rectangle::<i32, Logical>::new(
-                Point::from((managed.rect.x, managed.rect.y)),
-                Size::from(size),
-            );
+            // `_GTK_FRAME_EXTENTS` is drawn outside the window geometry the model rect names.
+            let (l, t, r, b) = self
+                .x11_gtk_extents(id)
+                .map_or((0, 0, 0, 0), |[l, t, r, b]| {
+                    (l as i32, t as i32, r as i32, b as i32)
+                });
+            let target = Rectangle::<i32, Logical>::new(
+                Point::from((managed.rect.x - l, managed.rect.y - t)),
+                Size::from((size.w + l + r, size.h + t + b)),
+            );
```
(This is the same inset KWin applies for `X11Window` frame margins; it must be excluded from the fullscreen branch on `:1919-1928`, which already overrides the size.)

---

## Brief contract

| Criterion | Status | Evidence |
|---|---|---|
| Q1 answered (surface vs. geometry origin, consistent draw/clear/hit-test/maximize) | **MET** | F1 (`render/mod.rs:703`, `xwayland.rs:1301`, `input/pointer.rs:980`, `render/backdrop.rs:1328`, `presentation.rs:375-384` unused), F2 (`scene.rs:411-424`), draw/cl
| Q2 answered (serial/seat, release, cancel, destroy) | **MET** | Correct paths listed (`handlers.rs:1096`, `input/pointer.rs:129-140`, `state/mod.rs:1266`, `handlers.rs:1292`); F3 (`input/buttons.rs:105-106`, `:279-302`), F4 (same lines) |
| Q3 answered (size, restore, configure) | **MET** | `handlers.rs:1345-1360`, `model.rs:1169-1198`, `state/mod.rs:1965-1979`; F5 (`handlers.rs:1351-1353` vs `:1409-1421`) |
| Q4 answered (extents inset) | **MET** | F6 (`xwayland.rs:658-672`, `:2300-2307`, `state/mod.rs:1923-1932`) |
| `file:line` + OBSERVED-IN-CODE / HYPOTHESIS per finding | **MET** | Above; only the fullscreen-pending-maximize note and the "motion is delivered during a grab" support are HYPOTHESIS |
| Smallest concrete diff per defect, as text | **MET** | Six diffs above; all illustrative, nothing written to disk |
| Read-only: no edits, no `git`, no `cargo` | **MET** | No file modified; only `grep`/`read`/vendor + registry inspection were used |

**Not done:** no build/test/type-check (forbidden by the brief), so none of the quoted diffs is compile-verified; the popup/jitter consequences in F2 and the fullscreen interaction in F5 are reasoned from source, not exercised at runtime.

**Risk:** F1's diff touches the shared surface-origin conversion used by hit-testing, capture/constrain rects, backdrop cache stamps and popups — it must land as one slice with F2, or CSD popups and decal stamps will shift by the shadow offset.

Status: PASS
