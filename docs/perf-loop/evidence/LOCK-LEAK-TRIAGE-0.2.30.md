# Lock-screen leak triage — v0.2.30

Read-only security scout of every first-party capture/render/input path. The Wayland
screencopy path was already hardened in 0.2.28; this triage covers the rest.

## Repaired in the next slice

- **Switcher thumbnails** (`render/switcher_thumbs.rs`): captured covered-window pixels on
  every frame with no lock check, so a switcher opened before lock kept capturing. Now
  gated on live lock state, with cached thumbnails cleared on `enter_lock`.
- **Destructive session actions** (`control-core/lib.rs:487`): any session-bus client can
  request Logout/Reboot/Suspend while locked. **REJECTED with evidence and reverted**:
  the only available default is `Unknown`, so a conservative deny-on-unknown would break
  legitimate logout/reboot from shell/finder/settings until wired; the bypass path
  `dispatch_as_lock_agent` needs real caller authentication. No safe local fix exists.
- **Dock backdrop** (`render/dock_backdrop.rs`): added the missing `session_locked`
  early-return for defense in depth.

## Safe / already gated

Rendering uses the lock surface or a solid cover when locked (`render/mod.rs:1337`, DRM
mirror); desktop capture is dropped (`render/backdrop.rs:1066`); multi-GPU offload scene
is disabled (`render/multi_gpu.rs:434`); clicks and keys reach only the lock surface
(`input/pointer.rs:706`, `input/keyboard.rs:128`, `state/focus.rs:56`); the PPM dump reads
the lock/cover element list. Screenshot D-Bus/portal and screencast stubs either use the
server-refused screencopy path or capture the on-screen lock cover via X11 root `GetImage`.
Clipboard is text-only with secret filtering. There is no first-party remote-desktop or
screen-share pixel stream. X11 lock relies on `XGrabKeyboard` plus a full-root cover and
periodic re-grab rather than a queryable lock flag.

## Deferred with evidence

- **X11 live backdrop glass** (`render-x11/app/live_backdrop.rs:870-925`): `compose_frame`
  calls `XCompositeNameWindowPixmap` on frames behind translucent windows and scales them
  into glass; the crate has no lock-state signal at all. Under lock, those named pixmaps
  can materialize covered-window pixels into shell glass. A correct fix needs a lock-state
  channel from the lock supervisor/loginctl into this crate plus pixmap drop and a
  wallpaper/solid fallback; no safe local patch exists.
- **X11 switcher thumbnails** (`wm-x11/wm/switcher_thumb_x11.rs:47-65`): `NameWindowPixmap`
  plus `GetImage` captures occluded clients, with no lock state in `flamewm-wm-x11`. Same
  pre-lock-open switcher scenario; needs the same lock-state channel.
- **Multi-output lock coverage** is a documented backlog gap, not re-reported here.

## X11 channel residual risk (review finding)

The root CARDINAL property channel is fail-closed for ordinary clients and preserves
unlocked behavior, but it is **not a security boundary**: any client with display access
can write or delete the root property. The supervisor writes once and does not monitor or
re-assert it. This is retained as defense-in-depth only; a real guarantee requires
verifying lock-client liveness or doing captures inside the lock process. Review also
found concrete defects to repair before landing: a duplicate-lock start can clear the
property early, the `Loginctl` lock path never publishes it, the wm-x11 reader does not
check the property type, and cached thumbnails can be served for up to 200 ms after lock.

No runtime claim is made: all findings are static source evidence and the X11 gates need
a live session to verify.
