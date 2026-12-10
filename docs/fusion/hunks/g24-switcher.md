# G24 / G25 / G29: Wayland Alt+Tab switcher (hunks for other owners)

Scope: `control/switcher.rs` (owned), `input/shortcuts.rs` (Alt+Tab arm), and one
keysym hook in `input/keyboard.rs`. Nothing compiled or run: no cargo by policy. Each
fix is pure-tested in `control/switcher.rs` (`thumb_tests`), but the tests are unrun.

## Done in this change

- Alt+Shift+Tab (`ACTION_WINDOW_SWITCH_PREV`) had no arm in Wayland `dispatch_action`, so
  the reverse bind was dead. It now opens on the last window or steps backward.
- A repeated Tab now sends `immediate: true` on `WindowSwitcherChanged`. It was always
  `false`, so the shell always waited its 150 ms `HOLD_DELAY`, and a second press did not
  show the card at once. The first open stays `false`.
- Escape while the switcher is open cancels it (`cancel_open_switcher`). The press and
  its release are swallowed, so the focused game never gets the key. Keysym `0xff1b`.
- Windows destroyed mid-switch are pruned on each step and on finish (`prune_gone`). The
  highlight stays on the same window when it survives, otherwise it clamps. Finish no
  longer activates a destroyed window, and an empty list closes the switcher.

## Hunk for the input owner: `input/keyboard.rs` (already applied, review it)

- New const `KEYSYM_ESCAPE: u32 = 0xff1b` after `KEYSYM_SUPER_R`.
- In `on_key`, inside the `Pressed` branch, before the `kbd_grab` check: if the keysym is
  Escape and `state.control` reports `cancel_open_switcher()`, record the swallow and
  return `Intercept(None)`.

## Hunk for the destroy owner: `handlers.rs` (not applied, optional)

Pruning already covers destroyed windows lazily. An eager prune would also drop their
pixels from `ThumbCache` at once. Next to `self.model.remove(id);` (about line 1163):

    self.switcher_forget(id);

`switcher_forget` is not written yet. The lazy path is enough for correctness.

## Open findings (not fixed here, owners below)

1. Overlay above fullscreen (G22 scene stacking). The card is an `Overlay`
   override-redirect X surface from `flamewm-ui-x11`. Whether XWayland stacks it above a
   fullscreen game is not verified. Check the `unmanaged_below` / `unmanaged_above` chain
   in `xwayland.rs` (around line 1515) and the fullscreen suppression in `render/mod.rs`.
   This is the likeliest reason no indicator shows over the game.
2. Alt press is forwarded to the game before Tab is known. The press is not retractable,
   so the game sees Alt down and then Alt up. Only a deferred Alt would avoid this, and
   that would break hold-Alt games. Accepted, documented.
3. Pointer lock/confine on focus change (G12). `set_focus` in `state/focus.rs` has no
   constraint release. Constraint sync runs on motion in `input/pointer.rs`. Whether a
   switch to another window drops a game's lock is unverified.
4. Lock: `cancel_switcher` runs on lock (`session_lock.rs:173`) and thumbs are cleared.
   Titles are only published while the switcher is open, so no title leaks after lock.
   Capture-restricted (content-protected) windows are not checked.
5. Wake: `emit_signal` writes to the bus directly. If the bus write queues
   (`sync_write_watch`), the signal waits for writability. Not verified on a live bus.

## Next units

- G22 owner: verify the card's stacking over fullscreen (finding 1) with a fullscreen
  fixture and a frame capture.
- G12 owner: confirm lock/confine release and reacquire on switch away and back (finding 3).
