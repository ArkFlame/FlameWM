# G23: Alt+Tab card above fullscreen on X11

## Problem

The switcher card is an override-redirect overlay (`SurfaceRole::Overlay`, see
`crates/flamewm-render-x11/src/surface_controller/lifecycle.rs`). The WM never manages it, so
it only gets raised once, on map. Any later WM raise of a fullscreen frame (`set_fullscreen`
raises the frame to the top; `focus_with_stacking` raises the focused frame) puts the game
above the card.

## Reference findings

- `.vendor/xfwm4-master/src/cycle.c` (`clientCycleFocusAndRaise`, about lines 196-228):
  before raising the new target, the previously focused window is dropped out of the
  fullscreen layer with `clientAdjustFullscreenLayer (focused, FALSE)`. Stacking is layer-based
  (`clientSetLayer`, `WIN_LAYER_FULLSCREEN`), and the cycle raise only happens after the
  fullscreen layer is released. The popup itself is not restacked by the cycle code.
- `.vendor/icewm-master/src/wmswitch.cc` (`changeFocusTo`, about lines 113-121): the switch runs
  under `YFullscreenLock` and `YRestackLock`, so fullscreen layer changes and restacks are
  batched; `restackWindows()` runs once at the end. Fullscreen frames are kept in their own
  layer through `updateLayer()` (about lines 257-258 and 520-522).
- Common rule of both: the fullscreen layer is a layer, not a raise. The switcher stays above
  it by ordering, and no client raise is allowed to cross it during a switch.

Not verified in this pass: the exact layer constant order in xfwm4 and icewm's popup layer.

## Decision for FlameWM

FlameWM has no layer for unmanaged windows, so it follows the same rule with a narrow check:

1. The shell's overlay surfaces set `_NET_WM_STATE` = `_NET_WM_STATE_ABOVE` +
   `_NET_WM_STATE_STAYS_ON_TOP` (`set_overlay_above_state` in
   `crates/flamewm-render-x11/src/app/window_properties.rs`). Their type stays
   `_NET_WM_WINDOW_TYPE_NOTIFICATION`.
2. A card is an unmanaged root child with type NOTIFICATION and state ABOVE
   (`is_switcher_card`). Managed frames never count.
3. While a switcher session is open, every WM path that raises a frame (`focus_with_stacking`,
   `set_fullscreen` enable) calls `raise_switcher_cards`. Cards are restacked to the top only
   when a non-card root child sits above them (`cards_to_raise`). Cards are not managed, so the
   EWMH client list does not change.
4. On close, `end_switcher_session` calls `enforce_stack_layers`, which restores the managed
   layer order.

Limits: all `Overlay` surfaces get the ABOVE state, so an OSD or notification raised during a
switcher session is also lifted. That matches the intent (OSDs must show over fullscreen).

Pure tests: `wm/stack_layer.rs`, module `stack_layer_tests`.
