# Native xdg toplevel gets no wl_pointer events (fsgrid-wayland, nested run)

Status: drop point NOT proven by reading. Narrowed to "wl_pointer.enter/motion/button never
reach the client's listener". No code path between `pointer_target` and smithay's wire send
filters the event. Needs one runtime probe (below) before a fix.

## Evidence

- `/tmp/fsgrid.nRegiB/client.jsonl`: `start`, `configure` x3, `ready`, `shutdown`. No `enter`,
  `motion`, `press`, `release`, `leave` line, even though the client handler
  (`tests/fullscreen-grid/src/fsgrid-wayland.c` ptr_* at lines 76-90) logs each one.
- `/tmp/fsgrid.nRegiB/flamewm-wayland.log`: zero `wl_pointer` lines. Temporary `PTRTRACE` lines
  (50-73) show 9 interior grid points resolving `hit_id=1 surf=true area=true`. All 4 corners
  are outside the window (origin 60,91, size 640x420) and produce no trace, as expected.
- The log ends with `(EE) failed to read Wayland events: Broken pipe`, after the last PTRTRACE.
  `shutdown` in client.jsonl is at 26553 ms, with no `exit` event, so the client did not exit
  via Escape. It lost its connection.
- `inject.jsonl`: XTest motion then button 1 at all 13 points. `presses.tsv` is empty.

## Code path checked (all consistent, no drop found)

1. `on_motion_resolved` (pointer.rs 279-560) always reaches `update_pointer_target` (line 558).
   No early return between the hit and the delivery for a plain motion.
2. `deliver_pointer_focus` (639-683): `seat.get_pointer()` is Some (`seat.add_pointer()` at
   state/mod.rs:742). `sync_pointer_constraints` returns false when no constraint exists. The
   client never locks or confines (`lock=false`), so this is not the gate. `redundant_motion`
   cannot skip the first event: previous focus is None, so `same_surface` is false.
3. Coordinate convention is consistent. `client_mapping` and `to_client_space` return
   `origin + local`. `tree_focus_at` subtracts origin, and smithay (`motion`, mod.rs:795)
   subtracts the focus origin again. Both give surface-local = point - origin. The 800x600
   buffer in a 640x420 placement is a fit/stretch case and does not drop events.
4. No smithay pointer grab is installed by the WM (only `keyboard.set_grab` in handlers.rs:1083
   and popup_grab.rs). Motion reaches `PointerInternal::motion` directly.
5. Smithay delivery (`wayland/seat/pointer.rs`): `WlSurface::enter/motion` send only to
   `known_pointers` whose client is the surface's client (`for_each_focused_pointer`, 222-233).
   `known_pointers` is filled in `wl_seat.get_pointer` (mod.rs:271-289) when the seat has a
   pointer handle. The client does call `get_pointer` in `seat_caps` (fsgrid-wayland.c:133-137).

So the only links not proven are (a) the client's wl_pointer is registered on the seat that
is the focus surface's client, and (b) the bytes reach the client. Both are invisible in the
current logs. The earlier client `ready` line is also not a pointer problem: `toplevel_configure`
ignores the 640x420 size in windowed mode (fsgrid-wayland.c:210-216), so the client commits
its requested 800x600. That is a harness artifact, not the cause.

## Probe (next step, temporary)

Count the wl_pointer resources of the focus client at the moment of delivery. Smithay already
exposes this as `PointerHandle::client_pointers(&Client)`.

```rust
// deliver_pointer_focus, just before `pointer.motion(` (pointer.rs ~673)
if let Some((surface, _)) = focus.as_ref() {
    let n = surface.client().map_or(0, |c| pointer.client_pointers(&c).count());
    eprintln!("PTRPROBE deliver client_pointers={n} same_surface={same_surface} same_location={same_location}");
}
```

## Minimal unit-testable pure check (for the fix, if the probe shows n == 0)

```rust
/// A focused surface needs at least one wl_pointer of its own client to receive motion.
#[must_use]
pub(super) const fn wl_pointer_deliverable(has_focus: bool, client_pointers: usize) -> bool {
    !has_focus || client_pointers > 0
}

#[test]
fn focus_without_client_pointer_is_not_deliverable() {
    assert!(!wl_pointer_deliverable(true, 0));
    assert!(wl_pointer_deliverable(true, 1));
    assert!(wl_pointer_deliverable(false, 0));
}
```

If the probe shows n >= 1 and the client still logs nothing, the drop is at the socket or in
the client dispatch loop. Then the next probe is the Wayland wire itself (WAYLAND_DEBUG=1 on the
client), which needs no code change.

## Not verified

- No build or run was done (per instruction). The probe above is not yet executed.
- The `Broken pipe` at the end of the WM log is not explained.
